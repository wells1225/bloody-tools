use rusqlite::Connection;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
};
use tempfile::tempdir;

struct Client {
    proc: Child,
    reader: BufReader<ChildStdout>,
    id: u64,
}

impl Client {
    fn open(path: &Path, legacy: Option<&Path>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_bloody-tools-recall"));
        command.arg("--db").arg(path);
        if let Some(file) = legacy {
            command.arg("--legacy").arg(file);
        }
        let mut proc = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let reader = BufReader::new(proc.stdout.take().unwrap());
        let mut client = Self {
            proc,
            reader,
            id: 0,
        };
        let init = client.request("initialize", json!({"protocolVersion":"2025-06-18"}));
        assert_eq!(init["protocolVersion"], "2025-06-18");
        writeln!(
            client.proc.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .unwrap();
        assert_eq!(
            client.request("tools/list", json!({}))["tools"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        client
    }

    fn exchange(&mut self, line: &str) -> Value {
        writeln!(self.proc.stdin.as_mut().unwrap(), "{line}").unwrap();
        let mut line = String::new();
        assert_ne!(
            self.reader.read_line(&mut line).unwrap(),
            0,
            "server closed stdout"
        );
        serde_json::from_str(&line).unwrap()
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let message = json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params});
        let response = self.exchange(&message.to_string());
        assert_eq!(response["id"], self.id);
        assert!(response.get("error").is_none(), "{response}");
        response["result"].clone()
    }

    fn tool(&mut self, name: &str, args: Value) -> Result<String, String> {
        let r = self.request("tools/call", json!({"name":name,"arguments":args}));
        let text = r["content"][0]["text"].as_str().unwrap().to_owned();
        if r["isError"] == false {
            Ok(text)
        } else {
            Err(text)
        }
    }
}

#[test]
fn invalid_messages_do_not_break_the_next_request() {
    let root = tempdir().unwrap();
    let mut client = Client::open(&root.path().join("messages.db"), None);
    for (line, code) in [
        ("{", -32700),
        ("{}", -32600),
        (r#"{"jsonrpc":"2.0","id":4,"method":"missing"}"#, -32601),
        (
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"bad"}}"#,
            -32602,
        ),
        (&"x".repeat(10 * 1024 * 1024 + 1), -32600),
    ] {
        assert_eq!(client.exchange(line)["error"]["code"], code);
    }
    assert_eq!(client.request("ping", json!({})), json!({}));
    client
        .tool(
            "remember",
            json!({"entity":"Tests","claim":"first","source":"test"}),
        )
        .unwrap();
    for id in ["n+1", "n01", "n0", "n-1", "n999", "x1"] {
        assert!(client.tool("expand_memory", json!({"id":id})).is_err());
    }
    assert!(
        client
            .tool("expand_memory", json!({"id":"n1","unknown":1}))
            .is_err()
    );
    assert!(
        client
            .tool("recall", json!({"query":"first","unknown":1}))
            .is_err()
    );
    assert!(
        client
            .tool("expand_memory", json!({"id":"n1"}))
            .unwrap()
            .contains("first")
    );
}

#[test]
fn flags_and_paths_are_checked_before_storing_any_notes() {
    let root = tempdir().unwrap();
    let path = root.path().join("db.sqlite");
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_bloody-tools-recall"))
            .current_dir(root.path())
            .args(args)
            .output()
            .unwrap()
    };
    let db = path.to_str().unwrap();
    assert!(invoke(&["--version"]).status.success());
    assert!(!invoke(&["--version", "--ignored"]).status.success());
    assert!(!invoke(&["--db", db, "--version"]).status.success());
    assert!(!invoke(&["--db", "db.sqlite"]).status.success());
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let alias = format!("{db}{suffix}");
        assert!(!invoke(&["--db", db, "--legacy", &alias]).status.success());
        if cfg!(any(windows, target_os = "macos")) {
            let upper = root.path().join(format!("DB.SQLITE{suffix}"));
            assert!(
                !invoke(&["--db", db, "--legacy", upper.to_str().unwrap()])
                    .status
                    .success()
            );
        }
    }
    assert!(!path.exists());
    let foreign = Connection::open(&path).unwrap();
    foreign
        .execute_batch("CREATE TABLE unrelated(n INTEGER); INSERT INTO unrelated VALUES(1);")
        .unwrap();
    drop(foreign);
    let before = fs::read(&path).unwrap();
    assert!(!invoke(&["--db", db]).status.success());
    assert_eq!(fs::read(&path).unwrap(), before);
}

