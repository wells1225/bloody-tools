use super::{
    Backends, Client, LiveEntry, Request, Server, SlotState, client::Process, config_error,
};
use crate::{Error, Result, discovery::ScoredRow};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub(super) struct PrewarmConfig {
    max_slots: usize,
    ttl_ms: u64,
    min_cold_ms: u64,
    max_consecutive_misses: u8,
}

impl Default for PrewarmConfig {
    fn default() -> Self {
        Self {
            max_slots: 1,
            ttl_ms: 4000,
            min_cold_ms: 20,
            max_consecutive_misses: 3,
        }
    }
}

impl PrewarmConfig {
    pub(super) fn is_default(&self) -> bool {
        self == &Self::default()
    }

    pub(super) fn check(&self) -> Result<()> {
        if !(1..=3).contains(&self.max_slots) {
            return Err(config_error("Use 1 to 3 for prewarm.max_slots"));
        }
        if !(100..=30_000).contains(&self.ttl_ms) {
            return Err(config_error("Use 100 to 30000 for prewarm.ttl_ms"));
        }
        if self.min_cold_ms > 10_000 {
            return Err(config_error("Use 0 to 10000 for prewarm.min_cold_ms"));
        }
        if !(1..=10).contains(&self.max_consecutive_misses) {
            return Err(config_error(
                "Use 1 to 10 for prewarm.max_consecutive_misses",
            ));
        }
        Ok(())
    }
}

pub(crate) enum Signal {
    ExactHelp(String),
    QueryHelp(Vec<ScoredRow>),
    ToolExecuted(EventKey),
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum EventKey {
    Native(String),
    Backend { alias: String, tool: String },
}

#[derive(Default)]
struct Transitions {
    total_outgoing: u32,
    aliases: BTreeMap<String, u32>,
}

#[derive(PartialEq, Eq)]
struct Predecessor(Option<EventKey>, EventKey);

#[derive(Default)]
struct Predictor {
    history: VecDeque<EventKey>,
    transitions: VecDeque<(Predecessor, Transitions)>,
}

impl Predictor {
    fn predict(&mut self, signal: Signal, slots: usize) -> Vec<String> {
        match signal {
            Signal::ExactHelp(alias) => vec![alias],
            Signal::QueryHelp(rows) => Self::query(&rows, slots),
            Signal::ToolExecuted(event) => self.sequence(event, slots),
        }
    }

    fn query(rows: &[ScoredRow], slots: usize) -> Vec<String> {
        fn alias(hit: &ScoredRow) -> Option<&str> {
            hit.row["name"].as_str()?.split_once("__").map(|(a, _)| a)
        }
        let Some(top) = rows.first().filter(|r| alias(r).is_some()) else {
            return vec![];
        };
        if !top.exact
            && (top.score < 1.8
                || rows
                    .iter()
                    .any(|r| alias(r).is_none() && r.score >= top.score * 0.85))
        {
            return vec![];
        }
        // Discovery ranks best first, so the first row per alias is its strongest.
        let mut aliases = Vec::new();
        for hit in rows {
            if !top.exact && (hit.score < 1.8 || hit.score < top.score * 0.65) {
                break;
            }
            if let Some(name) = alias(hit)
                && !aliases.iter().any(|a| a == name)
            {
                if aliases.len() == slots {
                    return if top.exact { vec![] } else { aliases };
                }
                aliases.push(name.to_owned());
            }
        }
        aliases
    }

    fn observe(&mut self, key: Predecessor, next: &EventKey) {
        let mut counts = if let Some(i) = self.transitions.iter().position(|(k, _)| *k == key) {
            self.transitions.remove(i).unwrap().1
        } else {
            if self.transitions.len() == 64 {
                self.transitions.pop_front();
            }
            Transitions::default()
        };
        // Native successors count against every backend's probability.
        counts.total_outgoing = counts.total_outgoing.saturating_add(1);
        if let EventKey::Backend { alias, .. } = next {
            let count = counts.aliases.entry(alias.clone()).or_default();
            *count = count.saturating_add(1);
        }
        self.transitions.push_back((key, counts));
    }

