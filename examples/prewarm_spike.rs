//! Run with --release. JSON goes to stdout and Markdown tables to stderr.
#[path = "prewarm/replay.rs"]
mod replay;
#[cfg(windows)]
#[path = "prewarm/windows.rs"]
mod windows;

use bloody_tools::discovery_probe;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

type Search<'a> = dyn Fn(&str) -> Vec<(String, Option<f32>)> + 'a;
const SERVERS: [&str; 4] = ["gateway", "warden", "memory", "everything"];

fn pct(n: f64, d: f64) -> Option<f64> {
    (d > 0.).then(|| (10000. * n / d).round() / 100.)
}

#[derive(Deserialize)]
struct Question {
    query: String,
    server: Option<String>,
    #[serde(default)]
    split: String,
    expect: Vec<String>,
}

fn questions(input: &str) -> Vec<Question> {
    input
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn alias(name: &str) -> Option<&str> {
    name.split_once("__").map(|(s, _)| s)
}

fn routes(search: &Search, query: &str, threshold: f32) -> Vec<String> {
    if query.trim().is_empty() {
        return vec![];
    }
    let hits = search(query);
    let Some((first, score)) = hits.first() else {
        return vec![];
    };
    let Some(top) = alias(first) else {
        return vec![];
    };
    // None denotes the exact-name shortcut. Reject ties including native collisions.
    if score.is_some_and(|s| s < threshold)
        || hits
            .iter()
            .any(|(name, s)| s == score && alias(name) != Some(top))
    {
        return vec![];
    }
    let mut out = vec![];
    for (name, _) in &hits {
        if let Some(server) = alias(name)
            && !out.iter().any(|s| s == server)
        {
            out.push(server.to_owned());
        }
    }
    out.truncate(3);
    out
}

#[derive(Default)]
struct Accuracy {
    by_server: BTreeMap<String, [usize; 2]>,
    predicted: usize,
    recall: [usize; 3],
    native: [usize; 2],
    negative: [usize; 2],
}

fn evaluate(search: &Search, questions: &[Question], threshold: f32) -> Accuracy {
    let mut a = Accuracy::default();
    for q in questions {
        let guesses = routes(search, &q.query, threshold);
        let launch = usize::from(!guesses.is_empty());
        if let Some(target) = &q.server {
            assert!(SERVERS.contains(&target.as_str()));
            a.predicted += launch;
            let counts = a.by_server.entry(target.clone()).or_default();
            counts[1] += 1;
            if let Some(i) = guesses.iter().position(|s| s == target) {
                counts[0] += usize::from(i == 0);
                for count in &mut a.recall[i..] {
                    *count += 1;
                }
            }
        } else {
            let counts = if q.expect.is_empty() {
                &mut a.negative
            } else {
                &mut a.native
            };
            counts[0] += launch;
            counts[1] += 1;
        }
    }
    a
}

fn report(search: &Search, label: &str, qs: &[Question], threshold: f32) -> Value {
    let a = evaluate(search, qs, threshold);
    let backend = a.by_server.values().map(|c| c[1]).sum::<usize>();
    assert_eq!(a.by_server.len(), 4);
    let macro_acc = a
        .by_server
        .values()
        .map(|[n, d]| *n as f64 / *d as f64)
        .sum::<f64>()
        / 4.;
    let fp = a.native[0] + a.negative[0];
    let rate = |[n, d]: [usize; 2]| pct(n as f64, d as f64);
    let result = json!({
        "set":label,"n":qs.len(),"server_correct_total":a.by_server,
        "backend_predictions":a.predicted,"precision1_pct":rate([a.recall[0],a.predicted]),
        "all_precision1_pct":rate([a.recall[0],a.predicted+fp]),
        "recall_pct":a.recall.map(|n|rate([n,backend])), "macro_pct":pct(macro_acc,1.),
        "native":a.native,"native_fp_pct":rate(a.native),"negative":a.negative,
        "negative_fp_pct":rate(a.negative),"combined_fp_pct":rate([fp,qs.len()-backend]),
        "cases":qs.iter().map(|q|json!({"query":q.query,"target":q.server,
          "hits":if q.query.trim().is_empty(){vec![]}else{search(&q.query)},
          "routes":routes(search,&q.query,threshold)})).collect::<Vec<_>>()
    });
    eprintln!(
        "| {label} | {} | {} | {} | {} | {} | {}/{} | {}/{} |",
        result["precision1_pct"],
        result["recall_pct"][0],
        result["recall_pct"][1],
        result["recall_pct"][2],
        result["macro_pct"],
        a.native[0],
        a.native[1],
        a.negative[0],
        a.negative[1]
    );
    result
}

fn overlap() -> Vec<Question> {
    [
        ("health", ""),
        ("top", ""),
        ("how much free memory is left", ""),
        ("list processes by memory use", ""),
        ("grep", ""),
        ("find", ""),
        ("find source files with search in their name", ""),
        ("grep tool_search in src", ""),
        ("echo", ""),
        ("ECHO", ""),
        ("search_nodes", ""),
        ("read", ""),
        ("", ""),
        ("   ", ""),
        ("list available tools", ""),
        ("memroy usage", ""),
        ("gateway__tool_search", "gateway"),
        ("memory.search_nodes", "memory"),
        ("everything__echo", "everything"),
        ("warden delt scan", "warden"),
    ]
    .into_iter()
    .map(|(q, s)| Question {
        query: q.into(),
        server: (!s.is_empty()).then(|| s.into()),
        expect: vec![],
        split: String::new(),
    })
    .collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut tools: Vec<Value> =
        serde_json::from_str(include_str!("../tests/fixtures/prewarm/catalog-tools.json"))?;
    tools.sort_by_key(|t| t["name"].as_str().unwrap().to_owned());
    let search = discovery_probe(&tools);
    let mut qs = questions(include_str!("../tests/fixtures/prewarm/questions64.jsonl"));
    qs.sort_by_key(|q| q.split != "tune");
    assert_eq!(qs.len(), 64);
    assert!(
        qs[..32].iter().all(|q| q.split == "tune")
            && qs[32..].iter().all(|q| q.split == "held-out")
    );
    let (_, _, std::cmp::Reverse(grid_step)) = (0..=32)
        .filter_map(|i| {
            let t = i as f32 / 4.;
            let a = evaluate(&search, &qs[..32], t);
            let safe = [a.native, a.negative].iter().all(|[n, d]| n * 20 <= *d);
            (safe && a.predicted > 0 && a.recall[0] * 100 >= 85 * a.predicted).then_some((
                a.recall[0],
                std::cmp::Reverse(a.predicted),
                std::cmp::Reverse(i),
            ))
        })
        .max()
        .expect("no qualifying tune cutoff");
    let threshold = grid_step as f32 / 4.;
    eprintln!(
        "Cutoff {threshold}\n\n| Set | P1 % | R1 % | R2 % | R3 % | Macro % | Native FP | Negative/overlap FP |\n|---|---|---|---|---|---|---|---|"
    );
    let mut accuracy = vec![
        report(&search, "tune", &qs[..32], threshold),
        report(&search, "held-out", &qs[32..], threshold),
        report(&search, "64", &qs, threshold),
    ];
    for (split, input) in [
        ("tune", include_str!("../tests/search/tune.jsonl")),
        ("held-out", include_str!("../tests/search/held-out.jsonl")),
    ] {
        for mut q in questions(input) {
            if !qs.iter().any(|p| p.query == q.query) {
                assert!(!q.expect.is_empty());
                q.split = split.into();
                qs.push(q);
            }
        }
    }
    assert_eq!(qs.len(), 72);
    accuracy.push(report(&search, "72", &qs, threshold));
    qs.sort_by_key(|q| q.split != "tune");
    assert_eq!(qs.iter().filter(|q| q.split == "tune").count(), 36);
    accuracy.push(report(&search, "72 held-out", &qs[36..], threshold));
    for name in ["gateway__echo", "warden__search_nodes", "everything__read"] {
        tools.push(json!({"name":name,"description":"","parameters":[]}));
    }
    let expanded = discovery_probe(&tools);
    accuracy.push(report(&expanded, "72 + collisions", &qs, threshold));
    accuracy.push(report(&expanded, "overlap", &overlap(), threshold));
    let replay = replay::run(&search, threshold);
    #[cfg(windows)]
    let os = windows::run()?;
    #[cfg(not(windows))]
    let os = "Windows required";
    println!(
        "{}",
        json!({"threshold":threshold,"accuracy":accuracy,"replay":replay,"os":os})
    );
    Ok(())
}
