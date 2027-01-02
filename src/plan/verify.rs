use super::{ast::*, expr, hooks::PlanManifest, paths::Paths};
use crate::{Args, Error, MAX_TEXT, Result, Workspace, catalog, encoded_len};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Instant,
};

const MAX_VERIFY_EXPR_NODES: usize = 4_096;
const MAX_VERIFY_LITERAL_BYTES: usize = MAX_TEXT;
const MAX_VERIFY_ALTERNATIVES: usize = 256;
const MAX_VERIFY_TOTAL_ALTERNATIVES: usize = 1_024;
const MAX_STATIC_PATHS: usize = 256;
const MAX_VERIFY_REGEXES: usize = 16;
const MAX_VERIFY_REGEX_BYTES: usize = 8_192;

type PathSet = Arc<BTreeSet<Arc<str>>>;

#[derive(Clone)]
enum Origin {
    Control(&'static str),
    Literal(Arc<str>),
    // Keep literal alternatives so a coalesce cannot hide a static escape.
    ConfinedPath(PathSet),
    Untrusted,
    Listing,
    Grep,
    Paths(PathSet),
    Hits,
    Hit,
}
impl Origin {
    fn index(&self) -> Self {
        match self {
            Self::Paths(paths) => Self::ConfinedPath(paths.clone()),
            Self::Hits => Self::Hit,
            _ => Self::Untrusted,
        }
    }
    fn select(self, s: &Selector) -> Self {
        match s {
            Selector::Index(_) => self.index(),
            Selector::Key(k) => match (self, k.as_str()) {
                (Self::Listing, "data") => Self::Paths(Default::default()),
                (Self::Grep, "data") => Self::Hits,
                (Self::Hit, "path") => Self::ConfinedPath(Default::default()),
                _ => Self::Untrusted,
            },
        }
    }
}
type Env = BTreeMap<String, Origin>;

impl Verifier<'_> {
    fn alternatives(&mut self, values: &[Origin]) -> Result<Option<PathSet>> {
        if values
            .iter()
            .any(|v| !matches!(v, Origin::Literal(_) | Origin::ConfinedPath(_)))
        {
            return Ok(None);
        }
        let mut literals = BTreeSet::new();
        let mut insert = |s: &Arc<str>| -> Result<()> {
            if !literals.contains(s) {
                if literals.len() >= MAX_VERIFY_ALTERNATIVES
                    || self.alternatives >= MAX_VERIFY_TOTAL_ALTERNATIVES
                {
                    return Err(Error::limit(
                        "Path alternatives exceed 256 per set or 1024 per plan",
                    ));
                }
                self.alternatives += 1;
                literals.insert(s.clone());
            }
            Ok(())
        };
        for value in values {
            match value {
                Origin::Literal(s) => insert(s)?,
                Origin::ConfinedPath(paths) => paths.iter().try_for_each(&mut insert)?,
                _ => unreachable!(),
            }
        }
        Ok(Some(Arc::new(literals)))
    }

    fn charge_regex(&mut self, pattern: &str) -> Result<()> {
        expr::check_time(self.deadline)?;
        self.regexes += 1;
        self.regex_bytes += pattern.len();
        if self.regexes > MAX_VERIFY_REGEXES || self.regex_bytes > MAX_VERIFY_REGEX_BYTES {
            return Err(Error::limit(
                "Verification exceeds 16 regexes or 8192 pattern bytes",
            ));
        }
        Ok(())
    }

