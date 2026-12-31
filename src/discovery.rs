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
    terms: BTreeMap<String, Vec<Hit>>,
}

struct Hit {
    row: usize,
    weight: f32,
    keyword: bool,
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
        let mut field = |text: &str, weight: f32, keyword: bool| {
            for token in words(text) {
                let entry = weights.entry(token).or_insert((0.0, false));
                entry.0 += weight;
                entry.1 |= keyword;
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
            field(server, 1.0, true);
            field(id, 5.0, true);
        } else {
            exact(&format!("bloody_tools_{name}"));
            field(name, 5.0, true);
        }
        for alias in aliases {
            exact(alias);
            field(alias, 2.0, true);
        }
        field(uses, 3.0, true);
        for parameter in parameters {
            field(parameter, 1.2, true);
        }
        // A backend may describe its purpose only in prose. Native tools have curated terms.
        field(description, 1.0, name.contains("__"));
        // Saturate repeated mentions and discount long, less focused descriptors.
        let norm = 0.8 + weights.len().min(80) as f32 / 40.0;
        for (word, (tf, keyword)) in weights {
            self.terms.entry(word).or_default().push(Hit {
                row: self.rows.len(),
                weight: tf / (tf + norm),
                keyword,
            });
        }
        self.rows.push(row);
    }

    pub fn search(&self, query: &str) -> Vec<Value> {
        self.ranked(query, |row, _| row.clone())
    }

    pub fn search_with_hint(&self, query: &str) -> (Vec<Value>, Option<String>) {
        let hits = self.ranked(query, |row, score| (row.clone(), score));
        fn alias(row: &Value) -> Option<&str> {
            row["name"].as_str()?.split_once("__").map(|(a, _)| a)
        }
        let hint = hits.first().and_then(|(first, score)| {
            let top = alias(first)?;
            // Exact shortcuts all have score None. A native or other owner tied
            // for first place makes the prediction ambiguous.
            hits.iter()
                .all(|(row, s)| s != score || alias(row) == Some(top))
                .then(|| top.to_owned())
        });
        (hits.into_iter().map(|(row, _)| row).collect(), hint)
    }

