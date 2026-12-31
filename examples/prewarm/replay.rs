use super::{Search, alias, pct, routes};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Trace {
    id: String,
    steps: Vec<Step>,
}

#[derive(Deserialize)]
struct Step {
    kind: String,
    tool: String,
    #[serde(default)]
    query: String,
    think_ms_before: u64,
}

impl Step {
    fn server(&self) -> Option<&str> {
        alias(&self.tool)
    }
}

#[derive(Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum Policy {
    Lazy,
    LongerIdle,
    ExactHelp,
    HelpAll,
    Hybrid,
    Oracle,
}
use Policy::*;

#[derive(Clone, Copy, Serialize)]
struct Config {
    max_live: usize,
    idle_ms: u64,
    cold_ms: u64,
    mib: u64,
}

#[derive(Default, Serialize)]
struct Stats {
    calls: u64,
    cold: u64,
    launches: u64,
    claimed: u64,
    ready: u64,
    blocked_ms: u64,
    wall_ms: u64,
    resident_ms: u64,
    wasted_ms: u64,
    peak: usize,
    help_before_cold: u64,
    help_opportunities: u64,
    oracle_opportunities: u64,
}

struct Slot {
    name: String,
    started: u64,
    expires: u64,
    pending: bool,
}

impl Slot {
    fn close(self, now: u64, stats: &mut Stats) {
        let lifetime = now.min(self.expires) - self.started;
        stats.resident_ms += lifetime;
        if self.pending {
            stats.wasted_ms += lifetime;
        }
    }
}

// Only completed invocations are available. Non-backend successors compete for mass.
fn predict(history: &[&Step]) -> Option<String> {
    for order in [2, 1] {
        if history.len() <= order {
            continue;
        }
        let mut counts = BTreeMap::new();
        for w in history.windows(order + 1) {
            if w[..order]
                .iter()
                .zip(&history[history.len() - order..])
                .all(|(a, b)| a.tool == b.tool)
            {
                *counts.entry(w[order].server()).or_insert(0_u32) += 1;
            }
        }
        let n = counts.values().sum::<u32>();
        if n < 2 {
            continue;
        }
        let denom = n as f64 + 0.25 * counts.len() as f64;
        let (target, k) = counts.into_iter().max_by_key(|(_, k)| *k)?;
        return target
            .filter(|_| k >= 2 && (k as f64 + 0.25) / denom >= 0.60)
            .map(str::to_owned);
    }
    None
}

fn simulate(
    trace: &Trace,
    cfg: Config,
    policy: Policy,
    search: &Search,
    cutoff: f32,
    stats: &mut Stats,
) {
    let mut now = 0;
    let ttl = cfg.idle_ms.min(5000);
    let mut slots: Vec<Slot> = Vec::new();
    let mut history = vec![];
    for (i, step) in trace.steps.iter().enumerate() {
        let gap = step.think_ms_before;
        let eligible = i > 0
            && slots.len() < cfg.max_live
            && gap >= cfg.cold_ms
            && gap < ttl
            && !slots.iter().any(|s| Some(s.name.as_str()) == step.server());
        now += gap;
        for s in slots.extract_if(.., |s| s.expires <= now) {
            s.close(now, stats);
        }
        if let Some(name) = step.server() {
            stats.calls += 1;
            let mut slot = if let Some(j) = slots.iter().position(|s| s.name == name) {
                slots.remove(j)
            } else {
                stats.cold += 1;
                if policy == Lazy {
                    let help = i > 0 && trace.steps[i - 1].kind.starts_with("help_");
                    stats.help_before_cold += u64::from(help);
                    stats.help_opportunities += u64::from(help && eligible);
                    stats.oracle_opportunities += u64::from(eligible);
                }
                if slots.len() == cfg.max_live {
                    let j = slots.iter().position(|s| s.pending).unwrap_or(0);
                    slots.remove(j).close(now, stats);
                }
                Slot {
                    name: name.to_owned(),
                    started: now,
                    expires: 0,
                    pending: false,
                }
            };
            let wait = (slot.started + cfg.cold_ms).saturating_sub(now);
            if slot.pending {
                stats.claimed += 1;
                stats.ready += u64::from(wait == 0);
                slot.pending = false;
            }
            stats.blocked_ms += wait;
            now += wait;
            slot.expires = now + cfg.idle_ms;
            slots.push(slot);
            for s in slots.extract_if(.., |s| s.expires <= now) {
                s.close(now, stats);
            }
        }
        stats.peak = stats.peak.max(slots.len());
        if matches!(step.kind.as_str(), "native" | "backend") {
            history.push(step);
            if history.len() > 16 {
                history.remove(0);
            }
        }
        if slots.len() == cfg.max_live || slots.iter().any(|s| s.pending) {
            continue;
        }
        let target = match policy {
            Lazy | LongerIdle => None,
            // Every gap covers the slowest start. Waiting until the last reply
            // before demand preserves the most TTL and avoids occupying a slot early.
            Oracle => trace
                .steps
                .get(i + 1)
                .filter(|next| next.think_ms_before < ttl)
                .and_then(Step::server)
                .map(str::to_owned),
            _ if step.kind == "help_name" => search(&step.query)
                .first()
                .filter(|(name, score)| score.is_none() && *name == step.query)
                .and_then(|(name, _)| alias(name))
                .map(str::to_owned),
            HelpAll | Hybrid if step.kind == "help_query" => {
                routes(search, &step.query, cutoff).into_iter().next()
            }
            Hybrid => predict(&history),
            _ => None,
        };
        if let Some(name) = target
            && !slots.iter().any(|s| s.name == name)
        {
            slots.push(Slot {
                name,
                started: now,
                expires: now + ttl,
                pending: true,
            });
            stats.launches += 1;
            stats.peak = stats.peak.max(slots.len());
        }
    }
    for s in slots {
        s.close(now, stats);
    }
    stats.wall_ms += now;
    assert!(
        stats.peak <= cfg.max_live
            && stats.ready <= stats.claimed
            && stats.claimed <= stats.launches
    );
}