    fn sequence(&mut self, event: EventKey, slots: usize) -> Vec<String> {
        let mut recent = self.history.iter().rev();
        let last = recent.next().cloned();
        if let Some(prev) = last.clone() {
            if let Some(older) = recent.next().cloned() {
                self.observe(Predecessor(Some(older), prev.clone()), &event);
            }
            self.observe(Predecessor(None, prev), &event);
        }
        if self.history.len() == 16 {
            self.history.pop_front();
        }
        self.history.push_back(event.clone());
        let lookup = |key: Predecessor, min| {
            self.transitions
                .iter()
                .find(|(k, counts)| *k == key && counts.total_outgoing >= min)
                .map(|(_, counts)| counts)
        };
        let counts = last
            .and_then(|prev| lookup(Predecessor(Some(prev), event.clone()), 2))
            .or_else(|| lookup(Predecessor(None, event), 3));
        let Some(counts) = counts else { return vec![] };
        // At most one successor can have more than half the probability.
        counts
            .aliases
            .iter()
            .filter(|(_, n)| **n as f32 / (counts.total_outgoing as f32 + 0.5) >= 0.65)
            .take(slots)
            .map(|(alias, _)| alias.clone())
            .collect()
    }
}

#[derive(Default, PartialEq, Eq)]
enum ServerHealth {
    #[default]
    Healthy,
    Backoff,
    DisabledError,
}

#[derive(Default)]
struct ServerBudget {
    health: ServerHealth,
    consecutive_misses: u8,
    calibrated_cold_ms: Option<u64>,
}

#[derive(Default)]
struct PrewarmStats {
    launched: u64,
    hits: u64,
    ready_hits: u64,
    in_flight_hits: u64,
    misses_expired: u64,
    misses_evicted: u64,
    errors: u64,
    skipped_fast: u64,
    skipped_budget: u64,
    skipped_backoff: u64,
    skipped_disabled: u64,
}

struct WarmOutcome {
    result: Result<Client>,
    elapsed_ms: u64,
}

struct PendingWarm {
    alias: String,
    started_at: Instant,
    deadline: Instant,
    process: Arc<Process>,
    ready: mpsc::Receiver<WarmOutcome>,
    finished: bool,
    worker: Option<JoinHandle<()>>,
}

impl PendingWarm {
    fn start(root: &Path, alias: String, server: &Arc<Server>, ttl_ms: u64) -> Result<Self> {
        let started_at = Instant::now();
        let deadline = started_at + Duration::from_millis(server.timeout_ms);
        let idle = Duration::from_millis(ttl_ms.min(server.idle_ms));
        let client = Client::start_speculative(server.clone(), root, idle)?;
        let process = client.process();
        let (tx, ready) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("bloody-tools-prewarm".into())
            .spawn(move || {
                let result = client.request(Request::Warm).into_result().map(|_| client);
                let elapsed_ms = started_at.elapsed().as_millis() as u64;
                let _ = tx.send(WarmOutcome { result, elapsed_ms });
            })?;
        Ok(Self {
            alias,
            started_at,
            deadline,
            process,
            ready,
            finished: false,
            worker: Some(worker),
        })
    }

    fn wait(
        &mut self,
        timeout: Duration,
    ) -> std::result::Result<WarmOutcome, mpsc::RecvTimeoutError> {
        let result = self.ready.recv_timeout(timeout);
        self.finished = !matches!(result, Err(mpsc::RecvTimeoutError::Timeout));
        result
    }

    fn abort(&self) {
        self.process.finish(Duration::ZERO);
    }
}

impl Drop for PendingWarm {
    fn drop(&mut self) {
        if !self.finished {
            self.abort();
            // A detached helper can keep stdout open after the server exits.
            let _ = self.wait(Duration::from_millis(160));
        }
        if self.finished
            && let Some(worker) = self.worker.take()
        {
            let _ = worker.join();
        }
    }
}

#[derive(Default)]
pub(super) struct Prewarm {
    signal: Option<Signal>,
    predictor: Predictor,
    pending_warm: Vec<PendingWarm>,
    budgets: BTreeMap<String, ServerBudget>,
    stats: PrewarmStats,
}

impl Prewarm {
    fn budget(&mut self, alias: &str) -> &mut ServerBudget {
        self.budgets.entry(alias.to_owned()).or_default()
    }