    fn ranked<T>(&self, query: &str, emit: impl Fn(&Value, Option<f32>) -> T) -> Vec<T> {
        let q = query.trim();
        if q.is_empty() {
            return self.rows.iter().map(|row| emit(row, None)).collect();
        }
        let input = &q[..q.floor_char_boundary(4096.min(q.len()))];
        if let Some(ids) = self.names.get(&input.to_ascii_lowercase()) {
            return ids
                .iter()
                .take(5)
                .map(|&i| emit(&self.rows[i], None))
                .collect();
        }

        let mut scores = vec![0.0_f32; self.rows.len()];
        let mut matches = vec![0.0_f32; scores.len()];
        let mut has_filename = false;
        let mut query_words: Vec<_> = input
            .split_whitespace()
            .flat_map(|part| {
                let ext = extension(part);
                has_filename |= ext.is_some();
                words(ext.unwrap_or(part))
            })
            .take(32)
            .collect();
        query_words.sort_unstable();
        query_words.dedup();
        let long_query = query_words.len() >= 4;
        // A request to count CSV lines outweighs the file format by one rare term.
        if let Some(command) = operation(input, &query_words, has_filename)
            && let Some(ids) = self.names.get(command)
        {
            for &i in ids {
                if self.rows[i]["name"] == command {
                    scores[i] += (self.rows.len() as f32).ln();
                }
            }
        }
        // Request verbs carry little information about the object of a task.
        let weight = |word: &str| match word {
            "send" | "show" | "return" | "give" | "use" | "inspect" | "using" | "add" => 0.1,
            "one" | "two" | "many" | "item" | "between" | "left" | "right" | "time" | "list"
            | "entry" | "each" | "only" | "after" | "order"
                if long_query =>
            {
                0.25
            }
            "open" | "whole" | "all" | "available" | "file" | "tool" | "name" | "path"
            | "check" => 0.6,
            _ => 1.0,
        };
        const MIN_TYPO_LEN: usize = 5;
        let mut specific = has_filename;
        for word in query_words {
            matches.fill(0.0);
            let importance = weight(&word);
            let mut apply = |hits: &[Hit], strength: f32| {
                let idf = ((self.rows.len() + 1) as f32 / (hits.len() as f32 + 0.5)).ln();
                for hit in hits {
                    matches[hit.row] = matches[hit.row].max(hit.weight * idf * strength);
                }
            };
            if let Some(hits) = self.terms.get(&word) {
                specific |= importance == 1.0 && hits.len() == 1 && hits[0].keyword;
                apply(hits, 1.0);
            } else if word.len() >= MIN_TYPO_LEN && word.is_ascii() {
                let mut corrections = 0;
                let mut unique = false;
                for (candidate, hits) in &self.terms {
                    if one_edit(word.as_bytes(), candidate.as_bytes()) {
                        corrections += hits.len();
                        unique = corrections == 1
                            && hits[0].keyword
                            && candidate.len() >= MIN_TYPO_LEN
                            && weight(candidate) == 1.0;
                        apply(hits, 0.7);
                    }
                }
                specific |= importance == 1.0 && unique;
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
        // One distinctive term can identify a tool even in a small catalog.
        let minimum = if long_query && !specific { 1.6 } else { 0.45 };
        let cutoff = (ranked.first().map_or(0.0, |hit| hit.1) * 0.3).max(minimum);
        ranked
            .into_iter()
            .take(5)
            .take_while(|(_, score)| *score >= cutoff)
            .map(|(i, score)| emit(&self.rows[i], Some(score)))
            .collect()
    }
}

/// Replay flat search fixtures with all native tools. Exact matches have no score.
pub fn discovery_probe(tools: &[Value]) -> impl Fn(&str) -> Vec<(String, Option<f32>)> + use<> {
    let mut index = Index::new(&Backends::default(), |_| true, false);
    for tool in tools {
        index.add(
            json!({"name":tool["name"]}),
            tool["description"].as_str().unwrap(),
            tool["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p.as_str().unwrap()),
            &[],
            "",
        );
    }
    move |query| {
        index.ranked(query, |row, score| {
            (row["name"].as_str().unwrap().to_owned(), score)
        })
    }
}

fn operation(input: &str, words: &[String], has_filename: bool) -> Option<&'static str> {
    let mentions = |terms: &[&str]| words.iter().any(|word| terms.contains(&word.as_str()));
    let paths = mentions(&["path", "file", "filename"]);
    let folder = mentions(&["folder", "directory"]);
    if mentions(&["todo", "fixme"])
        && mentions(&[
            "find", "search", "list", "show", "look", "locate", "scan", "count", "grep",
        ])
        && (has_filename
            || paths
            || mentions(&[
                "comment",
                "source",
                "code",
                "repository",
                "repo",
                "project",
                "codebase",
            ]))
    {
        return Some("grep");
    }
    let bytes_only = mentions(&["byte"]) && !mentions(&["line", "word", "offset", "column"]);
    if has_filename
        && (mentions(&["size", "big"]) || bytes_only)
        && !folder
        && !mentions(&[
            "largest", "column", "field", "key", "property", "record", "row", "value",
        ])
        && !input
            .split_whitespace()
            .any(|word| word.eq_ignore_ascii_case("where"))
    {
        return Some("stat");
    }
    if mentions(&["line"]) {
        if line_match(input)
            || mentions(&[
                "contain",
                "containing",
                "matching",
                "match",
                "pattern",
                "regex",
                "literal",
                "preceding",
                "following",
                "side",
                "context",
            ])
        {
            return Some("grep");
        }
        return mentions(&["many", "total"]).then_some("count");
    }
    if mentions(&["json"])
        && (mentions(&["sort", "group", "deduplicate", "pluck"])
            || mentions(&["each", "every"]) && mentions(&["order", "ordered"]))
    {
        return Some("array");
    }
    if !paths {
        return None;
    }
    let glob = input.split_whitespace().any(|p| {
        p.starts_with("*.")
            || p.starts_with('.') && p.as_bytes().get(1).is_some_and(u8::is_ascii_alphabetic)
    });
    if (glob || mentions(&["ending"])) && !mentions(&["direct", "directly", "immediate", "shallow"])
    {
        return Some("find");
    }
    // Only boost a plain listing. Let size, recursion and other qualifiers rank normally.
    const LISTING: &[&str] = &[
        "list",
        "show",
        "give",
        "all",
        "every",
        "file",
        "filename",
        "path",
        "folder",
        "directory",
        "there",
        "inside",
    ];
    (folder && !has_filename && words.iter().all(|w| LISTING.contains(&w.as_str()))).then_some("ls")
}

fn line_match(input: &str) -> bool {
    const BOUNDARIES: &[&str] = &[
        "begin",
        "begins",
        "beginning",
        "start",
        "starts",
        "starting",
        "end",
        "ends",
        "ending",
    ];
    let parts = input.split_whitespace();
    parts.clone().zip(parts.skip(1)).any(|(verb, next)| {
        next.eq_ignore_ascii_case("with") && BOUNDARIES.iter().any(|v| verb.eq_ignore_ascii_case(v))
    })
}

// A filename like orders.csv should contribute the format without implying a sort.
fn extension(part: &str) -> Option<&str> {
    let token = part.trim_end_matches(|c: char| !c.is_alphanumeric());
    if let Some((stem, ext)) = token.rsplit_once('.')
        && !stem.is_empty()
        && (1..=8).contains(&ext.len())
        && ext.bytes().all(|b| b.is_ascii_alphabetic())
    {
        return Some(ext);
    }
    None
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
