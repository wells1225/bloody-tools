use super::{ast::*, expr, hooks::PlanManifest, paths::Paths};
use crate::{Args, Error, MAX_TEXT, Result, Workspace, catalog};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

#[derive(Clone)]
enum Origin {
    Literal(Arc<str>),
    // Keep literal alternatives so a coalesce cannot hide a static escape.
    ConfinedPath(Arc<BTreeSet<Arc<str>>>),
    Untrusted,
    Listing,
    Grep,
    Paths,
    Hits,
    Hit,
}
impl Origin {
    fn index(&self) -> Self {
        match self {
            Self::Paths => Self::ConfinedPath(Default::default()),
            Self::Hits => Self::Hit,
            _ => Self::Untrusted,
        }
    }
    fn select(self, s: &Selector) -> Self {
        match s {
            Selector::Index(_) => self.index(),
            Selector::Key(k) => match (self, k.as_str()) {
                (Self::Listing, "data") => Self::Paths,
                (Self::Grep, "data") => Self::Hits,
                (Self::Hit, "path") => Self::ConfinedPath(Default::default()),
                _ => Self::Untrusted,
            },
        }
    }
}
type Env = BTreeMap<String, Origin>;

fn origin(e: &Expr, env: &Env) -> Result<Origin> {
    use Origin::*;
    Ok(match e {
        Expr::Ref(root, parts) => {
            let start = env
                .get(root)
                .ok_or_else(|| Error::invalid(format!("Reference out of scope: {root:.80}")))?;
            parts.iter().fold(start.clone(), Origin::select)
        }
        Expr::Literal(Value::String(s)) => Literal(s.as_str().into()),
        Expr::Literal(_) => Untrusted,
        Expr::Object(m) => {
            for v in m.values() {
                origin(v, env)?;
            }
            Untrusted
        }
        Expr::Array(a) => {
            for v in a {
                origin(v, env)?;
            }
            Untrusted
        }
        Expr::Apply(op, args) => {
            let values = args
                .iter()
                .map(|e| origin(e, env))
                .collect::<Result<Vec<_>>>()?;
            match op {
                Op::First | Op::Last => values[0].index(),
                Op::Slice if matches!(values[0], Paths | Hits) => values[0].clone(),
                Op::Pluck
                    if matches!(values[0], Hits)
                        && matches!(&values[1],Literal(s) if &**s=="path") =>
                {
                    Paths
                }
                Op::Coalesce => {
                    let mut literals = BTreeSet::new();
                    for v in values {
                        match v {
                            Literal(s) => {
                                literals.insert(s);
                            }
                            ConfinedPath(paths) => literals.extend(paths.iter().cloned()),
                            _ => return Ok(Untrusted),
                        }
                    }
                    ConfinedPath(Arc::new(literals))
                }
                Op::Concat if values.iter().all(|v| matches!(v, Literal(_))) => {
                    let mut out = String::new();
                    for v in values {
                        if let Literal(s) = v {
                            if out.len() + s.len() > MAX_TEXT {
                                return Err(Error::limit("Literal exceeds 128 KiB"));
                            }
                            out.push_str(&s)
                        }
                    }
                    Literal(out.into())
                }
                Op::RegexExtract => {
                    if let Literal(pattern) = &values[1] {
                        expr::regex(pattern)?;
                    }
                    Untrusted
                }
                _ => Untrusted,
            }
        }
    })
}

struct Verifier<'a> {
    ws: &'a Workspace,
    paths: &'a Paths,
    ids: BTreeSet<String>,
    count: usize,
    manifest: PlanManifest,
}

pub(super) fn verify(ws: &Workspace, p: &Plan, paths: &Paths) -> Result<PlanManifest> {
    if p.version != 1 {
        return Err(Error::invalid("Expected plan version 1"));
    }
    if !(1..=64).contains(&p.limits.max_calls)
        || !(1..=MAX_TEXT).contains(&p.limits.max_output_bytes)
        || !(100..=30000).contains(&p.limits.timeout_ms)
    {
        return Err(Error::limit("Invalid plan limits"));
    }
    let declared_needs: BTreeSet<_> = p.needs.iter().cloned().collect();
    if declared_needs.len() != p.needs.len() {
        return Err(Error::invalid("Duplicate capability"));
    }
    let mut verifier = Verifier {
        ws,
        paths,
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
        return Err(Error::limit("Worst-case calls exceed max_calls"));
    }
    verifier.manifest.worst_case_calls = calls;
    origin(&p.output, &env)?;
    for effect in &p.needs {
        let enabled = match effect {
            Effect::Backend(alias) => ws.backends.has_server(alias),
            _ => catalog::TOOLS
                .iter()
                .any(|t| Effect::from(t.access) == *effect && ws.check(t).is_ok()),
        };
        if !enabled {
            return Err(Error::denied(format!(
                "Disabled session capability: {}",
                String::from(effect.clone())
            )));
        }
    }
    Ok(verifier.manifest)
}

