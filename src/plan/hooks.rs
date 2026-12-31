use super::Effect;
use serde::Serialize;
use std::collections::BTreeSet;

#[derive(Default, Clone, Debug, Serialize)]
pub struct PlanManifest {
    pub declared_needs: BTreeSet<Effect>,
    pub inferred_needs: BTreeSet<Effect>,
    pub static_paths: BTreeSet<String>,
    pub needed_servers: Vec<String>,
    pub needed_blood_tools: Vec<String>,
    pub has_writes: bool,
    pub write_step_ids: Vec<String>,
    pub worst_case_calls: usize,
}
pub trait PlanHooks {
    fn on_compiled(&mut self, _manifest: &PlanManifest) {}
    fn on_step_start(
        &mut self,
        _step_id: &str,
        _tool: Option<&str>,
        _effects: &BTreeSet<Effect>,
        _paths: &[String],
    ) {
    }
    fn on_step_finish(&mut self, _step_id: &str, _ok: bool, _elapsed_us: u64) {}
}
pub struct NoopHooks;
impl PlanHooks for NoopHooks {}
#[derive(Default)]
pub struct TraceHooks {
    pub manifest: Option<PlanManifest>,
    pub started: Vec<String>,
    pub finished: Vec<(String, bool, u64)>,
}
impl PlanHooks for TraceHooks {
    fn on_compiled(&mut self, m: &PlanManifest) {
        self.manifest = Some(m.clone())
    }
    fn on_step_start(&mut self, id: &str, _: Option<&str>, _: &BTreeSet<Effect>, _: &[String]) {
        self.started.push(id.into())
    }
    fn on_step_finish(&mut self, id: &str, ok: bool, us: u64) {
        self.finished.push((id.into(), ok, us))
    }
}
