use super::{
    PlanResponse, Stats, VerifiedPlan,
    ast::{Effect, Step},
    expr::{Eval, MAX_BINDING_JSON_BYTES, check_time},
    hooks::PlanHooks,
    paths::{PathMode, Paths},
};
use crate::{Args, Error, Reply, Result, Workspace, catalog, encoded_len, execute};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    thread,
    time::{Duration, Instant},
};

const MAX_TOTAL_LOOP_ITERS: usize = 128;

pub fn execute_plan(
    verified: &VerifiedPlan<'_>,
    hooks: &mut dyn PlanHooks,
) -> Result<PlanResponse> {
    let start = Instant::now();
    let p = &verified.plan;
    let mut run = Run {
        ws: verified.ws,
        paths: &verified.paths,
        hooks,
        eval: Eval {
            env: Default::default(),
            deadline: start + Duration::from_millis(p.limits.timeout_ms),
            ops: 0,
        },
        max_calls: p.limits.max_calls,
        loops: 0,
        exit: None,
        stats: Stats {
            steps_executed: 0,
            tool_calls: 0,
            early_exit: false,
            verify_us: verified.verify_us,
            exec_us: 0,
        },
    };
    run.hooks.on_compiled(&verified.manifest);
    run.block(&p.steps)?;
    run.stats.early_exit = run.exit.is_some();
    let output = match run.exit {
        Some(v) => v,
        None => run
            .eval
            .eval(&p.output)
            .map_err(|e| super::context(e, "plan.output"))?,
    };
    let size = encoded_len(&output);
    if size > p.limits.max_output_bytes {
        return Err(Error::limit(format!(
            "Output is {size} JSON bytes, above limits.max_output_bytes ({}). Return fewer fields",
            p.limits.max_output_bytes
        )));
    }
    check_time(run.eval.deadline)?;
    run.stats.exec_us = start.elapsed().as_micros() as u64;
    Ok(PlanResponse {
        output,
        stats: run.stats,
    })
}

struct Run<'a> {
    ws: &'a Workspace,
    paths: &'a Paths,
    hooks: &'a mut dyn PlanHooks,
    eval: Eval,
    max_calls: usize,
    loops: usize,
    exit: Option<Value>,
    stats: Stats,
}

struct Call<'a> {
    id: &'a str,
    name: &'a str,
    effect: Effect,
    args: Args,
    paths: Vec<String>,
    file_only: bool,
}
impl Call<'_> {
    fn invoke(self, ws: &Workspace, deadline: Instant) -> Result<Value> {
        check_time(deadline)?;
        let reply = if matches!(self.effect, Effect::Backend(_)) {
            let data = ws.backends.call(&ws.root, self.name, self.args.0)?;
            if data["isError"] == true {
                let detail = data["content"][0]["text"]
                    .as_str()
                    .map(|s| super::excerpt(s, 240))
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Backend returned isError without a text diagnostic".into());
                return Err(Error::new("backend_error", detail));
            }
            Reply::new(data)
        } else {
            let tool = catalog::lookup(self.name)?;
            if self.file_only {
                let mut worker = ws.read_only_worker();
                worker.permissions.file_only = true;
                execute(&worker, tool, &self.args)?
            } else {
                execute(ws, tool, &self.args)?
            }
        };
        check_time(deadline)?;
        let mut v = json!({"ok":true,"truncated":reply.truncated,"skipped":reply.skipped,"next":reply.next});
        v["data"] = reply.data;
        Ok(v)
    }
}
fn at(step: &Step, e: Error) -> Error {
    super::context(e, step.label())
}