#[test]
fn disconnected_reader_ends_cleanly() {
    let root = tempdir().unwrap();
    let mut proc = Command::new(env!("CARGO_BIN_EXE_bloody-tools-recall"))
        .arg("--db")
        .arg(root.path().join("pipe.db"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    drop(proc.stdout.take());
    writeln!(
        proc.stdin.take().unwrap(),
        "{}",
        json!({"id":1,"method":"ping","jsonrpc":"2.0"})
    )
    .unwrap();
    assert!(proc.wait().unwrap().success());
}

impl Drop for Client {
    fn drop(&mut self) {
        drop(self.proc.stdin.take());
        let status = self.proc.wait().unwrap();
        if !std::thread::panicking() {
            assert!(status.success(), "{status}");
        }
    }
}

#[test]
fn replacement_removes_search_postings_but_keeps_history() {
    let root = tempdir().unwrap();
    let path = root.path().join("revisions.db");
    let mut client = Client::open(&path, None);
    let note =
        |claim: &str| json!({"entity":"Release","claim":claim,"source":"plan","slot":"phase"});
    let old = client.tool("remember", note("retired draft")).unwrap();
    client.tool("remember", note("retired beta")).unwrap();
    client.tool("remember", note("current release")).unwrap();
    let db = Connection::open(&path).unwrap();
    let count = |term: &str| {
        db.query_row(
            "SELECT count(*) FROM terms WHERE terms MATCH ?",
            [term],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(count("retired"), 0);
    assert_eq!(count("current"), 1);
    assert!(
        client
            .tool("expand_memory", json!({"id":old}))
            .unwrap()
            .contains("retired draft")
    );
    drop(client);
    // Simulate a database from the original unversioned build that indexed all revisions.
    db.execute_batch(
        "DROP TABLE terms;
        CREATE VIRTUAL TABLE terms USING fts5(entity,claim,content='notes',content_rowid='id');
        INSERT INTO terms(terms) VALUES('rebuild');
        PRAGMA user_version=0;",
    )
    .unwrap();
    assert_eq!(count("retired"), 2);
    let mut reopened = Client::open(&path, None);
    assert_eq!(count("retired"), 0);
    assert_eq!(count("current"), 1);
    assert!(
        reopened
            .tool("expand_memory", json!({"id":old}))
            .unwrap()
            .contains("retired draft")
    );
}

#[test]
fn legacy_matches_valid_entities_once_and_combines_with_native() {
    let root = tempdir().unwrap();
    let legacy = root.path().join("notes.jsonl");
    let valid = json!({"type":"entity","entityType":"note","name":"Legacy","observations":["orchid","orchid"]});
    let invalid = json!({"type":"entity","name":"Invalid","observations":["orchid"]});
    fs::write(&legacy, format!("{valid}\n{valid}\n{invalid}\n")).unwrap();
    let mut client = Client::open(&root.path().join("notes.db"), Some(&legacy));
    client
        .tool(
            "remember",
            json!({"entity":"Native","claim":"orchid","source":"owner","authority":"rule"}),
        )
        .unwrap();
    let hits = client.tool("recall", json!({"query":"orchid"})).unwrap();
    assert_eq!(hits.lines().count(), 2, "{hits}");
    assert!(hits.starts_with("[n1 rule] Native"));
    assert!(hits.ends_with("Legacy | orchid"));
    let id = hits.lines().nth(1).unwrap()[1..].split_once(' ').unwrap().0;
    assert!(
        client
            .tool("expand_memory", json!({"id":id}))
            .unwrap()
            .starts_with("Legacy | orchid")
    );
    fs::File::create(&legacy)
        .unwrap()
        .set_len(32 * 1024 * 1024 + 1)
        .unwrap();
    assert!(
        client
            .tool("recall", json!({"query":"orchid"}))
            .unwrap_err()
            .contains("32 MiB")
    );
}

#[test]
fn two_processes_initialize_and_write_the_same_database() {
    let root = tempdir().unwrap();
    let path = root.path().join("shared.db");
    let start = std::sync::Barrier::new(2);
    let write = |name: &str| {
        start.wait();
        let mut client = Client::open(&path, None);
        for i in 0..10 {
            client
                .tool(
                    "remember",
                    json!({"entity":name,"claim":format!("shared {i}"),"source":"test"}),
                )
                .unwrap();
        }
    };
    std::thread::scope(|s| {
        s.spawn(|| write("North"));
        write("South");
    });
    let mut client = Client::open(&path, None);
    let hits = client
        .tool("recall", json!({"query":"shared","limit":30}))
        .unwrap();
    assert_eq!(hits.lines().count(), 20);
    let db = Connection::open(&path).unwrap();
    assert_eq!(
        db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "wal"
    );
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let mut reader = Client::open(&path, None);
    assert_eq!(
        reader
            .tool("recall", json!({"query":"shared","limit":30}))
            .unwrap(),
        hits
    );
    db.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn ranked_shared_updates_keep_sources_and_verified_originals() {
    let root = tempdir().unwrap();
    let path = root.path().join("a.db");
    let mut a = Client::open(&path, None);
    let mut b = Client::open(&path, None);
    let original = "Important context 🎯\n".repeat(500);
    let mut note = json!({"entity":"Bloody Tools","claim":"Use two workers","source":"decision-1","authority":"rule","slot":"workers","original":original});
    let id = a.tool("remember", note.clone()).unwrap();
    note["claim"] = json!(" use   TWO workers ");
    assert_eq!(b.tool("remember", note.clone()).unwrap(), id);
    let another = json!({"entity":"Build","claim":"Workers are available","source":"log","original":original});
    b.tool("remember", another).unwrap();
    let results = a.tool("recall", json!({"query":"workers"})).unwrap();
    assert!(results.starts_with(&format!("[{id} rule] Bloody Tools | Use two workers\n")));
    assert!(!results.contains("Important context"));
    let db = Connection::open(&path).unwrap();
    let (n, size): (i64, usize) = db
        .query_row(
            "SELECT count(*),length(body) FROM originals WHERE compressed=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(n, 1);
    assert!(size < original.len());
    note["claim"] = json!("Use one worker");
    note["authority"] = json!("observation");
    assert!(b.tool("remember", note.clone()).is_err());
    note["authority"] = json!("rule");
    let new_id = b.tool("remember", note).unwrap();
    assert_ne!(new_id, id);
    assert_eq!(a.tool("recall", json!({"query":"two"})).unwrap(), "");
    let expanded = a.tool("expand_memory", json!({"id":id})).unwrap();
    assert!(expanded.contains(&format!("Source: decision-1\nReplaced by {new_id}")));
    assert!(expanded.ends_with(&original));
    drop(a);
    drop(b);
    let mut other = Client::open(&root.path().join("b.db"), None);
    assert_eq!(other.tool("recall", json!({"query":"worker"})).unwrap(), "");
    drop(other);
    let mut reopened = Client::open(&path, None);
    assert!(
        reopened
            .tool("recall", json!({"query":"one worker"}))
            .unwrap()
            .contains(&new_id)
    );
    db.execute("UPDATE originals SET body=x'001122'", [])
        .unwrap();
    assert!(
        reopened
            .tool("expand_memory", json!({"id":new_id}))
            .is_err()
    );
}

#[test]
fn bounded_text_and_live_legacy_notes() {
    let root = tempdir().unwrap();
    let legacy = root.path().join("notes.jsonl");
    let mut client = Client::open(&root.path().join("project.db"), Some(&legacy));
    let text = "日本語🌲".repeat(50);
    client
        .tool(
            "remember",
            json!({"entity":"Trees","claim":text,"source":"notes"}),
        )
        .unwrap();
    for budget in [1, 12, 20, 31, 42, 4096] {
        let result = client
            .tool("recall", json!({"query":"Trees","budgetBytes":budget}))
            .unwrap();
        assert!(result.len() <= budget);
        if budget >= 31 {
            assert!(result.contains("Trees"))
        }
    }
    for invalid in [
        json!({"query":"Trees","limit":101}),
        json!({"query":"Trees","budgetBytes":0}),
        json!({"query":"\n"}),
    ] {
        assert!(client.tool("recall", invalid).is_err());
    }
    let write = |word: &str| {
        let value =
            json!({"type":"entity","entityType":"note","name":"Tests","observations":[word]});
        fs::write(&legacy, format!("bad line\n{value}\n")).unwrap();
    };
    write("first");
    let initial = client.tool("recall", json!({"query":"first"})).unwrap();
    let id = initial
        .strip_prefix('[')
        .unwrap()
        .split(' ')
        .next()
        .unwrap();
    assert!(
        client
            .tool("expand_memory", json!({"id":id}))
            .unwrap()
            .contains("first")
    );
    let modified = fs::metadata(&legacy).unwrap().modified().unwrap();
    write("later");
    fs::File::options()
        .write(true)
        .open(&legacy)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert!(client.tool("expand_memory", json!({"id":id})).is_err());
    assert!(
        client
            .tool("recall", json!({"query":"later"}))
            .unwrap()
            .contains("Tests | later")
    );
    fs::remove_file(legacy).unwrap();
    assert_eq!(client.tool("recall", json!({"query":"later"})).unwrap(), "");
}