    fn eligible(&mut self, alias: &str, config: &PrewarmConfig) -> bool {
        let budget = self.budget(alias);
        match budget.health {
            ServerHealth::Backoff => self.stats.skipped_backoff += 1,
            ServerHealth::DisabledError => self.stats.skipped_disabled += 1,
            ServerHealth::Healthy
                if budget
                    .calibrated_cold_ms
                    .is_some_and(|ms| ms < config.min_cold_ms) =>
            {
                self.stats.skipped_fast += 1
            }
            ServerHealth::Healthy => return true,
        }
        false
    }

    fn disable(&mut self, alias: &str) {
        self.stats.errors += 1;
        self.budget(alias).health = ServerHealth::DisabledError;
    }

    pub(super) fn success(&mut self, alias: &str) {
        let b = self.budget(alias);
        b.consecutive_misses = 0;
        if b.health == ServerHealth::Backoff {
            b.health = ServerHealth::Healthy;
        }
    }

    pub(super) fn miss(&mut self, alias: &str, config: &PrewarmConfig, expired: bool) {
        if expired {
            self.stats.misses_expired += 1;
        } else {
            self.stats.misses_evicted += 1;
        }
        let b = self.budget(alias);
        b.consecutive_misses = b.consecutive_misses.saturating_add(1);
        if b.consecutive_misses >= config.max_consecutive_misses
            && b.health == ServerHealth::Healthy
        {
            b.health = ServerHealth::Backoff;
        }
    }

    pub(super) fn hit(&mut self, alias: &str, in_flight: bool) {
        self.stats.hits += 1;
        if in_flight {
            self.stats.in_flight_hits += 1;
        } else {
            self.stats.ready_hits += 1;
        }
        self.success(alias);
    }

    fn complete(&mut self, alias: &str, outcome: WarmOutcome) -> Option<Client> {
        match outcome.result {
            Ok(client) => {
                self.budget(alias).calibrated_cold_ms = Some(outcome.elapsed_ms);
                Some(client)
            }
            Err(_) => {
                self.disable(alias);
                None
            }
        }
    }

    pub(super) fn reap(&mut self, live: &mut Vec<LiveEntry>, config: &PrewarmConfig) {
        let mut i = 0;
        while i < self.pending_warm.len() {
            let pending = &self.pending_warm[i];
            let outcome = match pending.ready.try_recv() {
                Ok(outcome) => Some(outcome),
                // An arriving call must join even at the deadline. The worker
                // enforces its own timeout when no foreground call arrives.
                Err(mpsc::TryRecvError::Empty) => {
                    i += 1;
                    continue;
                }
                Err(mpsc::TryRecvError::Disconnected) => None,
            };
            let mut pending = self.pending_warm.remove(i);
            pending.finished = true;
            if let Some(outcome) = outcome {
                if let Some(client) = self.complete(&pending.alias, outcome) {
                    live.push(LiveEntry {
                        alias: pending.alias.clone(),
                        client,
                        state: SlotState::WarmReady,
                    });
                }
            } else {
                pending.abort();
                self.disable(&pending.alias);
            }
        }
        live.retain(|entry| {
            if entry.client.running() {
                return true;
            }
            if entry.state == SlotState::WarmReady {
                self.miss(&entry.alias, config, true);
            }
            false
        });
    }

    pub(super) fn claim(&mut self, alias: &str) -> Result<Option<Client>> {
        let Some(i) = self.pending_warm.iter().position(|p| p.alias == alias) else {
            return Ok(None);
        };
        let mut pending = self.pending_warm.remove(i);
        let remaining = pending.deadline.saturating_duration_since(Instant::now());
        match pending.wait(remaining) {
            Ok(outcome) if !matches!(&outcome.result, Err(e) if e.code == "timeout") => {
                let client = self.complete(alias, outcome);
                if client.is_some() {
                    self.hit(alias, true);
                }
                Ok(client)
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                pending.abort();
                self.disable(alias);
                Ok(None)
            }
            _ => {
                pending.abort();
                self.disable(alias);
                Err(Error::new("timeout", "Backend timed out."))
            }
        }
    }

