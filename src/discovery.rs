use crate::{
    backends::Backends,
    catalog::{TOOLS, Tool},
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(crate) fn matches_json(rows: Vec<Value>) -> Value {
    let mut result = json!({"note": "These are the closest matches, so check each tool's description before calling it."});
    result["tools"] = Value::Array(rows);
    result
}

#[derive(Default)]
pub(crate) struct Index {
    rows: Vec<Value>,
    names: BTreeMap<String, Vec<usize>>,
    terms: BTreeMap<String, Vec<(usize, f32)>>,
}

impl Index {
    pub fn new(backends: &Backends, enabled: impl Fn(&Tool) -> bool, cli: bool) -> Self {
        let mut index = Self::default();
        for t in TOOLS.iter().filter(|t| enabled(t)) {
            let mut row = json!({"name": t.name, "description": t.about});
            if cli {
                row["usage"] = t.usage().into();
            }
            index.add(
                row,
                t.about,
                t.fields.iter().map(|f| f.name),
                t.aliases,
                t.uses,
            );
        }
        backends.index_tools(&mut index);
        index
    }

    pub fn add<'a>(
        &mut self,
        row: Value,
        description: &str,
        parameters: impl Iterator<Item = &'a str>,
        aliases: &[&str],
        uses: &str,
    ) {
        let mut weights = BTreeMap::new();
        let mut field = |text: &str, weight: f32| {
            for token in words(text) {
                *weights.entry(token).or_insert(0.0) += weight;
            }
        };
        let name = row["name"].as_str().unwrap();
        let mut exact = |name: &str| {
            self.names
                .entry(name.to_ascii_lowercase())
                .or_default()
                .push(self.rows.len());
        };
        exact(name);
        if let Some((server, id)) = name.split_once("__") {
            exact(id);
            exact(&format!("{server}.{id}"));
            field(server, 1.0);
            field(id, 5.0);
        } else {
            exact(&format!("brisk_{name}"));
            field(name, 5.0);
        }
        for alias in aliases {
            exact(alias);
            field(alias, 2.0);
        }
        field(uses, 3.0);
        for parameter in parameters {
            field(parameter, 1.2);
        }
        field(description, 1.0);
        // Saturate repeated mentions and discount long, less focused descriptors.
        let norm = 0.8 + weights.len().min(80) as f32 / 40.0;
        for (word, tf) in weights {
            self.terms
                .entry(word)
                .or_default()
                .push((self.rows.len(), tf / (tf + norm)));
        }
        self.rows.push(row);
    }

    pub fn search(&self, query: &str) -> Vec<Value> {
        let q = query.trim();
        if q.is_empty() {
            return self.rows.clone();
        }
        let input = &q[..q.floor_char_boundary(4096.min(q.len()))];
        if let Some(ids) = self.names.get(&input.to_ascii_lowercase()) {
            return ids.iter().take(5).map(|&i| self.rows[i].clone()).collect();
        }

        let mut scores = vec![0.0_f32; self.rows.len()];
        let mut matches = vec![0.0_f32; scores.len()];
        let mut query_words: Vec<_> = words(input).take(32).collect();
        query_words.sort_unstable();
        query_words.dedup();
        for word in query_words {
            matches.fill(0.0);
            // Request verbs carry little information about the object of a task.
            let importance = match word.as_str() {
                "send" | "show" | "return" | "give" | "use" | "inspect" | "using" => 0.1,
                "open" | "whole" | "all" | "available" | "file" | "tool" | "name" | "path"
                | "check" => 0.6,
                _ => 1.0,
            };
            let mut apply = |hits: &[(usize, f32)], strength: f32| {
                let idf = ((self.rows.len() + 1) as f32 / (hits.len() as f32 + 0.5)).ln();
                for &(i, weight) in hits {
                    matches[i] = matches[i].max(weight * idf * strength);
                }
            };
            if let Some(hits) = self.terms.get(&word) {
                apply(hits, 1.0);
            } else if word.len() >= 5 && word.is_ascii() {
                for (candidate, hits) in &self.terms {
                    if one_edit(word.as_bytes(), candidate.as_bytes()) {
                        apply(hits, 0.7);
                    }
                }
            }
            for synonym in synonyms(&word) {
                if let Some(hits) = self.terms.get(*synonym) {
                    apply(hits, 0.75);
                }
            }
            for (score, evidence) in scores.iter_mut().zip(&matches) {
                *score += importance * evidence;
            }
        }
        let mut ranked: Vec<_> = scores.into_iter().enumerate().collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        let cutoff = (ranked.first().map_or(0.0, |hit| hit.1) * 0.3).max(0.45);
        ranked
            .into_iter()
            .take(5)
            .take_while(|(_, score)| *score >= cutoff)
            .map(|(i, _)| self.rows[i].clone())
            .collect()
    }
}

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| !c.is_alphanumeric())
        .flat_map(|word| {
            let ends = word.char_indices().filter_map(|(i, c)| {
                (i > 0 && c.is_uppercase() && word.as_bytes()[i - 1].is_ascii_lowercase())
                    .then_some(i)
            });
            ends.chain(std::iter::once(word.len()))
                .scan(0, |start, end| {
                    let part = &word[*start..end];
                    *start = end;
                    Some(part)
                })
        })
        .filter(|w| w.len() > 1)
        .map(str::to_lowercase)
        .filter(|w| !STOP_WORDS.contains(&w.as_str()))
        .map(|mut w| {
            if w.ends_with("sses") {
                w.truncate(w.len() - 2);
            } else if w.len() > 4 && w.ends_with("ies") {
                w.truncate(w.len() - 3);
                w.push('y');
            } else if w.len() > 3
                && w.ends_with('s')
                && !w.ends_with("ss")
                && !w.ends_with("us")
                && !w.ends_with("is")
            {
                w.pop();
            }
            w
        })
}

const STOP_WORDS: &[&str] = &[
    "an", "and", "are", "as", "at", "be", "by", "can", "do", "does", "for", "from", "get", "have",
    "how", "in", "into", "is", "it", "me", "my", "of", "on", "or", "please", "some", "that", "the",
    "these", "this", "to", "up", "was", "what", "when", "where", "which", "who", "with", "you",
];

fn synonyms(word: &str) -> &'static [&'static str] {
    const GROUPS: &[&[&str]] = &[
        &["list", "enumerate"],
        &["sort", "order", "arrange"],
        &["search", "find", "locate"],
        &["run", "execute", "invoke", "call"],
        &["folder", "directory"],
        &["remove", "delete"],
        &["application", "app", "program"],
        &["start", "begin"],
        &["stop", "end"],
        &["config", "configuration"],
        &["repo", "repository"],
        &["display", "monitor", "screen"],
        &["picture", "image"],
        &["notify", "notification"],
        &["position", "coordinate"],
        &["modified", "changed"],
        &["change", "modification"],
    ];
    GROUPS
        .iter()
        .find(|group| group.contains(&word))
        .copied()
        .unwrap_or_default()
}

fn one_edit(a: &[u8], b: &[u8]) -> bool {
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let common = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    match (&a[common..], &b[common..]) {
        ([x, y, tail @ ..], [v, w, rest @ ..]) if x == w && y == v && tail == rest => true,
        ([_, tail @ ..], [_, rest @ ..]) if tail == rest => true,
        ([_, tail @ ..], rest) if tail == rest => true,
        (tail, [_, rest @ ..]) if tail == rest => true,
        _ => false,
    }
}