impl Run<'_> {
    fn prepare<'a>(&mut self, step: &'a Step) -> Result<Call<'a>> {
        let Step::Call { id, tool, args } = step else {
            unreachable!()
        };
        let args = Args(self.eval.object(args)?);
        let mut paths = vec![];
        let mut file_only = false;
        let effect = if let Some((alias, _)) = tool.split_once("__") {
            Effect::Backend(alias.into())
        } else {
            let t = catalog::lookup(tool)?;
            t.validate(&args)?;
            for key in ["path", "left", "right"] {
                if t.field(key).is_some() {
                    let (path, mode) = self.paths.check(
                        tool,
                        args.get(key).unwrap_or("."),
                        args.num("depth", 1) > 1,
                    )?;
                    match mode {
                        PathMode::FileOnly => {
                            if self.ws.path(&path, false)?.is_dir() {
                                let grant = if tool == "ls" {
                                    "dir/* or dir/**"
                                } else {
                                    "dir/**"
                                };
                                return Err(Error::denied(format!(
                                    "{tool} path {:.160} is a directory. Grant {grant} in scope.paths",
                                    path
                                )));
                            }
                            file_only = matches!(tool.as_str(), "grep" | "ls");
                        }
                        PathMode::DirectoryOnly if !self.ws.path(&path, false)?.is_dir() => {
                            return Err(Error::denied(format!(
                                "{tool} path {:.160} must be a directory for this scope.paths grant. Grant the file explicitly",
                                path
                            )));
                        }
                        _ => {}
                    }
                    paths.push(path);
                }
            }
            Effect::from(t.access)
        };
        Ok(Call {
            id,
            name: tool,
            args,
            effect,
            paths,
            file_only,
        })
    }
    fn start(&mut self, c: &Call<'_>) -> Result<()> {
        if self.stats.tool_calls >= self.max_calls {
            return Err(Error::limit(format!(
                "Step {} ({}) exceeds limits.max_calls ({})",
                c.id, c.name, self.max_calls
            )));
        }
        self.hooks.on_step_start(
            c.id,
            Some(c.name),
            &BTreeSet::from([c.effect.clone()]),
            &c.paths,
        );
        self.stats.steps_executed += 1;
        self.stats.tool_calls += 1;
        Ok(())
    }
    fn finish(&mut self, step: &Step, start: Instant, result: Result<()>) -> Result<()> {
        self.hooks.on_step_finish(
            step.id(),
            result.is_ok(),
            start.elapsed().as_micros() as u64,
        );
        result.map_err(|e| at(step, e))
    }
    fn block(&mut self, steps: &[Step]) -> Result<()> {
        for step in steps {
            if self.exit.is_some() {
                break;
            }
            self.step(step)?;
        }
        Ok(())
    }
    fn step(&mut self, step: &Step) -> Result<()> {
        let id = step.id();
        check_time(self.eval.deadline).map_err(|e| at(step, e))?;
        let start = Instant::now();
        let result = if matches!(step, Step::Call { .. }) {
            let c = self.prepare(step).map_err(|e| at(step, e))?;
            self.start(&c)?;
            c.invoke(self.ws, self.eval.deadline)
                .and_then(|v| self.eval.env.bind(id, v))
        } else {
            self.hooks.on_step_start(id, None, &BTreeSet::new(), &[]);
            self.stats.steps_executed += 1;
            self.control(step)
        };
        self.finish(step, start, result)
    }
    fn control(&mut self, step: &Step) -> Result<()> {
        match step {
            Step::Call { .. } => unreachable!(),
            Step::Let { id, expr } => {
                let value = self.eval.eval(expr)?;
                self.eval.env.bind(id, value)?;
            }
            Step::If {
                cond,
                then,
                otherwise,
                ..
            } => {
                let selected = if self.eval.condition(cond)? {
                    then
                } else {
                    otherwise
                };
                self.block(selected)?;
            }
            Step::ExitIf { cond, output, .. } => {
                if self.eval.condition(cond)? {
                    self.exit = Some(self.eval.eval(output)?)
                }
            }
            Step::ForEach {
                id,
                item,
                over,
                max_iters,
                steps,
                collect,
                break_if,
            } => {
                let source = self.eval.eval(over)?;
                let Value::Array(items) = source else {
                    return Err(Error::new(
                        "type_error",
                        format!(
                            "for_each.over requires an array, got {}",
                            super::expr::kind(&source)
                        ),
                    ));
                };
                let mut out = Vec::new();
                let mut size = 0;
                for value in items.into_iter().take(*max_iters) {
                    check_time(self.eval.deadline)?;
                    self.loops += 1;
                    if self.loops > MAX_TOTAL_LOOP_ITERS {
                        return Err(Error::limit("Plan exceeds 128 iterations"));
                    }
                    self.eval.env.bind(item, value)?;
                    self.block(steps)?;
                    if self.exit.is_some() {
                        return Ok(());
                    }
                    let v = match collect {
                        Some(e) => self.eval.eval(e)?,
                        None => steps
                            .last()
                            .map(|s| self.eval.env.get(s.id()).clone())
                            .unwrap_or_default(),
                    };
                    size += encoded_len(&v) + 1;
                    if size > MAX_BINDING_JSON_BYTES {
                        return Err(Error::limit("Loop collection exceeds 2 MiB"));
                    }
                    out.push(v);
                    let stop = match break_if {
                        Some(e) => self.eval.condition(e)?,
                        None => false,
                    };
                    self.clear(steps);
                    self.eval.env.remove(item);
                    if stop {
                        break;
                    }
                }
                self.eval.env.bind(id, Value::Array(out))?;
            }
            Step::Parallel { steps, .. } => {
                for group in
                    steps.chunk_by(|a, b| matches!((a, b), (Step::Call { .. }, Step::Call { .. })))
                {
                    if matches!(group[0], Step::Call { .. }) {
                        self.batch(group)?
                    } else {
                        self.block(group)?
                    }
                }
            }
        }
        Ok(())
    }
    // Optional branch bindings must never carry over from a prior iteration.
    fn clear(&mut self, steps: &[Step]) {
        for step in steps {
            self.eval.env.remove(step.id());
            match step {
                Step::If {
                    then, otherwise, ..
                } => {
                    self.clear(then);
                    self.clear(otherwise)
                }
                Step::Parallel { steps, .. } => self.clear(steps),
                _ => {}
            }
        }
    }
    fn batch(&mut self, steps: &[Step]) -> Result<()> {
        let mut lanes = [Vec::new(), Vec::new()];
        let mut serial = vec![];
        let mut next = 0;
        let jobs = steps
            .iter()
            .map(|s| self.prepare(s).map_err(|e| at(s, e)))
            .collect::<Result<Vec<_>>>()?;
        let start = Instant::now();
        for (i, call) in jobs.into_iter().enumerate() {
            self.start(&call)?;
            if call.effect == Effect::Read {
                lanes[next].push((i, call));
                next = 1 - next;
            } else {
                serial.push((i, call))
            }
        }
        let deadline = self.eval.deadline;
        let mut results: Vec<_> = (0..steps.len())
            .map(|_| Err(Error::new("worker", "Read worker failed")))
            .collect();
        thread::scope(|scope| {
            let mut handles = vec![];
            for lane in lanes {
                if lane.is_empty() {
                    continue;
                }
                let worker = self.ws.read_only_worker();
                handles.push(thread::Builder::new().spawn_scoped(scope, move || {
                    lane.into_iter()
                        .map(|(i, c)| (i, c.invoke(&worker, deadline)))
                        .collect::<Vec<_>>()
                }));
            }
            for (i, c) in serial {
                results[i] = c.invoke(self.ws, deadline)
            }
            for handle in handles.into_iter().flatten() {
                if let Ok(batch) = handle.join() {
                    for (i, result) in batch {
                        results[i] = result
                    }
                }
            }
        });
        let mut status = Ok(());
        for (step, result) in steps.iter().zip(results) {
            let id = step.id();
            let result = result.and_then(|v| self.eval.env.bind(id, v));
            status = status.and(self.finish(step, start, result));
        }
        status
    }
}