    pub(super) fn pending_count(&self) -> usize {
        self.pending_warm.len()
    }

    pub(super) fn evict_pending(&mut self, config: &PrewarmConfig) -> bool {
        let Some((i, _)) = self
            .pending_warm
            .iter()
            .enumerate()
            .min_by_key(|(_, p)| p.started_at)
        else {
            return false;
        };
        let pending = self.pending_warm.remove(i);
        pending.abort();
        self.miss(&pending.alias, config, false);
        true
    }

    fn abort_all(&self) {
        for pending in &self.pending_warm {
            pending.abort();
        }
    }
}

impl Backends {
    pub(crate) fn enable_prewarm(&mut self) {
        self.prewarm = Some(Box::default());
    }

    pub(crate) fn record(&self, signal: impl FnOnce() -> Signal) {
        if let Some(state) = &self.prewarm {
            state.borrow_mut().signal = Some(signal());
        }
    }

    pub(crate) fn take_signal(&self) -> Option<Signal> {
        self.prewarm.as_ref()?.borrow_mut().signal.take()
    }

    pub(crate) fn maybe_prewarm(&self, root: &Path, signal: Signal) {
        let Some(state) = &self.prewarm else { return };
        let config = &self.prewarm_config;
        let slots = config.max_slots.min(self.max_live);
        let mut state = state.borrow_mut();
        let mut live = self.live.borrow_mut();
        state.reap(&mut live, config);
        for alias in state.predictor.predict(signal, slots) {
            let Some(server) = self.servers.get(&alias) else {
                continue;
            };
            if server.idle_ms == 0
                || live.iter().any(|e| e.alias == alias)
                || state.pending_warm.iter().any(|p| p.alias == alias)
                || !state.eligible(&alias, config)
            {
                continue;
            }
            let pending = state.pending_count();
            let ready = live
                .iter()
                .filter(|e| e.state == SlotState::WarmReady)
                .count();
            if pending + ready >= slots || pending + live.len() >= self.max_live {
                state.stats.skipped_budget += 1;
                continue;
            }
            if self.check_launch(&alias, server).is_err() {
                state.disable(&alias);
                continue;
            }
            match PendingWarm::start(root, alias.clone(), server, config.ttl_ms) {
                Ok(pending) => {
                    state.stats.launched += 1;
                    state.pending_warm.push(pending);
                }
                Err(_) => state.disable(&alias),
            }
        }
    }