impl Verifier<'_> {
    fn claim(&mut self, id: &str) -> Result<()> {
        if id.is_empty()
            || id.len() > 64
            || id.as_bytes()[0].is_ascii_digit()
            || !id.bytes().all(|b| b == b'_' || b.is_ascii_alphanumeric())
            || !self.ids.insert(id.into())
        {
            return Err(Error::invalid(format!(
                "Invalid or duplicate binding: {id:.80}"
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
            self.count += 1;
            if self.count > 64 || depth > 4 {
                return Err(Error::limit("Plan exceeds 64 steps or depth 4"));
            }
            self.claim(step.id())?;
            let (n, value) = match step {
                Step::Call { id, tool, args } => (1, self.call(id, tool, args, env, parallel)?),
                Step::Let { expr, .. } => (0, origin(expr, env)?),
                Step::ExitIf { cond, output, .. } => {
                    if parallel {
                        return Err(Error::invalid("exit_if inside parallel"));
                    }
                    origin(cond, env)?;
                    origin(output, env)?;
                    (0, Origin::Untrusted)
                }
                Step::If {
                    cond,
                    then,
                    otherwise,
                    ..
                } => {
                    origin(cond, env)?;
                    let mut other = env.clone();
                    let a = self.block(then, env, depth + 1, parallel)?;
                    let b = self.block(otherwise, &mut other, depth + 1, parallel)?;
                    env.extend(other);
                    (a.max(b), Origin::Untrusted)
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
                        return Err(Error::limit("Expected max_iters in 1..=64"));
                    }
                    self.claim(item)?;
                    let mut local = env.clone();
                    local.insert(item.clone(), origin(over, env)?.index());
                    let body = self.block(steps, &mut local, depth + 1, parallel)?;
                    for e in collect.iter().chain(break_if) {
                        origin(e, &local)?;
                    }
                    (body.saturating_mul(*max_iters), Origin::Untrusted)
                }
                Step::Parallel { steps, .. } => {
                    if !(1..=16).contains(&steps.len()) {
                        return Err(Error::limit("Expected 1..=16 parallel steps"));
                    }
                    let before = env.clone();
                    let mut sum = 0usize;
                    for child in steps {
                        let mut local = before.clone();
                        sum = sum.saturating_add(self.block(
                            std::slice::from_ref(child),
                            &mut local,
                            depth + 1,
                            true,
                        )?);
                        env.extend(local);
                    }
                    (sum, Origin::Untrusted)
                }
            };
            env.insert(step.id().into(), value);
            calls = calls.saturating_add(n);
        }
        Ok(calls)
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
            Some(catalog::lookup(name)?)
        };
        let effect = match native {
            Some(t) => Effect::from(t.access),
            None => Effect::Backend(name.split_once("__").unwrap().0.into()),
        };
        if !self.manifest.declared_needs.contains(&effect) {
            return Err(Error::new(
                "capability_denied",
                format!("Step {id} ({name}) needs {}", String::from(effect)),
            ));
        }
        if parallel && !matches!(effect, Effect::Read | Effect::Blood) {
            return Err(Error::denied(format!(
                "Step {id} ({name}) is not a parallel read"
            )));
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
            origins.insert(k.as_str(), origin(e, env)?);
        }
        let Some(t) = native else {
            return Ok(Origin::Untrusted);
        };
        self.ws.check(t)?;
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
                crate::search::validate_search(self.ws, &fields)?
            }
            _ => {}
        }
        if name == "browse" && args.contains_key("html") == args.contains_key("url") {
            return Err(Error::invalid("Expected exactly one of url or html"));
        }
        let deep = args
            .get("depth")
            .is_some_and(|e| !matches!(e,Expr::Literal(v) if v==1));
        for key in ["path", "left", "right"] {
            if t.field(key).is_none() {
                continue;
            }
            let path = match origins.get(key) {
                None => ".",
                Some(_) if effect == Effect::Write && !matches!(args[key], Expr::Literal(_)) => {
                    return Err(Error::denied("Dynamic write targets are forbidden"));
                }
                Some(Origin::Literal(s)) => s,
                Some(Origin::ConfinedPath(options))
                    if matches!(effect, Effect::Read | Effect::Blood) =>
                {
                    for path in options.iter() {
                        self.manifest
                            .static_paths
                            .insert(self.paths.check(name, path, deep)?);
                    }
                    continue;
                }
                _ => return Err(Error::denied(format!("Step {id}: untrusted dynamic path"))),
            };
            self.manifest
                .static_paths
                .insert(self.paths.check(name, path, deep)?);
        }
        Ok(match name {
            "ls" | "find" | "fuzzy" => Origin::Listing,
            "grep" => Origin::Grep,
            _ => Origin::Untrusted,
        })
    }
}
