//! Opt-in, bounded tool plans. A verified plan borrows its originating session.
mod ast;
pub mod blood_witness;
mod exec;
mod expr;
pub mod hooks;
mod paths;
mod verify;

use crate::{Error, Result, Workspace, external, workspace::Permissions};
pub use ast::{Effect, Expr, Limits, Plan, Scope, Step};
pub use exec::execute_plan;
pub use hooks::{NoopHooks, PlanHooks, PlanManifest, TraceHooks};
use serde::Serialize;
use serde_json::Value;
use std::{
    path::Path,
    time::{Duration, Instant},
};

/// Read-only workspace for embedded plan verification and execution.
pub struct PlanConfig(Workspace);
impl PlanConfig {
    pub fn new(root: &Path, compiler: Option<&Path>) -> Result<Self> {
        let permissions = Permissions {
            plans: true,
            ..Default::default()
        };
        let mut ws = Workspace::new(
            root,
            permissions,
            Default::default(),
            &Default::default(),
            None,
            None,
        )?;
        ws.plan_blood_check = compiler
            .map(|p| external::resolve(p, &ws.root, true))
            .transpose()?;
        Ok(Self(ws))
    }
}

pub struct VerifiedPlan<'a> {
    ws: &'a Workspace,
    plan: Plan,
    paths: paths::Paths,
    manifest: PlanManifest,
    verify_us: u64,
}
impl VerifiedPlan<'_> {
    pub fn manifest(&self) -> &PlanManifest {
        &self.manifest
    }
}

#[derive(Serialize, Debug)]
pub struct PlanResponse {
    pub output: Value,
    pub stats: Stats,
}
#[derive(Serialize, Debug)]
pub struct Stats {
    pub steps_executed: usize,
    pub tool_calls: usize,
    pub early_exit: bool,
    pub verify_us: u64,
    pub exec_us: u64,
}

pub fn parse_and_verify<'a>(config: &'a PlanConfig, bytes: &[u8]) -> Result<VerifiedPlan<'a>> {
    compile(&config.0, bytes)
}
pub fn check_only<'a>(verified: &'a VerifiedPlan<'_>) -> &'a PlanManifest {
    verified.manifest()
}

fn excerpt(s: &str, limit: usize) -> String {
    s.chars()
        .take(limit)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn context(mut error: Error, label: impl std::fmt::Display) -> Error {
    error.message = format!("{label}: {}", error.message);
    error
}

pub(crate) const DISABLED: &str = "plan requires --allow-plans at process startup";

pub(crate) fn run(ws: &Workspace, bytes: &[u8], check: bool) -> Result<Value> {
    let verified = compile(ws, bytes)?;
    let data = if check {
        serde_json::json!(check_only(&verified))
    } else {
        serde_json::json!(execute_plan(&verified, &mut NoopHooks)?)
    };
    Ok(crate::Reply::new(data).wire())
}

fn compile<'a>(ws: &'a Workspace, bytes: &[u8]) -> Result<VerifiedPlan<'a>> {
    if !ws.permissions.plans {
        return Err(Error::denied(DISABLED));
    }
    let start = Instant::now();
    let plan = Plan::parse(bytes)?;
    let deadline = start + Duration::from_millis(plan.limits.timeout_ms);
    expr::check_time(deadline)?;
    let paths = paths::Paths::compile(plan.scope.paths.as_deref(), deadline)?;
    let manifest = verify::verify(ws, &plan, &paths, deadline)?;
    if let Some(exe) = &ws.plan_blood_check {
        blood_witness::verify_with_blood(exe, &plan, &manifest.declared_needs)?;
        expr::check_time(deadline)?;
    }
    Ok(VerifiedPlan {
        ws,
        plan,
        paths,
        manifest,
        verify_us: start.elapsed().as_micros() as u64,
    })
}