    pub(super) fn disconnect(&self) {
        // Signal every shutdown before waiting for any worker or idle client.
        let mut live = self.live.borrow_mut();
        for entry in live.iter_mut() {
            entry.client.shutdown();
        }
        if let Some(state) = &self.prewarm {
            let mut state = state.borrow_mut();
            state.abort_all();
            for pending in std::mem::take(&mut state.pending_warm) {
                state.miss(&pending.alias, &self.prewarm_config, false);
            }
            for entry in live.iter() {
                if entry.state == SlotState::WarmReady {
                    state.miss(&entry.alias, &self.prewarm_config, false);
                }
            }
        }
        live.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn config_defaults_and_bounds() {
        let plain = r#"{"version":1,"servers":{}}"#;
        let manifest: super::super::Manifest = serde_json::from_str(plain).unwrap();
        assert_eq!(serde_json::to_string(&manifest).unwrap(), plain);
        let config: PrewarmConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(
            serde_json::to_value(config).unwrap(),
            json!({"max_slots":1,"ttl_ms":4000,"min_cold_ms":20,"max_consecutive_misses":3})
        );
        for (field, low, high) in [
            ("max_slots", 1, 3),
            ("ttl_ms", 100, 30_000),
            ("min_cold_ms", 0, 10_000),
            ("max_consecutive_misses", 1, 10),
        ] {
            for v in [low - 1, low, high, high + 1] {
                let parsed = serde_json::from_value::<PrewarmConfig>(json!({(field): v}));
                assert_eq!(
                    parsed.is_ok_and(|c| c.check().is_ok()),
                    (low..=high).contains(&v),
                    "{field} = {v}"
                );
            }
        }
        assert!(serde_json::from_str::<PrewarmConfig>(r#"{"enabled":true}"#).is_err());
    }

    #[test]
    fn help_limits_ambiguity_and_low_scores() {
        let mut p = Predictor::default();
        assert_eq!(p.predict(Signal::ExactHelp("demo".into()), 1), ["demo"]);
        let mut query = |exact, rows: &[(&str, f32)]| {
            p.predict(
                Signal::QueryHelp(
                    rows.iter()
                        .map(|(name, score)| ScoredRow {
                            row: json!({"name":name}),
                            score: *score,
                            exact,
                        })
                        .collect(),
                ),
                2,
            )
        };
        assert!(query(false, &[]).is_empty());
        assert!(query(true, &[("grep", 1.), ("a__grep", 1.)]).is_empty());
        assert!(query(true, &[("a__x", 1.), ("b__x", 1.), ("c__x", 1.)]).is_empty());
        assert_eq!(query(true, &[("a__x", 1.), ("b__x", 1.)]), ["a", "b"]);
        assert!(query(false, &[("a__x", 1.79)]).is_empty());
        assert!(query(false, &[("a__x", 10.), ("read", 8.5)]).is_empty());
        assert_eq!(
            query(
                false,
                &[("a__x", 10.), ("read", 8.4), ("a__y", 8.), ("b__z", 6.5)]
            ),
            ["a", "b"]
        );
        assert_eq!(query(false, &[("a__x", 10.), ("b__z", 6.4)]), ["a"]);
        assert_eq!(query(false, &[("a__x", 1.8), ("b__z", 1.79)]), ["a"]);
    }

    fn event(p: &mut Predictor, name: &str) -> Vec<String> {
        let key = match name {
            "a" | "b" => EventKey::Backend {
                alias: name.into(),
                tool: "echo".into(),
            },
            _ => EventKey::Native(name.into()),
        };
        p.predict(Signal::ToolExecuted(key), 1)
    }

    #[test]
    fn bigram_wins_over_common_native_predecessor() {
        let mut p = Predictor::default();
        for _ in 0..8 {
            event(&mut p, "read");
            event(&mut p, "grep");
        }
        for _ in 0..2 {
            event(&mut p, "a");
            assert!(event(&mut p, "read").is_empty());
            event(&mut p, "b");
        }
        event(&mut p, "a");
        assert_eq!(event(&mut p, "read"), ["b"]);
        event(&mut p, "find");
        assert!(event(&mut p, "read").is_empty());
    }

    #[test]
    fn unigram_needs_three_samples_and_counts_native_successors() {
        let mut p = Predictor::default();
        for name in ["find", "ls", "stat"] {
            event(&mut p, name);
            assert!(event(&mut p, "read").is_empty());
            event(&mut p, "b");
        }
        event(&mut p, "grep");
        assert_eq!(event(&mut p, "read"), ["b"]);
        for i in 0..3 {
            event(&mut p, &format!("native{i}"));
            event(&mut p, "read");
        }
        event(&mut p, "other");
        assert!(event(&mut p, "read").is_empty());
        for i in 0..100 {
            event(&mut p, &i.to_string());
        }
        assert_eq!(p.history.len(), 16);
        assert_eq!(p.transitions.len(), 64);
        assert!(event(&mut p, "read").is_empty());
    }

    #[test]
    fn backoff_recovers_but_errors_and_fast_calibration_stick() {
        let config = PrewarmConfig::default();
        let mut state = Prewarm::default();
        for expired in [false, true, true] {
            assert!(state.eligible("a", &config));
            state.miss("a", &config, expired);
        }
        assert!(!state.eligible("a", &config));
        state.success("a");
        assert!(state.eligible("a", &config));
        state.disable("a");
        state.success("a");
        assert!(!state.eligible("a", &config));
        state.budget("b").calibrated_cold_ms = Some(19);
        assert!(!state.eligible("b", &config));
        state.budget("b").calibrated_cold_ms = Some(20);
        assert!(state.eligible("b", &config));
        assert_eq!(state.stats.skipped_fast, 1);
        assert_eq!(state.stats.misses_expired, 2);
        assert_eq!(state.stats.misses_evicted, 1);
    }
}