fn comparison(s: &Stats, base: &Stats, mib: u64) -> Value {
    let saved = base.blocked_ms as i64 - s.blocked_ms as i64;
    json!({"saved_ms":saved,"blocked_pct":pct(saved as f64,base.blocked_ms as f64),
        "wall_pct":pct(saved as f64,base.wall_ms as f64),
        "avoided":base.cold as i64-s.cold as i64,
        "incremental_mib_s":(s.resident_ms as f64-base.resident_ms as f64)*mib as f64/1000.})
}

fn matrix(traces: &[Trace], cfg: Config, search: &Search, cutoff: f32, print: bool) -> Value {
    let run = |policy| {
        let mut s = Stats::default();
        let actual = if policy == LongerIdle {
            Config {
                idle_ms: 15000,
                ..cfg
            }
        } else {
            cfg
        };
        for trace in traces {
            simulate(trace, actual, policy, search, cutoff, &mut s);
        }
        s
    };
    let lazy = run(Lazy);
    let tuned = run(LongerIdle);
    let mut rows = vec![];
    for policy in [Lazy, LongerIdle, ExactHelp, HelpAll, Hybrid, Oracle] {
        let s = run(policy);
        let hit = pct(s.claimed as f64, s.launches as f64);
        let l = comparison(&s, &lazy, cfg.mib);
        let t = comparison(&s, &tuned, cfg.mib);
        let wasted = s.launches - s.claimed;
        let waste = s.wasted_ms as f64 * cfg.mib as f64 / 1000.;
        let row = json!({"policy":policy,"stats":s,"hit_pct":hit,"vs_lazy":l,"vs_longer":t,
            "wasted":wasted,"wasted_mib_s":waste,"total_mib_s":s.resident_ms as f64*cfg.mib as f64/1000.,
            "memory_ratio_vs_longer":s.resident_ms as f64/tuned.resident_ms as f64});
        if print {
            eprintln!(
                "| {} | {} | {} | {} | {}/{}/{} | {} | {} | {} / {} | {} / {} | {} / {} | {} / {:.1} | {} |",
                cfg.cold_ms,
                cfg.max_live,
                cfg.idle_ms,
                row["policy"].as_str().unwrap(),
                s.launches,
                s.claimed,
                s.ready,
                row["hit_pct"],
                l["avoided"],
                l["saved_ms"],
                l["blocked_pct"],
                t["saved_ms"],
                t["blocked_pct"],
                l["wall_pct"],
                t["wall_pct"],
                wasted,
                waste,
                l["incremental_mib_s"]
            );
        }
        rows.push(row);
    }
    let rate = |n| pct(n as f64, lazy.cold as f64);
    json!({"config":cfg,"help_pct":rate(lazy.help_before_cold),
        "opportunity_pct":rate(lazy.help_opportunities),"oracle_eligible_pct":rate(lazy.oracle_opportunities),
        "oracle_pct":rows.last().unwrap()["vs_lazy"]["blocked_pct"],"rows":rows})
}

pub fn run(search: &Search, cutoff: f32) -> Value {
    let mut traces: Vec<Trace> =
        serde_json::from_str(include_str!("../../tests/fixtures/prewarm/sessions.json")).unwrap();
    traces.push(
        serde_json::from_str(include_str!(
            "../../tests/fixtures/prewarm/compact_advertised_direct.json"
        ))
        .unwrap(),
    );
    assert_eq!(traces.len(), 7);
    for trace in &traces {
        for step in &trace.steps {
            assert_eq!(step.kind == "backend", step.server().is_some());
            assert!(step.think_ms_before >= 800);
        }
    }
    eprintln!(
        "\n| Cold ms | Slots | Idle ms | Policy | Launch/claim/ready | Hit % | Avoided | Lazy ms / % | Longer ms / % | Wall % lazy / longer | Waste # / MiB-s | Extra MiB-s vs lazy |\n|---|---|---|---|---|---|---|---|---|---|---|---|"
    );
    let mut results = vec![];
    for (cold_ms, mib) in [(50, 30), (250, 80), (800, 150)] {
        for max_live in [1, 2] {
            for idle_ms in [5000, 15000] {
                let cfg = Config {
                    cold_ms,
                    mib,
                    max_live,
                    idle_ms,
                };
                let mut total = matrix(&traces, cfg, search, cutoff, true);
                total["traces"] = traces
                    .iter()
                    .map(|t| {
                        (
                            t.id.clone(),
                            matrix(std::slice::from_ref(t), cfg, search, cutoff, false),
                        )
                    })
                    .collect();
                results.push(total);
            }
        }
    }
    eprintln!(
        "\n| Cold ms | Slots | Idle ms | Cold calls | Help before cold % | Eligible help % | Eligible any % | Oracle saving % |\n|---|---|---|---|---|---|---|---|"
    );
    for result in &results {
        let c = &result["config"];
        eprintln!(
            "| {} | {} | {} | {} | {} | {} | {} | {} |",
            c["cold_ms"],
            c["max_live"],
            c["idle_ms"],
            result["rows"][0]["stats"]["cold"],
            result["help_pct"],
            result["opportunity_pct"],
            result["oracle_eligible_pct"],
            result["oracle_pct"]
        );
    }
    json!(results)
}