    fn origin(&mut self, e: &Expr, env: &Env) -> Result<Origin> {
        use Origin::*;
        expr::check_time(self.deadline)?;
        self.nodes += 1;
        if self.nodes > MAX_VERIFY_EXPR_NODES {
            return Err(Error::limit("Verification exceeds 4096 expression nodes"));
        }
        Ok(match e {
            Expr::Ref(root, parts) => {
                let start = env.get(root).ok_or_else(|| Error::invalid(format!(
                    "$ref root {root:.80} is out of scope. Use an earlier binding in this block or an enclosing block"
                )))?;
                if let Control(kind) = start {
                    if let Some(Selector::Key(child)) = parts.first()
                        && env.get(child).is_some_and(|o| !matches!(o, Control(_)))
                    {
                        return Err(Error::invalid(format!(
                            "Step {root:?} is a {kind} block and binds no value. Reference child step {child:?} directly, for example {child}.data"
                        )));
                    }
                    return Err(Error::invalid(format!(
                        "Step {root:?} is a {kind} block and binds no value. Reference a call, let, for_each, or loop item binding instead"
                    )));
                }
                parts.iter().fold(start.clone(), Origin::select)
            }
            Expr::Literal(Value::String(s)) => Literal(s.as_str().into()),
            Expr::Literal(_) => Untrusted,
            Expr::Object(m) => {
                for v in m.values() {
                    self.origin(v, env)?;
                }
                Untrusted
            }
            Expr::Array(a) => {
                if a.len() > expr::MAX_COLLECTION_LEN {
                    return Err(Error::limit("Collection exceeds 1024 items"));
                }
                let elements = a
                    .iter()
                    .map(|v| self.origin(v, env))
                    .collect::<Result<Vec<_>>>()?;
                match self.alternatives(&elements) {
                    Ok(Some(paths)) => Paths(paths),
                    Ok(None) => Untrusted,
                    Err(e) if e.code == "limit" => Untrusted,
                    Err(e) => return Err(e),
                }
            }
            Expr::Apply(op, args) => {
                let values = args
                    .iter()
                    .map(|e| self.origin(e, env))
                    .collect::<Result<Vec<_>>>()?;
                match op {
                    Op::First | Op::Last => values[0].index(),
                    Op::Get if matches!(&args[1], Expr::Literal(v) if v.is_u64()) => {
                        values[0].index()
                    }
                    Op::Slice if matches!(values[0], Paths(_) | Hits) => values[0].clone(),
                    Op::FilterEq if matches!(values[0], Hits) => Hits,
                    Op::Pluck
                        if matches!(values[0], Hits)
                            && matches!(&values[1],Literal(s) if &**s=="path") =>
                    {
                        Paths(Default::default())
                    }
                    Op::Coalesce => self.alternatives(&values)?.map_or(Untrusted, ConfinedPath),
                    Op::Concat if values.iter().all(|v| matches!(v, Literal(_))) => {
                        let mut out = String::new();
                        for v in values {
                            if let Literal(s) = v {
                                self.literal_bytes += s.len();
                                if self.literal_bytes > MAX_VERIFY_LITERAL_BYTES {
                                    return Err(Error::limit("Folded literals exceed 128 KiB"));
                                }
                                out.push_str(&s)
                            }
                        }
                        Literal(out.into())
                    }
                    Op::RegexExtract => {
                        if let Literal(pattern) = &values[1] {
                            self.charge_regex(pattern)?;
                            expr::regex(pattern)
                                .map_err(|e| super::context(e, "$regex_extract"))?;
                        }
                        Untrusted
                    }
                    _ => Untrusted,
                }
            }
        })
    }
}

fn validate_fields(tool: &str, a: &Args) -> Result<()> {
    match (tool, a.text("action")) {
        ("jsonl", _) => {
            if a.flag("count") && (a.has("pointer") || a.has("limit") || a.has("skip")) {
                return Err(Error::invalid(
                    "count=true counts all matches. Omit pointer, limit and skip",
                ));
            }
            if a.has("eq") && a.has("equals_json") {
                return Err(Error::invalid("Choose only one of eq and equals_json"));
            }
            if (a.has("eq") || a.has("equals_json")) && !a.has("where") {
                return Err(Error::invalid("Supply where with eq or equals_json"));
            }
            if let Some(s) = a.get("equals_json") {
                crate::document::parse(s.as_bytes()).map_err(|e| {
                    Error::invalid(format!(
                        "equals_json must contain valid JSON: {}",
                        e.message
                    ))
                })?;
            }
        }
        ("csv", action @ ("stats" | "select" | "filter")) => {
            if !a.has("column") {
                return Err(Error::invalid(format!("action={action} requires column")));
            }
            if action == "filter" && !(a.has("op") && a.has("value")) {
                return Err(Error::invalid("action=filter requires op and value"));
            }
        }
        ("markdown", "section") if !a.has("heading") && !a.has("index") => {
            return Err(Error::invalid("action=section requires heading or index"));
        }
        ("array", action @ ("group" | "pluck")) if !a.has("field") => {
            return Err(Error::invalid(format!("action={action} requires field")));
        }
        ("edit", _) if a.get("old") == Some("") => {
            return Err(Error::invalid("old must contain nonempty text to replace"));
        }
        ("browse" | "scrape", _) => {
            if let Some(url) = a.get("url")
                && (!(url.starts_with("http://") || url.starts_with("https://"))
                    || url
                        .bytes()
                        .any(|b| b.is_ascii_whitespace() || b.is_ascii_control()))
            {
                return Err(Error::invalid(
                    "url must start with http:// or https:// and contain no ASCII whitespace or control characters",
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

struct Verifier<'a> {
    ws: &'a Workspace,
    paths: &'a Paths,
    deadline: Instant,
    nodes: usize,
    literal_bytes: usize,
    alternatives: usize,
    regexes: usize,
    regex_bytes: usize,
    ids: BTreeSet<String>,
    count: usize,
    manifest: PlanManifest,
}

pub(super) fn verify(
    ws: &Workspace,
    p: &Plan,
    paths: &Paths,
    deadline: Instant,
) -> Result<PlanManifest> {
    if p.version != 1 {
        return Err(Error::invalid(format!(
            "Unsupported plan.version {}. Use version 1",
            p.version
        )));
    }
    let mut declared_needs = BTreeSet::new();
    for effect in &p.needs {
        if !declared_needs.insert(effect.clone()) {
            return Err(Error::invalid(format!(
                "Duplicate capability {:?} in plan.needs. Declare it once",
                String::from(effect.clone())
            )));
        }
    }
    let mut verifier = Verifier {
        ws,
        paths,
        deadline,
        nodes: 0,
        literal_bytes: 0,
        alternatives: 0,
        regexes: 0,
        regex_bytes: 0,
        ids: BTreeSet::new(),
        count: 0,
        manifest: PlanManifest {
            declared_needs,
            ..Default::default()
        },
    };
    let mut env = Env::new();
    let calls = verifier.block(&p.steps, &mut env, 1, false)?;
    if calls > p.limits.max_calls {
        return Err(Error::limit(format!(
            "Worst-case {calls} calls exceed limits.max_calls ({}). Reduce steps or max_iters",
            p.limits.max_calls
        )));
    }
    verifier.manifest.worst_case_calls = calls;
    verifier
        .origin(&p.output, &env)
        .map_err(|e| super::context(e, "plan.output"))?;
    for effect in &p.needs {
        let enabled = match effect {
            Effect::Backend(alias) => ws.backends.has_server(alias),
            _ => catalog::TOOLS
                .iter()
                .any(|t| Effect::from(t.access) == *effect && ws.check(t).is_ok()),
        };
        if !enabled {
            let flag = match effect {
                Effect::Read => unreachable!("read is always enabled"),
                Effect::Write => "--allow-write",
                Effect::Git => "--allow-git",
                Effect::System => "--allow-system",
                Effect::Blood => "--blood DIR",
                Effect::Net => "--allow-browser, --browser FILE or --firecrawl FILE",
                Effect::Backend(_) => "--catalog FILE with this server",
            };
            return Err(Error::denied(format!(
                "Disabled session capability {:?}. Use {flag} at process startup or remove it from plan.needs",
                String::from(effect.clone())
            )));
        }
    }
    if encoded_len(&verifier.manifest) > MAX_TEXT {
        return Err(Error::limit("Plan manifest exceeds 128 KiB"));
    }
    expr::check_time(deadline)?;
    Ok(verifier.manifest)
}

const PARALLEL_RULE: &str = "parallel allows only read and blood calls. Move exit_if and references to sibling steps outside parallel";

impl Verifier<'_> {
    fn claim(&mut self, id: &str) -> Result<()> {
        if id.is_empty()
            || id.len() > 64
            || id.as_bytes()[0].is_ascii_digit()
            || !id.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
        {
            return Err(Error::invalid(format!(
                "Invalid binding {:?}. Use [A-Za-z_][A-Za-z0-9_]{{0,63}}",
                super::excerpt(id, 80)
            )));
        }
        if !self.ids.insert(id.into()) {
            return Err(Error::invalid(format!(
                "Duplicate binding {id:?}. Use unique step IDs and loop item names throughout the plan"
            )));
        }
        Ok(())
    }
    fn block(
        &mut self,
        steps: &[Step],
        env: &mut Env,
        depth: usize,
        parallel: bool,
    ) -> Result<usize> {
        let mut calls = 0usize;
        for step in steps {
            expr::check_time(self.deadline)?;
            self.count += 1;
            if self.count > 64 || depth > 4 {
                return Err(Error::limit(format!(
                    "Step {:.64} is step {} at depth {depth}. Use at most 64 steps and 4 levels",
                    step.id(),
                    self.count
                )));
            }
            self.claim(step.id())?;
            let (n, value) = self.step(step, env, depth, parallel).map_err(|e| {
                if e.code == "capability_denied" {
                    return e;
                }
                super::context(e, step.label())
            })?;
            env.insert(step.id().into(), value);
            calls = calls.saturating_add(n);
        }
        Ok(calls)
    }

    fn step(
        &mut self,
        step: &Step,
        env: &mut Env,
        depth: usize,
        parallel: bool,
    ) -> Result<(usize, Origin)> {
        Ok(match step {
            Step::Call { id, tool, args } => (1, self.call(id, tool, args, env, parallel)?),
            Step::Let { expr, .. } => (0, self.origin(expr, env)?),
            Step::ExitIf { cond, output, .. } => {
                if parallel {
                    return Err(Error::invalid("exit_if would stop sibling steps"));
                }
                self.origin(cond, env)?;
                self.origin(output, env)?;
                (0, Origin::Control("exit_if"))
            }
            Step::If {
                cond,
                then,
                otherwise,
                ..
            } => {
                self.origin(cond, env)?;
                let mut other = env.clone();
                let a = self.block(then, env, depth + 1, parallel)?;
                let b = self.block(otherwise, &mut other, depth + 1, parallel)?;
                env.extend(other);
                (a.max(b), Origin::Control("if"))
            }
            Step::ForEach {
                over,
                item,
                max_iters,
                steps,
                collect,
                break_if,
                ..
            } => {
                if !(1..=64).contains(max_iters) {
                    return Err(Error::limit(format!(
                        "max_iters is {max_iters}. Use 1..=64"
                    )));
                }
                self.claim(item)?;
                let mut local = env.clone();
                local.insert(item.clone(), self.origin(over, env)?.index());
                let body = self.block(steps, &mut local, depth + 1, parallel)?;
                for e in collect.iter().chain(break_if) {
                    self.origin(e, &local)?;
                }
                (body.saturating_mul(*max_iters), Origin::Untrusted)
            }
            Step::Parallel { steps, .. } => {
                if !(1..=16).contains(&steps.len()) {
                    return Err(Error::limit(format!(
                        "parallel has {} children. Use 1..=16",
                        steps.len()
                    )));
                }
                let before = env.clone();
                let mut sum = 0usize;
                for child in steps {
                    let mut local = before.clone();
                    sum = sum.saturating_add(
                        self.block(std::slice::from_ref(child), &mut local, depth + 1, true)
                            .map_err(|e| super::context(e, PARALLEL_RULE))?,
                    );
                    env.extend(local);
                }
                (sum, Origin::Control("parallel"))
            }
        })
    }

    fn call(
        &mut self,
        id: &str,
        name: &str,
        args: &BTreeMap<String, Expr>,
        env: &Env,
        parallel: bool,
    ) -> Result<Origin> {
        let native = if self.ws.backends.has(name) {
            None
        } else {
            Some(catalog::lookup(name).map_err(|e| {
                if name.contains("__") {
                    super::context(e, "Check the alias and tool in --catalog FILE")
                } else {
                    e
                }
            })?)
        };
        let effect = match native {
            Some(t) => Effect::from(t.access),
            None => Effect::Backend(name.split_once("__").map_or(name, |p| p.0).into()),
        };
        if !self.manifest.declared_needs.contains(&effect) {
            return Err(Error::new(
                "capability_denied",
                format!(
                    "Step {id:?} calls {name:?}, which requires capability {:?} in plan.needs",
                    String::from(effect)
                ),
            ));
        }
        if parallel && !matches!(effect, Effect::Read | Effect::Blood) {
            return Err(Error::denied("Move this call outside parallel"));
        }
        self.manifest.inferred_needs.insert(effect.clone());
        match &effect {
            Effect::Backend(alias) if !self.manifest.needed_servers.contains(alias) => {
                self.manifest.needed_servers.push(alias.clone())
            }
            Effect::Blood if !self.manifest.needed_blood_tools.iter().any(|n| n == name) => {
                self.manifest.needed_blood_tools.push(name.into())
            }
            Effect::Write => {
                self.manifest.has_writes = true;
                self.manifest.write_step_ids.push(id.into())
            }
            _ => {}
        }
        let mut origins = BTreeMap::new();
        for (k, e) in args {
            origins.insert(
                k.as_str(),
                self.origin(e, env)
                    .map_err(|err| super::context(err, format!("args.{k:.80}")))?,
            );
        }
        let Some(t) = native else {
            return Ok(Origin::Untrusted);
        };
        let fields = Args(
            args.iter()
                .map(|(k, e)| {
                    (
                        k.clone(),
                        match e {
                            Expr::Literal(v) => v.clone(),
                            _ => Value::Null,
                        },
                    )
                })
                .collect(),
        );
        t.validate_static(&fields, |k| {
            matches!(args[k], Expr::Ref(..) | Expr::Apply(..))
        })?;
        match name {
            "read" => crate::files::validate_read(&fields, false)?,
            "find" | "ls" | "du" | "grep" | "fuzzy" => {
                if name == "grep"
                    && (fields.flag("regex") || fields.flag("ignore_case"))
                    && let Some(pattern) = fields.get("pattern")
                {
                    self.charge_regex(pattern)?;
                }
                crate::search::validate_search(self.ws, &fields)?
            }
            _ => {}
        }
        if name == "browse" && args.contains_key("html") == args.contains_key("url") {
            return Err(Error::invalid("Expected exactly one of url or html"));
        }
        validate_fields(name, &fields)?;
        self.ws.check(t)?;
        let deep = args
            .get("depth")
            .is_some_and(|e| !matches!(e,Expr::Literal(v) if v==1));
        for key in ["path", "left", "right"] {
            if t.field(key).is_none() {
                continue;
            }
            let mut check = |path: &str| -> Result<()> {
                let (path, _) = self
                    .paths
                    .check(name, path, deep)
                    .map_err(|e| super::context(e, format!("args.{key}")))?;
                let paths = &mut self.manifest.static_paths;
                if paths.len() >= MAX_STATIC_PATHS && !paths.contains(&path) {
                    return Err(Error::limit("Plan exceeds 256 static paths"));
                }
                paths.insert(path);
                Ok(())
            };
            match origins.get(key) {
                None => check(".")?,
                Some(_) if effect == Effect::Write && !matches!(args[key], Expr::Literal(_)) => {
                    return Err(Error::denied(
                        "Dynamic write targets are forbidden. Use a literal workspace-relative path in args.path",
                    ));
                }
                Some(Origin::Literal(s)) => check(s)?,
                Some(Origin::ConfinedPath(options))
                    if matches!(effect, Effect::Read | Effect::Blood) =>
                {
                    for path in options.iter() {
                        check(path)?;
                    }
                }
                _ => {
                    return Err(Error::denied(format!(
                        "Untrusted dynamic args.{key}. For read or blood use a literal or paths from ls, find, fuzzy or grep. Other calls require literal paths"
                    )));
                }
            };
        }
        Ok(match name {
            "ls" | "find" | "fuzzy" => Origin::Listing,
            "grep" => Origin::Grep,
            _ => Origin::Untrusted,
        })
    }
}
