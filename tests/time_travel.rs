mod support;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, io::Write, path::Path};
use support::Fixture;

fn sha(s: &str) -> String {
    format!("{:x}", Sha256::digest(s.as_bytes()))
}

fn fixture() -> Fixture {
    let f = Fixture::new();
    f.file("work/a", "base\r\n");
    f
}

fn run(f: &Fixture, args: &[&str]) -> Value {
    let mut flags = vec!["--root", "work"];
    flags.extend_from_slice(args);
    let v = f.value(&flags);
    assert_eq!(v["ok"], true, "{args:?} {v}");
    v["data"].clone()
}

fn replay(f: &Fixture, cmd: &str, args: &[&str]) -> Value {
    let mut flags = vec!["--allow-write", "replay", cmd, "store"];
    flags.extend_from_slice(args);
    run(f, &flags)
}

fn rows(f: &Fixture, branch: &str) -> Vec<Value> {
    fs::read_to_string(f.0.path().join(format!("store/branches/{branch}.jsonl")))
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

fn rpc(f: &Fixture, calls: &[Value]) {
    let input = calls
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let out = f.run(
        &[
            "--root",
            "work",
            "--allow-write",
            "--record",
            "store",
            "rpc",
        ],
        input.as_bytes(),
    );
    assert!(out.status.success(), "{out:?}");
    let data = String::from_utf8(out.stdout).unwrap();
    assert_eq!(data.lines().count(), calls.len());
    for row in data.lines() {
        let v: Value = serde_json::from_str(row).unwrap();
        assert_eq!(v["ok"], true, "{v}");
    }
}

fn file(f: &Fixture, name: &str, expected: Option<&str>) {
    let path = f.0.path().join("work").join(name);
    match expected {
        Some(s) => assert_eq!(fs::read(&path).unwrap(), s.as_bytes(), "{name}"),
        None => assert!(!path.exists(), "{name} still exists"),
    }
}

fn assert_blob(f: &Fixture, content: &str) {
    let hash = sha(content);
    let path = format!("store/blobs/{}/{hash}", &hash[..2]);
    assert_eq!(fs::read(f.0.path().join(path)).unwrap(), content.as_bytes());
}

fn record(f: &Fixture) {
    rpc(
        f,
        &[
            json!({"tool":"read","args":{"path":"a"}}),
            json!({"tool":"write","args":{"path":"a","content":"one end\r\n","apply":true,"expect":sha("base\r\n")}}),
            json!({"tool":"edit","args":{"path":"./a","old":"one","new":"two","expect":sha("one end\r\n"),"apply":true}}),
            json!({"tool":"edit","args":{"path":"a","old":"end","new":"done","expect":sha("two end\r\n"),"apply":true}}),
            json!({"tool":"write","args":{"path":"z","content":"shared\n","apply":true}}),
        ],
    );
}

fn record_hand_edit(f: &Fixture) {
    run(
        f,
        &["--record", "store", "write", "a.txt", "one", "--apply"],
    );
    f.file("work/a.txt", "one plus hand edit");
    rpc(
        f,
        &[
            json!({"tool":"edit","args":{"path":"a.txt","old":"one","new":"two","expect":sha("one plus hand edit"),"apply":true}}),
        ],
    );
}

#[test]
fn rewind_and_retry_preserve_hand_edits_even_when_retry_diverges() {
    let f = fixture();
    record_hand_edit(&f);
    replay(&f, "rewind", &["2"]);
    file(&f, "a.txt", Some("one plus hand edit"));
    replay(&f, "checkout", &["main"]);
    file(&f, "a.txt", Some("two plus hand edit"));
    replay(&f, "retry", &["2", "--name", "b1"]);
    file(&f, "a.txt", Some("two plus hand edit"));
    fails(
        &f,
        &[
            "--root",
            "work",
            "--allow-write",
            "replay",
            "retry",
            "store",
            "2",
            "--branch",
            "main",
            "--name",
            "b2",
            "--set",
            "old=missing",
        ],
        "not_found",
        "seq 2",
    );
    assert_eq!(rows(&f, "b2")[0]["file_effects"], json!([]));
    file(&f, "a.txt", Some("one plus hand edit"));
    replay(&f, "gc", &[]);
    assert_blob(&f, "one plus hand edit");
    let diff = replay(&f, "diff", &["main", "b2"]);
    assert_eq!(
        diff["files"][0]["after"]["sha256"],
        sha("one plus hand edit")
    );
    replay(&f, "checkout", &["main"]);
    file(&f, "a.txt", Some("two plus hand edit"));
}

#[test]
fn rewind_restores_hand_deletion_and_retry_recreates_file() {
    let f = fixture();
    run(
        &f,
        &["--record", "store", "write", "a.txt", "one", "--apply"],
    );
    fs::remove_file(f.0.path().join("work/a.txt")).unwrap();
    run(
        &f,
        &["--record", "store", "write", "a.txt", "two", "--apply"],
    );
    replay(&f, "rewind", &["2"]);
    file(&f, "a.txt", None);
    replay(&f, "retry", &["2", "--name", "b1"]);
    file(&f, "a.txt", Some("two"));
    replay(&f, "checkout", &["main"]);
    file(&f, "a.txt", Some("two"));
}

#[test]
fn consecutive_rewinds_resolve_the_next_change_per_path() {
    let f = fixture();
    run(&f, &["--record", "store", "write", "x", "first", "--apply"]);
    record_hand_edit(&f);
    fs::remove_file(f.0.path().join("work/x")).unwrap();
    run(&f, &["--record", "store", "write", "x", "last", "--apply"]);

    replay(&f, "rewind", &["3"]);
    file(&f, "a.txt", Some("one plus hand edit"));
    file(&f, "x", None);
    replay(&f, "rewind", &["2"]);
    file(&f, "a.txt", None);
    file(&f, "x", None);
    replay(&f, "rewind", &["1"]);
    replay(&f, "checkout", &["main"]);
    file(&f, "a.txt", Some("two plus hand edit"));
    file(&f, "x", Some("last"));
}

#[test]
fn read_only_forks_inherit_the_first_later_before_image_per_path() {
    let f = fixture();
    record_hand_edit(&f);
    f.file("work/a.txt", "later");
    rpc(
        &f,
        &[
            json!({"tool":"write","args":{"path":"a.txt","content":"last","apply":true,"expect":sha("later")}}),
        ],
    );
    replay(&f, "rewind", &["2"]);
    run(&f, &["--record", "store", "read", "a.txt"]);
    file(&f, "a.txt", Some("one plus hand edit"));
    replay(&f, "checkout", &["main"]);
    file(&f, "a.txt", Some("last"));
    replay(&f, "retry", &["2", "--branch", "b1", "--name", "b2"]);
    file(&f, "a.txt", Some("one plus hand edit"));
    replay(&f, "checkout", &["main"]);
    file(&f, "a.txt", Some("last"));
}

#[test]
fn rewind_and_retry_before_a_read_only_fork_keep_the_hand_edit() {
    let f = fixture();
    run(&f, &["--record", "store", "write", "p", "one", "--apply"]);
    f.file("work/p", "HAND");
    rpc(
        &f,
        &[
            json!({"tool":"write","args":{"path":"q","content":"q","apply":true}}),
            json!({"tool":"write","args":{"path":"p","content":"two","expect":sha("HAND"),"apply":true}}),
        ],
    );
    replay(&f, "rewind", &["2"]);
    file(&f, "p", Some("HAND"));
    replay(&f, "checkout", &["main"]);
    replay(&f, "rewind", &["3"]);
    run(&f, &["--record", "store", "read", "p"]);

    replay(&f, "rewind", &["2"]);
    file(&f, "p", Some("HAND"));
    file(&f, "q", None);
    replay(&f, "checkout", &["b1"]);
    file(&f, "p", Some("HAND"));
    file(&f, "q", Some("q"));
    replay(&f, "retry", &["2", "--name", "x"]);
    file(&f, "p", Some("HAND"));
    file(&f, "q", Some("q"));
    replay(&f, "rewind", &["2"]);
    file(&f, "p", Some("HAND"));
    file(&f, "q", None);
    for (branch, p) in [("main", "two"), ("b1", "HAND"), ("x", "HAND")] {
        replay(&f, "checkout", &[branch]);
        file(&f, "p", Some(p));
        file(&f, "q", Some("q"));
    }

    // Make the retried write itself verify p before it executes.
    let guarded = json!({"path":"p","content":"checked","expect":sha("HAND"),"apply":true});
    replay(
        &f,
        "retry",
        &["2", "--branch", "b1", "--args", &guarded.to_string()],
    );
    file(&f, "p", Some("checked"));
}

#[test]
fn nested_forks_observe_overrides_in_order_and_only_within_the_shared_history() {
    let f = fixture();
    rpc(
        &f,
        &[
            json!({"tool":"write","args":{"path":"p","content":"one","apply":true}}),
            json!({"tool":"read","args":{"path":"p"}}),
            json!({"tool":"write","args":{"path":"p","content":"two","expect":sha("one"),"apply":true}}),
            json!({"tool":"read","args":{"path":"p"}}),
        ],
    );
    f.file("work/p", "HAND");
    rpc(
        &f,
        &[
            json!({"tool":"write","args":{"path":"p","content":"three","expect":sha("HAND"),"apply":true}}),
        ],
    );
    replay(&f, "rewind", &["5"]);
    run(&f, &["--record", "store", "read", "p"]);
    f.file("work/p", "LATER");
    rpc(
        &f,
        &[
            json!({"tool":"write","args":{"path":"p","content":"four","expect":sha("LATER"),"apply":true}}),
        ],
    );

    // b1's override precedes its own write and the later fork on b2.
    replay(&f, "rewind", &["4"]);
    file(&f, "p", Some("HAND"));
    replay(&f, "rewind", &["6"]);
    run(&f, &["--record", "store", "read", "p"]);
    file(&f, "p", Some("LATER"));
    replay(&f, "rewind", &["4"]);
    file(&f, "p", Some("HAND"));
    replay(&f, "rewind", &["2"]);
    file(&f, "p", Some("one"));

    // b3 forks before b1. Neither b1's override nor its later write belongs to b3.
    replay(&f, "rewind", &["3", "--branch", "b1"]);
    run(&f, &["--record", "store", "read", "p"]);
    replay(&f, "rewind", &["2"]);
    file(&f, "p", Some("one"));
}

#[test]
fn retry_rebinds_unique_edit_and_clips_each_ancestor() {
    let f = fixture();
    record(&f);
    let main = rows(&f, "main");
    assert_eq!(main.len(), 5);
    assert_eq!(main[2]["file_effects"][0]["path"], "a");
    assert_eq!(main[0]["transport"], "rpc");
    replay(&f, "rewind", &["3"]);
    file(&f, "a", Some("one end\r\n"));
    file(&f, "z", None);
    replay(
        &f,
        "retry",
        &[
            "3",
            "--set",
            "new=three",
            "--name",
            "b1",
            "--replay-downstream",
            "--rebind-expect",
        ],
    );
    let b1 = rows(&f, "b1");
    assert_eq!(
        b1[1]["replay_origin"]["original_expect"],
        sha("two end\r\n")
    );
    assert_eq!(
        b1[1]["replay_origin"]["rebound_expect"],
        sha("three end\r\n")
    );
    run(
        &f,
        &["--record", "store", "write", "only", "hello", "--apply"],
    );
    for (branch, expected, only) in [
        ("main", "two done\r\n", None),
        ("b1", "three done\r\n", Some("hello")),
    ] {
        replay(&f, "checkout", &[branch]);
        file(&f, "a", Some(expected));
        file(&f, "z", Some("shared\n"));
        file(&f, "only", only);
    }
    let replacement =
        json!({"path":"a","content":"grandchild","expect":sha("base\r\n"),"apply":true});
    replay(
        &f,
        "retry",
        &["2", "--name", "b2", "--args", &replacement.to_string()],
    );
    let list = run(&f, &["replay", "list", "store"]);
    assert_eq!(list.as_array().unwrap().len(), 2);
    assert_eq!(list[0]["branch"], "main");
    assert_eq!(list[1]["branch"], "b2");
    for (branch, expected, only, z) in [
        ("main", "two done\r\n", None, Some("shared\n")),
        ("b1", "three done\r\n", Some("hello"), Some("shared\n")),
        ("b2", "grandchild", None, None),
    ] {
        replay(&f, "checkout", &[branch]);
        file(&f, "a", Some(expected));
        file(&f, "only", only);
        file(&f, "z", z);
    }
    assert_eq!(rows(&f, "main"), main);
    assert_eq!(
        run(&f, &["replay", "branches", "store"])["branches"]["b2"]["parent"],
        "b1"
    );
}

#[test]
fn retry_persists_the_tip_and_releases_the_lock_before_reporting() {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};

    for (edit, success, tip) in [("new=two", true, 5), ("new=fork", false, 4)] {
        let f = fixture();
        record(&f);
        let mut child = Command::new(support::bin())
            .current_dir(f.0.path())
            .args([
                "--json",
                "--root",
                "work",
                "--allow-write",
                "replay",
                "retry",
                "store",
                "3",
                "--set",
                edit,
                "--replay-downstream",
            ])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let dir = f.0.path().join("store");
        let lock = fs::File::open(dir.join("store.lock")).unwrap();
        lock.try_lock().unwrap();
        let meta: Value =
            serde_json::from_slice(&fs::read(dir.join("store.json")).unwrap()).unwrap();
        let status = child.wait().unwrap();
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(status.success(), success, "{reply}");
        if !success {
            assert_eq!(reply["error"]["code"], "conflict");
        }
        assert_eq!(meta["branches"]["b1"]["tip_seq"], tip);
        assert_eq!(
            meta["materialized"],
            json!({"branch":"b1","applied_through_seq":tip})
        );
    }
}

#[test]
fn forced_rewind_over_budget_preserves_the_existing_head() {
    let f = fixture();
    record(&f);
    replay(&f, "rewind", &["2"]);
    replay(&f, "checkout", &["main"]);
    let dir = f.0.path().join("store");
    let checkpoints = dir.join("checkpoints");
    let head = checkpoints.join("main-head.json");
    let original = fs::read(&head).unwrap();
    // Reuse a recorded blob so only the checkpoint and journal need room.
    let cap = bytes(&dir) + 64;
    replay(&f, "gc", &["--max-bytes", &cap.to_string()]);
    f.file("work/a", "one end\r\n");
    let reply = f.value(&[
        "--root",
        "work",
        "--allow-write",
        "replay",
        "rewind",
        "store",
        "2",
        "--force",
    ]);
    assert_eq!(reply["error"]["code"], "limit", "{reply}");
    assert_eq!(fs::read(head).unwrap(), original);
    assert_eq!(fs::read_dir(checkpoints).unwrap().count(), 1);
    assert!(!dir.join("pending.json").exists());
    file(&f, "a", Some("one end\r\n"));
}

#[test]
fn forced_checkout_at_tip_preserves_the_head_and_local_recovery_bytes() {
    let f = fixture();
    record(&f);
    f.file("work/a", "local");
    replay(&f, "checkout", &["main", "--force"]);
    file(&f, "a", Some("two done\r\n"));
    replay(&f, "rewind", &["2"]);
    file(&f, "a", Some("base\r\n"));
    replay(&f, "gc", &[]);
    assert_blob(&f, "local");
}

#[test]
fn locks_drift_and_corrupt_blobs_leave_both_files_alone() {
    let f = fixture();
    record(&f);
    let second = fs::File::open(f.0.path().join("work/z")).unwrap();
    second.try_lock().unwrap();
    let args = [
        "--root",
        "work",
        "--allow-write",
        "replay",
        "rewind",
        "store",
        "2",
    ];
    assert_eq!(f.value(&args)["error"]["code"], "conflict");
    drop(second);
    file(&f, "a", Some("two done\r\n"));
    file(&f, "z", Some("shared\n"));
    assert!(!f.0.path().join("store/pending.json").exists());
    f.file("work/z", "local");
    assert_eq!(f.value(&args)["error"]["code"], "conflict");
    file(&f, "a", Some("two done\r\n"));
    replay(&f, "rewind", &["2", "--force"]);
    replay(&f, "checkout", &["main"]);
    file(&f, "z", Some("local"));
    let hash = sha("base\r\n");
    f.file(&format!("store/blobs/{}/{hash}", &hash[..2]), "bad");
    assert_eq!(f.value(&args)["error"]["code"], "incomplete_history");
    file(&f, "a", Some("two done\r\n"));
    file(&f, "z", Some("local"));
}

#[cfg(windows)]
#[test]
fn deletion_blocked_after_preflight_rolls_back_first_replacement() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    let f = fixture();
    record(&f);
    // The second file passes the digest, identity and locking checks. Its
    // sharing mode blocks DeleteFileW only after the first file was replaced.
    let held = fs::File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(f.0.path().join("work/z"))
        .unwrap();
    let first = f.0.path().join("work/a");
    let original = same_file::Handle::from_path(&first).unwrap();
    let v = f.value(&[
        "--root",
        "work",
        "--allow-write",
        "replay",
        "rewind",
        "store",
        "2",
    ]);
    assert_eq!(v["error"]["code"], "conflict", "{v}");
    assert_ne!(original, same_file::Handle::from_path(first).unwrap());
    file(&f, "a", Some("two done\r\n"));
    file(&f, "z", Some("shared\n"));
    assert!(!f.0.path().join("store/pending.json").exists());
    drop(held);
    replay(&f, "rewind", &["2"]);
    file(&f, "a", Some("base\r\n"));
    file(&f, "z", None);
}

#[test]
fn interrupted_restore_rolls_back_on_writer_open_and_committed_journal_only_cleans_up() {
    let f = fixture();
    record(&f);
    let main = rows(&f, "main");
    let from = json!({"branch":"main","applied_through_seq":5});
    let to = json!({"branch":"main","applied_through_seq":1});
    let mut pending = json!({"from_materialized":from,"to_materialized":to,"generation":1,
        "changes":[{"path":"a","before":main[3]["file_effects"][0]["after"],"after":main[1]["file_effects"][0]["before"]},
                   {"path":"z","before":main[4]["file_effects"][0]["after"],"after":main[4]["file_effects"][0]["before"]}]});
    f.file("store/pending.json", pending.to_string());
    f.file("work/a", "base\r\n");
    assert_eq!(
        f.value(&["--root", "work", "--record", "store", "read", "a"])["error"]["code"],
        "denied"
    );
    run(&f, &["--allow-write", "--record", "store", "read", "a"]);
    file(&f, "a", Some("two done\r\n"));
    file(&f, "z", Some("shared\n"));
    replay(&f, "rewind", &["2"]);
    pending["from_materialized"]["applied_through_seq"] = 6.into();
    f.file("store/pending.json", pending.to_string());
    run(&f, &["--allow-write", "--record", "store", "read", "a"]);
    file(&f, "a", Some("base\r\n"));
    file(&f, "z", None);
    assert!(!f.0.path().join("store/pending.json").exists());
    assert_eq!(rows(&f, "b1")[0]["seq"], 2);
    assert_eq!(rows(&f, "main").len(), 6);
}

#[test]
fn interrupted_retry_removes_only_the_uncommitted_fork_log() {
    let f = fixture();
    record(&f);
    let main = rows(&f, "main");
    let pending = json!({
        "generation":1, "created_branch":"b1",
        "from_materialized":{"branch":"main","applied_through_seq":5},
        "to_materialized":{"branch":"b1","applied_through_seq":1},
        "changes":[{"path":"a","before":main[3]["file_effects"][0]["after"],"after":main[1]["file_effects"][0]["before"]},
                   {"path":"z","before":main[4]["file_effects"][0]["after"],"after":main[4]["file_effects"][0]["before"]}]
    });
    f.file("store/pending.json", pending.to_string());
    f.file("store/branches/b1.jsonl", "");
    f.file("work/a", "base\r\n");
    replay(&f, "checkout", &["main"]);
    file(&f, "a", Some("two done\r\n"));
    assert!(!f.0.path().join("store/branches/b1.jsonl").exists());
    assert_eq!(replay(&f, "retry", &["2"])["branch"], "b1");
    file(&f, "a", Some("one end\r\n"));
}

#[test]
fn automatic_retry_skips_unlinked_logs() {
    let f = fixture();
    record(&f);
    f.file("store/branches/b1.jsonl", "");
    assert_eq!(replay(&f, "retry", &["2"])["branch"], "b2");
    assert!(f.0.path().join("store/branches/b1.jsonl").exists());
}

#[test]
fn explicit_capability_is_mandatory_and_default_is_off() {
    let f = fixture();
    let out = f.run(&["--root", "work", "read", "a"], b"");
    assert!(out.status.success());
    assert_eq!(out.stdout, b"base\r\n");
    assert_eq!(fs::read_dir(f.0.path()).unwrap().count(), 1);
    assert_eq!(fs::read_dir(f.0.path().join("work")).unwrap().count(), 1);
    for (cmd, target) in [("rewind", "1"), ("retry", "1"), ("checkout", "main")] {
        let out = f.run(
            &["--root", "work", "--json", "replay", cmd, "store", target],
            b"",
        );
        assert_eq!(out.status.code(), Some(4));
        assert!(out.stderr.is_empty());
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["error"]["code"], "denied");
    }
    for cmd in ["switch", "setup", "index", "replay"] {
        assert_eq!(
            f.value(&["--root", "work", "--record", "store", cmd])["error"]["code"],
            "invalid_argument"
        );
    }
    assert_eq!(
        f.value(&["--root", "work", "--record", "work/store", "read", "a"])["error"]["code"],
        "denied"
    );
    assert!(!f.0.path().join("work/store").exists());
    let recorded = f.run(&["--root", "work", "--record", "store", "read", "a"], b"");
    assert_eq!(recorded.stdout, out.stdout);
    let lock = fs::File::open(f.0.path().join("store/store.lock")).unwrap();
    lock.try_lock().unwrap();
    assert_eq!(
        f.value(&["--root", "work", "--record", "store", "read", "a"])["error"]["code"],
        "conflict"
    );
    assert_eq!(
        f.value(&[
            "--root",
            "work",
            "--allow-write",
            "replay",
            "rewind",
            "store",
            "1"
        ])["error"]["code"],
        "conflict"
    );
}

#[test]
fn mcp_lifecycle_is_excluded_and_invalid_calls_are_recorded_once() {
    let f = fixture();
    for full in [false, true] {
        let mut args = vec!["--root", "work", "--record", "store", "mcp"];
        if full {
            args.push("--full");
        }
        let call = if full {
            json!({"name":"bloody_tools_read","arguments":{"path":"a"}})
        } else {
            json!({"name":"bloody_tools_run","arguments":{"tool":"read","args":{"path":"a"}}})
        };
        let input=[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"ping"}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":call}),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"bloody_tools_write","arguments":{"path":"denied","apply":true,"content":"x"}}}),
            json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"bloody_tools_help","arguments":{"query":"read"}}}),
        ].map(|v|v.to_string()).join("\n");
        let out = f.run(&args, input.as_bytes());
        assert!(out.status.success(), "{out:?}");
    }
    let out = f.run(
        &["--root", "work", "--record", "store", "call"],
        br#"{"tool":"read","args":{"bad":true}}"#,
    );
    assert!(!out.status.success());
    let calls = rows(&f, "main");
    assert_eq!(calls.len(), 7);
    for i in [0, 3] {
        assert_eq!(calls[i]["tool"], "read");
        assert_eq!(calls[i]["args_inline"]["path"], "a");
        assert_eq!(calls[i]["ok"], true);
        assert_eq!(calls[i + 1]["error_code"], "denied");
    }
    assert_eq!(calls[2]["ok"], true);
    assert_eq!(calls[6]["transport"], "call");
    assert_eq!(calls[6]["ok"], false);
    file(&f, "denied", None);
}

fn bytes(path: &Path) -> u64 {
    if path.is_file() {
        return path.metadata().unwrap().len();
    }
    fs::read_dir(path)
        .unwrap()
        .map(|p| bytes(&p.unwrap().path()))
        .sum()
}

#[test]
fn downstream_write_and_edit_all_never_rebind_or_continue_on_divergence() {
    for downstream in [
        json!({"tool":"write","args":{"path":"a","content":"overwrite","apply":true,"expect":sha("one one")}}),
        json!({"tool":"edit","args":{"path":"a","old":"one","new":"two","all":true,"apply":true,"expect":sha("one one")}}),
    ] {
        let f = fixture();
        rpc(
            &f,
            &[
                json!({"tool":"write","args":{"path":"a","content":"one one","apply":true,"expect":sha("base\r\n")}}),
                downstream,
                json!({"tool":"write","args":{"path":"later","content":"too late","apply":true}}),
            ],
        );
        let err = f.value(&[
            "--root",
            "work",
            "--allow-write",
            "replay",
            "retry",
            "store",
            "1",
            "--set",
            "content=one changed",
            "--replay-downstream",
            "--rebind-expect",
        ]);
        assert_eq!(err["error"]["code"], "conflict");
        assert!(err["error"]["message"].as_str().unwrap().contains("seq 2"));
        file(&f, "a", Some("one changed"));
        file(&f, "later", None);
        let calls = rows(&f, "b1");
        assert_eq!(calls.len(), 2);
        assert!(calls[1]["replay_origin"]["rebound_expect"].is_null());
        replay(&f, "checkout", &["main"]);
        file(&f, "later", Some("too late"));
    }
}

#[test]
fn uncertain_calls_only_stub_or_skip_and_retry_never_inherits_direct_access() {
    let f = fixture();
    run(&f, &["--record", "store", "health"]);
    assert_eq!(
        f.value(&[
            "--root",
            "work",
            "--allow-write",
            "replay",
            "retry",
            "store",
            "1"
        ])["error"]["code"],
        "denied"
    );
    assert_eq!(
        run(&f, &["replay", "branches", "store"])["materialized"]["branch"],
        "main"
    );
    // Emulate an uncertain response with arguments that would create a file
    // if replay accidentally sent the request through the native dispatcher.
    let mut call = rows(&f, "main").remove(0);
    call["tool"] = "write".into();
    call["args_inline"] = json!({"path":"never","apply":true,"content":"side effect"});
    call["ok"] = false.into();
    call["outcome_unknown"] = true.into();
    call["result_inline"] = json!({"ok":false,"error":{"code":"io","outcome_unknown":true}});
    f.file("store/branches/main.jsonl", format!("{call}\n"));
    let err = f.value(&[
        "--root",
        "work",
        "--allow-write",
        "replay",
        "retry",
        "store",
        "1",
    ]);
    assert_eq!(err["error"]["code"], "conflict");
    let stub = rows(&f, "b1").remove(0);
    assert_eq!(stub["replay_origin"]["mode"], "stubbed");
    assert_eq!(stub["outcome_unknown"], true);
    assert_eq!(stub["result_inline"], call["result_inline"]);
    replay(
        &f,
        "retry",
        &["1", "--branch", "main", "--externals", "skip"],
    );
    assert_eq!(rows(&f, "b2")[0]["replay_origin"]["mode"], "skipped");
    file(&f, "never", None);
}

#[test]
fn bad_branch_root_and_traversal_are_rejected_before_changes() {
    let f = fixture();
    record(&f);
    f.file("other/a", "other");
    for branch in ["..", "../out", "_unsafe", "x.y", ""] {
        let v = f.value(&[
            "--root",
            "work",
            "--allow-write",
            "replay",
            "retry",
            "store",
            "2",
            "--name",
            branch,
        ]);
        assert_eq!(v["error"]["code"], "invalid_argument");
    }
    let v = f.value(&[
        "--root",
        "other",
        "--allow-write",
        "replay",
        "rewind",
        "store",
        "2",
        "--force",
    ]);
    assert_eq!(v["error"]["code"], "denied");
    assert_eq!(fs::read(f.0.path().join("other/a")).unwrap(), b"other");
    file(&f, "a", Some("two done\r\n"));
    file(&f, "z", Some("shared\n"));
}

#[test]
fn spills_large_payloads_trims_torn_tail_and_honors_store_cap() {
    let f = fixture();
    let text = "abc".repeat(5000);
    rpc(
        &f,
        &[json!({"tool":"write","args":{"path":"big","content":text,"apply":true}})],
    );
    let mut log = fs::OpenOptions::new()
        .append(true)
        .open(f.0.path().join("store/branches/main.jsonl"))
        .unwrap();
    log.write_all(br#"{"seq":2,"tool":"edit""#).unwrap();
    drop(log);
    run(&f, &["--record", "store", "read", "big"]);
    let calls = rows(&f, "main");
    assert!(calls[0]["args_blob"].is_string());
    assert!(calls[1]["result_blob"].is_string());
    assert_eq!(
        run(&f, &["replay", "show", "store", "1"])["args"]["content"],
        text
    );
    assert_eq!(
        run(&f, &["replay", "show", "store", "2"])["result"]["data"]["text"],
        text
    );
    let output = f.run(
        &[
            "--json",
            "--root",
            "work",
            "--record",
            "capped",
            "--record-max-bytes",
            "2048",
            "write",
            "extra",
            "--stdin",
            "--apply",
        ],
        text.as_bytes(),
    );
    let again = f.run(
        &[
            "--json", "--root", "work", "--record", "capped", "read", "a",
        ],
        &[],
    );
    for (out, warning) in [(output, "recording gap"), (again, "existing recording gap")] {
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout).unwrap()["ok"],
            true
        );
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.contains(warning) && stderr.contains("main") && stderr.contains("paused"),
            "{stderr}"
        );
    }
    file(&f, "extra", Some(&text));
    assert!(bytes(&f.0.path().join("capped")) <= 2048);
    assert_eq!(
        run(&f, &["replay", "branches", "capped"])["branches"]["main"]["has_gap"],
        true
    );
    assert_eq!(
        f.value(&[
            "--allow-write",
            "--root",
            "work",
            "replay",
            "rewind",
            "capped",
            "1"
        ])["error"]["code"],
        "incomplete_history"
    );
}

#[test]
fn closed_stderr_preserves_the_gap_and_both_tool_results() {
    let f = fixture();
    let large = "a".repeat(8192);
    f.file("work/large", &large);
    for (path, expected) in [("large", large.as_str()), ("a", "base\r\n")] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = std::process::Command::new(support::bin())
            .current_dir(f.0.path())
            .args([
                "--json",
                "--root",
                "work",
                "--record",
                "store",
                "--record-max-bytes",
                "2048",
                "read",
                path,
            ])
            .stderr(writer)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{path}");
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["ok"], true);
        assert_eq!(result["data"]["text"], expected);
        let bytes = fs::read(f.0.path().join("store/store.json")).unwrap();
        let meta: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(meta["branches"]["main"]["has_gap"], true);
        assert_eq!(rows(&f, "main")[0]["recording_gap"], true);
    }
}

#[test]
fn diff_aligns_by_sequence_and_compares_branch_tips() {
    let f = fixture();
    record(&f);
    replay(&f, "retry", &["3", "--set", "new=fork"]);
    run(
        &f,
        &["--record", "store", "write", "only", "added\n", "--apply"],
    );
    let diff = run(&f, &["replay", "diff", "store", "main", "b1"]);
    assert_eq!(diff["shared_prefix"], 2);
    assert_eq!(diff["first_divergence_seq"], 3);
    let calls = diff["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 5);
    assert_eq!(calls[0]["args_changed"], false);
    assert_eq!(calls[0]["result_changed"], false);
    assert_eq!(calls[2]["seq"], 3);
    assert_eq!(calls[2]["args_changed"], true);
    assert_eq!(calls[2]["result_changed"], true);
    assert_eq!(calls[2]["a"]["tool"], "edit");
    assert_eq!(calls[2]["b"]["ok"], true);
    assert_eq!(calls[2]["b"]["effect"], "workspace_write");
    assert_eq!(calls[4]["b"], Value::Null);
    let files = diff["files"].as_array().unwrap();
    assert_eq!(files.len(), 3);
    for (file, path, lines) in [
        (&files[0], "a", ["-two done", "+fork end"]),
        (&files[1], "only", ["--- /dev/null", "+added"]),
        (&files[2], "z", ["+++ /dev/null", "-shared"]),
    ] {
        assert_eq!(file["path"], path);
        for line in lines {
            assert!(file["diff"].as_str().unwrap().contains(line), "{file}");
        }
    }
    file(&f, "z", None);
    file(&f, "only", Some("added\n"));
    let same = run(&f, &["replay", "diff", "store", "main", "main"]);
    assert_eq!(same["shared_prefix"], 5);
    assert_eq!(same["first_divergence_seq"], Value::Null);
    assert_eq!(same["files"], json!([]));
    for (a, b) in [("missing", "main"), ("b1", "missing")] {
        assert_eq!(
            f.value(&["--root", "work", "replay", "diff", "store", a, b])["error"]["code"],
            "invalid_argument"
        );
    }
}

#[test]
fn gc_refuses_shortened_history_without_removing_blobs() {
    let f = fixture();
    record(&f);
    let log = f.0.path().join("store/branches/main.jsonl");
    let data = fs::read_to_string(&log).unwrap();
    let end = data.strip_suffix('\n').unwrap().rfind('\n').unwrap() + 1;
    fs::write(log, &data[..end]).unwrap();
    let gc = f.value(&["--root", "work", "replay", "gc", "store"]);
    assert_eq!(gc["error"]["code"], "incomplete_history", "{gc}");
    assert!(
        gc["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Truncated log on branch main")
    );
    for content in [
        "base\r\n",
        "one end\r\n",
        "two end\r\n",
        "two done\r\n",
        "shared\n",
    ] {
        assert_blob(&f, content);
    }
}

#[test]
fn gc_checks_lock_and_budget_then_keeps_logs_and_checkpoint_only_bytes() {
    let f = fixture();
    record(&f);
    f.file("work/z", "unrecorded");
    replay(&f, "retry", &["3", "--set", "new=fork", "--force"]);
    let large = "é".repeat(5000);
    rpc(
        &f,
        &[
            json!({"tool":"write","args":{"path":"big","content":large,"apply":true}}),
            json!({"tool":"read","args":{"path":"big"}}),
        ],
    );
    let dir = f.0.path().join("store");
    let before = bytes(&dir);
    let orphan = format!("blobs/ff/{}", "f".repeat(64));
    f.file(&format!("store/{orphan}"), "orphan");
    let gc = ["--root", "work", "replay", "gc", "store"];
    let lock = fs::File::open(dir.join("store.lock")).unwrap();
    lock.try_lock().unwrap();
    assert_eq!(f.value(&gc)["error"]["code"], "conflict");
    drop(lock);
    for cap in ["511", "512"] {
        let mut args = gc.to_vec();
        args.extend(["--max-bytes", cap]);
        assert_eq!(f.value(&args)["error"]["code"], "invalid_argument");
        assert_eq!(bytes(&dir), before + 6);
    }
    let v = run(&f, &["replay", "gc", "store", "--max-bytes", "20000000"]);
    assert_eq!(
        v,
        json!({"max_store_bytes":20000000,"remaining_bytes":before,"removed_blobs":1,"reclaimed_bytes":6})
    );
    assert_eq!(bytes(&dir), before);
    assert!(!dir.join(orphan).exists());
    assert!(!dir.join("blobs/ff").exists());
    assert_eq!(
        run(&f, &["replay", "gc", "store"])["max_store_bytes"],
        20000000
    );
    assert_eq!(
        run(&f, &["replay", "show", "store", "4"])["args"]["content"],
        large
    );
    assert_eq!(
        run(&f, &["replay", "show", "store", "5"])["result"]["data"]["text"],
        large
    );
    replay(&f, "checkout", &["main"]);
    file(&f, "a", Some("two done\r\n"));
    file(&f, "z", Some("unrecorded"));
    file(&f, "big", None);
    replay(&f, "checkout", &["b1"]);
    file(&f, "a", Some("fork end\r\n"));
    file(&f, "z", None);
    file(&f, "big", Some(&large));
}

#[test]
fn offline_timeline_escapes_script_data_and_refuses_workspace_or_store_internals() {
    let f = fixture();
    let attack = "</script><img src=x onerror=alert(1)>&\u{2028}\u{2029}";
    rpc(
        &f,
        &[json!({"tool":"write","args":{"path":"html","content":attack,"apply":true}})],
    );
    replay(&f, "retry", &["1", "--set", "content=changed"]);
    rpc(
        &f,
        &[json!({"tool":"write","args":{"path":"long","content":"😺".repeat(5000),"apply":true}})],
    );
    for (path, args) in [
        ("store/timeline.html", vec!["replay", "ui", "store"]),
        (
            "custom.html",
            vec!["replay", "ui", "store", "--out", "custom.html"],
        ),
    ] {
        let result = run(&f, &args);
        let html = fs::read_to_string(f.0.path().join(path)).unwrap();
        assert_eq!(result["bytes"], html.len());
        assert!(html.starts_with("<!doctype html>"));
        assert_eq!(html.matches("</script>").count(), 2);
        for raw in [
            "http://",
            "https://",
            "<link",
            "<script src",
            "<img",
            "innerHTML",
            attack,
        ] {
            assert!(!html.contains(raw), "{raw}");
        }
        let body = html
            .split_once(r#"<script id="tt-data" type="application/json">"#)
            .unwrap()
            .1
            .split_once("</script>")
            .unwrap()
            .0;
        assert!(!body.contains(['<', '>', '&', '\u{2028}', '\u{2029}']));
        let data: Value = serde_json::from_str(body).unwrap();
        assert_eq!(data["calls"]["main"][0]["args"]["content"], attack);
        assert_eq!(data["materialized"]["branch"], "b1");
        assert_eq!(data["diffs"]["b1"]["files"][0]["path"], "html");
        assert_eq!(data["calls"]["b1"][1]["args_truncated"], true);
        assert!(data["calls"]["b1"][1]["args"].as_str().unwrap().len() < 16500);
        assert!(
            data["calls"]["main"][0]["file_effects"][0]["diff"]
                .as_str()
                .unwrap()
                .contains(attack)
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(f.0.path().join(path))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
        }
    }
    for out in [
        "work/a",
        "work/out.html",
        "store/store.lock",
        "store/store.json",
        "store/branches/test.html",
    ] {
        let v = f.value(&["--root", "work", "replay", "ui", "store", "--out", out]);
        assert_eq!(v["error"]["code"], "denied", "{v}");
    }
    file(&f, "a", Some("base\r\n"));
    file(&f, "out.html", None);
}

#[test]
fn preview_and_unchanged_calls_do_not_store_file_blobs() {
    let f = fixture();
    rpc(
        &f,
        &[
            json!({"tool":"write","args":{"path":"a","content":"next","apply":false}}),
            json!({"tool":"edit","args":{"path":"a","old":"base","new":"next","apply":false}}),
            json!({"tool":"write","args":{"path":"a","content":"base\r\n","apply":true,"expect":sha("base\r\n")}}),
        ],
    );
    for row in rows(&f, "main") {
        assert_eq!(row["file_effects"], json!([]));
        assert_eq!(row["result_inline"]["data"]["applied"], false);
    }
    assert_eq!(bytes(&f.0.path().join("store/blobs")), 0);
    file(&f, "a", Some("base\r\n"));
}

#[cfg(any(windows, target_os = "macos"))]
#[test]
fn case_aliases_share_one_canonical_baseline() {
    let f = fixture();
    #[cfg(target_os = "macos")]
    if !f.0.path().join("work/A").exists() {
        return;
    }
    rpc(
        &f,
        &[
            json!({"tool":"edit","args":{"path":"./A","old":"base","new":"one","apply":true,"expect":sha("base\r\n")}}),
            json!({"tool":"edit","args":{"path":"a","old":"one","new":"two","apply":true,"expect":sha("one\r\n")}}),
        ],
    );
    for row in rows(&f, "main") {
        assert_eq!(row["file_effects"][0]["path"], "a");
    }
    replay(&f, "rewind", &["1"]);
    file(&f, "a", Some("base\r\n"));
}

#[test]
fn retry_requires_system_access_with_closed_stdin() {
    let f = fixture();
    run(&f, &["--record", "store", "health"]);
    let args = [
        "--json",
        "--root",
        "work",
        "--allow-write",
        "replay",
        "retry",
        "store",
        "1",
    ];
    let out = f.run(&args, b"");
    assert_eq!(out.status.code(), Some(4));
    assert!(out.stderr.is_empty());
    let denied: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(denied["error"]["code"], "denied");
    assert!(
        denied["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--allow-system")
    );
    let mut allowed = args.to_vec();
    allowed.push("--allow-system");
    let out = f.run(&allowed, b"");
    assert!(out.status.success(), "{out:?}");
    assert_eq!(rows(&f, "b1")[0]["ok"], true);
}

#[test]
fn replay_help_and_text_commands_are_readable() {
    let f = fixture();
    for args in [["help", "replay"], ["replay", "--help"], ["replay", "help"]] {
        let output = f.run(&args, b"");
        assert!(output.status.success());
        assert!(
            String::from_utf8(output.stdout)
                .unwrap()
                .contains("--replay-downstream")
        );
        assert_eq!(f.value(&args)["data"]["name"], "replay");
    }
    record(&f);
    for (args, expected) in [
        (vec!["list", "store"], "#1  main  read"),
        (vec!["branches", "store"], "main  tip #5"),
        (vec!["branches", "store"], "Store: "),
        (vec!["show", "store", "2"], "+one end"),
        (vec!["rewind", "store", "2"], "Workspace at main #1"),
        (vec!["retry", "store", "2"], "on b1"),
        (vec!["checkout", "store", "main"], "Workspace at main #5"),
        (
            vec!["diff", "store", "main", "b1"],
            "First divergence at #2",
        ),
        (vec!["ui", "store"], "timeline.html"),
        (vec!["gc", "store"], "reclaimed 0 bytes"),
        (vec!["delete", "store", "b1"], "Deleted b1"),
    ] {
        let mut cmd = vec!["--allow-write", "--root", "work", "replay"];
        cmd.extend(args);
        let out = f.run(&cmd, b"");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            out.status.success() && text.contains(expected),
            "{cmd:?}: {text}"
        );
    }
}

#[test]
fn live_backend_calls_are_recorded_once_and_never_redispatched() {
    let f = fixture();
    let expected = json!({"content":[{"type":"text","text":"fixture response"}],"isError":false});
    // Each fresh process handles initialize, initialized, tools/list, then at most one call.
    let responses = [
        json!({"protocolVersion":"2025-11-25","serverInfo":{"name":"counter","version":"1"},"capabilities":{"tools":{}}}),
        json!({"tools":[{"name":"count","inputSchema":{"type":"object"}}]}),
        expected.clone(),
    ];
    for (i, result) in responses.iter().enumerate() {
        f.file(
            &format!("peer/{}", i + 1),
            json!({"jsonrpc":"2.0","id":i+1,"result":result}).to_string(),
        );
    }
    #[cfg(windows)]
    let (command, args) = (
        std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe"),
        vec![
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"[IO.File]::AppendAllText('starts','x');foreach($n in 1,0,2,3){if($null -eq [Console]::ReadLine()){break};if($n){[Console]::WriteLine([IO.File]::ReadAllText([string]$n))}}"#,
        ],
    );
    #[cfg(unix)]
    let (command, args) = (
        "/bin/sh",
        vec![
            "-c",
            r#"printf x >> starts; for n in 1 0 2 3; do read -r msg || break; if [ "$n" != 0 ]; then read -r frame < "$n" || :; printf '%s\n' "$frame"; fi; done"#,
        ],
    );
    let manifest = json!({"version":1,"servers":{"fixture":{
        "server_name":"counter","command":command,"args":args,
        "cwd":f.0.path().join("peer"),"allow":["count"]
    }}});
    f.file("servers.json", manifest.to_string());
    let index = f.run(&["index", "servers.json", "catalog.json"], b"");
    assert!(index.status.success(), "{index:?}");
    let starts = || fs::read_to_string(f.0.path().join("peer/starts")).unwrap();
    assert_eq!(starts(), "x");
    run(&f, &["--record", "store", "read", "a"]);
    let command = [
        "--root",
        "work",
        "--catalog",
        "catalog.json",
        "--record",
        "store",
    ];
    let mut mcp = command.to_vec();
    mcp.push("mcp");
    let input = br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"fixture__count","arguments":{}}}
"#;
    let output = f.run(&mcp, input);
    assert!(output.status.success(), "{output:?}");
    let reply: Value = serde_json::from_str(
        std::str::from_utf8(&output.stdout)
            .unwrap()
            .lines()
            .nth(1)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(reply["result"], expected, "{reply}");
    let mut cli = command.to_vec();
    cli.push("fixture__count");
    assert_eq!(f.value(&cli)["data"], expected);
    assert_eq!(starts(), "xxx");
    let calls = rows(&f, "main");
    assert_eq!(calls.len(), 3);
    for (c, transport) in calls[1..].iter().zip(["mcp", "cli"]) {
        assert_eq!(c["transport"], transport);
        assert_eq!(c["effect"], "external_effect");
        assert_eq!(c["result_inline"], expected);
    }
    for (name, mode) in [("stubbed", "stub"), ("skipped", "skip")] {
        run(
            &f,
            &[
                "--catalog",
                "catalog.json",
                "--allow-write",
                "replay",
                "retry",
                "store",
                "1",
                "--branch",
                "main",
                "--name",
                name,
                "--replay-downstream",
                "--externals",
                mode,
            ],
        );
        let calls = rows(&f, name);
        assert_eq!(calls.len(), 3);
        for row in &calls[1..] {
            assert_eq!(row["replay_origin"]["mode"], name);
            if mode == "stub" {
                assert_eq!(row["result_inline"], expected);
            } else {
                assert_eq!(row["result_inline"]["skipped"], true);
            }
        }
        assert_eq!(starts(), "xxx");
    }
}

#[test]
fn gc_reclaims_only_aborted_checkpoint_temps_after_validating_history() {
    let f = fixture();
    record(&f);
    let temp = "store/checkpoints/.bloody-tools-tt-aborted";
    f.file(temp, "partial");
    let gc = replay(&f, "gc", &[]);
    assert_eq!(gc["removed_blobs"], 0);
    assert_eq!(gc["reclaimed_bytes"], 7);
    assert!(!f.0.path().join(temp).exists());
    f.file(temp, "partial");
    f.file("store/checkpoints/orphaned.json", "{");
    fails(
        &f,
        &["replay", "gc", "store"],
        "incomplete_history",
        "orphaned.json",
    );
    assert!(f.0.path().join(temp).exists());
}

#[test]
fn store_maintenance_never_recovers_workspace_or_prunes_on_incomplete_evidence() {
    let f = fixture();
    record(&f);
    let orphan = format!("store/blobs/00/{}", "0".repeat(64));
    f.file(&orphan, "keep");
    f.file("store/checkpoints/orphaned.json", "{");
    let gc = ["--root", "work", "--allow-write", "replay", "gc", "store"];
    assert_eq!(f.value(&gc)["error"]["code"], "incomplete_history");
    let before = rows(&f, "main")[1]["file_effects"][0]["before"].clone();
    let after = rows(&f, "main")[3]["file_effects"][0]["after"].clone();
    let pending = json!({
        "generation":1,"from_materialized":{"branch":"main","applied_through_seq":5},
        "to_materialized":{"branch":"main","applied_through_seq":0},
        "changes":[{"path":"a","before":after,"after":before}]
    });
    f.file("work/a", "base\r\n");
    f.file("store/pending.json", pending.to_string());
    assert_eq!(f.value(&gc)["error"]["code"], "conflict");
    assert!(f.0.path().join("store/pending.json").exists());
    assert_eq!(fs::read(f.0.path().join(orphan)).unwrap(), b"keep");
    file(&f, "a", Some("base\r\n"));
}

fn fails(f: &Fixture, args: &[&str], code: &str, detail: &str) {
    let result = f.value(args);
    assert_eq!(result["error"]["code"], code, "{args:?}: {result}");
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains(detail),
        "{args:?}: {result}"
    );
}

#[test]
fn external_edits_are_rejected_before_rewind_even_when_skipping() {
    let f = fixture();
    record(&f);
    let mut calls = rows(&f, "main");
    for uncertain in [false, true] {
        calls[0]["outcome_unknown"] = uncertain.into();
        calls[0]["effect"] = if uncertain {
            "pure_read"
        } else {
            "external_effect"
        }
        .into();
        let log = calls.iter().map(|c| format!("{c}\n")).collect::<String>();
        f.file("store/branches/main.jsonl", log);
        for edits in [
            vec!["--args", "{}"],
            vec!["--set=path=z"],
            vec!["--set-json", "start=2"],
            vec!["--unset=path", "--externals=skip"],
        ] {
            let mut args = vec![
                "--root",
                "work",
                "--allow-write",
                "replay",
                "retry",
                "store",
                "1",
            ];
            args.extend(edits);
            fails(&f, &args, "denied", "never re-dispatches");
            file(&f, "a", Some("two done\r\n"));
            file(&f, "z", Some("shared\n"));
            assert_eq!(
                run(&f, &["replay", "branches", "store"])["materialized"],
                json!({"branch":"main","applied_through_seq":5})
            );
            assert!(!f.0.path().join("store/checkpoints/main-head.json").exists());
        }
    }
    for (mode, expected) in [("stub", "stubbed"), ("skip", "skipped")] {
        let result = replay(
            &f,
            "retry",
            &["1", "--branch=main", &format!("--externals={mode}")],
        );
        assert_eq!(
            rows(&f, result["branch"].as_str().unwrap())[0]["replay_origin"]["mode"],
            expected
        );
    }
}

#[test]
fn inline_options_preserve_values_and_reject_empty_keys_or_duplicate_policy() {
    let f = fixture();
    record(&f);
    for edits in [
        vec!["--set", "=v"],
        vec!["--set-json==1"],
        vec!["--unset", ""],
        vec!["--externals=stub", "--externals", "skip"],
    ] {
        let mut args = vec![
            "--root",
            "work",
            "--allow-write",
            "replay",
            "retry",
            "store",
            "3",
        ];
        args.extend(edits);
        fails(&f, &args, "invalid_argument", "--");
    }
    replay(
        &f,
        "retry",
        &[
            "3",
            "--branch=main",
            "--name=b1",
            "--set=new=x",
            "--set-json=apply=true",
            "--unset=all",
        ],
    );
    file(&f, "a", Some("x end\r\n"));
    assert_eq!(
        replay(&f, "show", &["3", "--branch=b1"])["args"]["new"],
        "x"
    );
    replay(
        &f,
        "retry",
        &["1", "--branch=main", r#"--args={"path":"a"}"#],
    );
    assert_eq!(
        replay(&f, "list", &["--branch=main"])
            .as_array()
            .unwrap()
            .len(),
        5
    );
    assert_eq!(
        replay(&f, "gc", &["--max-bytes=20000000"])["max_store_bytes"],
        20000000
    );
}

#[test]
fn initial_cap_is_checked_before_creating_any_store_paths() {
    let f = fixture();
    fails(
        &f,
        &[
            "--root",
            "work",
            "--record",
            "small/store",
            "--record-max-bytes=511",
            "read",
            "a",
        ],
        "invalid_argument",
        "512",
    );
    let deep = format!("work/{}/{}", "a".repeat(125), "b".repeat(125));
    f.file(&format!("{deep}/a"), "a");
    fails(
        &f,
        &[
            "--root",
            &deep,
            "--record",
            "small/store",
            "--record-max-bytes",
            "512",
            "read",
            "a",
        ],
        "limit",
        "store.json",
    );
    assert!(!f.0.path().join("small").exists());
}

#[test]
fn deleting_an_inactive_leaf_releases_only_its_unshared_blobs_after_gc() {
    let f = fixture();
    record(&f);
    replay(&f, "retry", &["3", "--name=leaf", "--set=new=unique"]);
    replay(&f, "checkout", &["main"]);
    let store = f.0.path().join("store");
    let head = store.join("checkpoints/leaf-head.json");
    assert!(head.is_file());
    let before = bytes(&store);
    let stats = f.value(&["replay", "branches", "store"]);
    assert_eq!(stats["data"]["store_bytes"], before);
    let cap = stats["data"]["max_store_bytes"].as_u64().unwrap();
    let out = f.run(&["--json", "replay", "delete", "store", "leaf"], b"");
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
    let reply: Value = serde_json::from_slice(&out.stdout).unwrap();
    let after = bytes(&store);
    assert!(after < before);
    assert_eq!(
        reply["data"],
        json!({"deleted_branch":"leaf","removed_bytes":before-after,"remaining_bytes":after,"max_store_bytes":cap})
    );
    assert!(!head.exists() && !store.join("branches/leaf.jsonl").exists());
    assert_blob(&f, "unique end\r\n");
    let gc = f.value(&["replay", "gc", "store"]);
    assert_eq!(gc["data"]["removed_blobs"], 1, "{gc}");
    let hash = sha("unique end\r\n");
    assert!(!store.join(format!("blobs/{}/{hash}", &hash[..2])).exists());
    assert_blob(&f, "one end\r\n");
    fails(
        &f,
        &["replay", "list", "store", "--branch=leaf"],
        "invalid_argument",
        "leaf",
    );
    file(&f, "a", Some("two done\r\n"));
}

#[test]
fn delete_protects_main_current_ancestors_and_pending_recovery() {
    let f = fixture();
    record(&f);
    replay(&f, "retry", &["3", "--name=parent"]);
    replay(&f, "retry", &["3", "--name=child"]);
    for (name, code, detail) in [
        ("main", "denied", "main"),
        ("child", "conflict", "Check out"),
        ("parent", "conflict", "depends on"),
        ("../child", "invalid_argument", "branch name"),
        ("absent", "invalid_argument", "absent"),
    ] {
        fails(&f, &["replay", "delete", "store", name], code, detail);
    }
    replay(&f, "checkout", &["main"]);
    f.file("store/pending.json", "{}");
    fails(
        &f,
        &["replay", "delete", "store", "child"],
        "conflict",
        "pending",
    );
    assert!(f.0.path().join("store/branches/child.jsonl").exists());
    assert!(f.0.path().join("store/pending.json").exists());
}

#[test]
fn removing_a_leaf_with_a_recording_gap_unblocks_gc() {
    let f = fixture();
    record(&f);
    replay(&f, "retry", &["3", "--name=broken", "--set=new=other"]);
    replay(&f, "checkout", &["main"]);
    let mut log = fs::OpenOptions::new()
        .append(true)
        .open(f.0.path().join("store/branches/broken.jsonl"))
        .unwrap();
    writeln!(
        log,
        "{}",
        json!({"branch":"broken","seq":4,"recording_gap":true})
    )
    .unwrap();
    drop(log);
    fails(
        &f,
        &["replay", "gc", "store"],
        "incomplete_history",
        "Recording gap on branch broken",
    );
    assert_eq!(
        f.value(&["replay", "delete", "store", "broken"])["ok"],
        true
    );
    assert_eq!(
        f.value(&["replay", "gc", "store"])["data"]["removed_blobs"],
        1
    );
}

#[test]
fn maintenance_validates_the_store_before_creating_a_missing_lock() {
    let f = fixture();
    fails(
        &f,
        &["replay", "gc", "missing"],
        "not_found",
        "directory does not exist",
    );
    fails(&f, &["replay", "gc", "work/a"], "denied", "store directory");
    for command in ["branches", "gc", "ui"] {
        fails(&f, &["replay", command, "work"], "not_found", "store.json");
        assert!(!f.0.path().join("work/store.lock").exists());
    }
    record(&f);
    let lock = f.0.path().join("store/store.lock");
    fs::remove_file(&lock).unwrap();
    assert_eq!(f.value(&["replay", "branches", "store"])["ok"], true);
    assert!(!lock.exists());
    assert_eq!(f.value(&["replay", "gc", "store"])["ok"], true);
    assert!(lock.is_file());
    f.file(
        "work/copied/store.json",
        fs::read(f.0.path().join("store/store.json")).unwrap(),
    );
    fails(
        &f,
        &["replay", "gc", "work/copied"],
        "denied",
        "recorded workspace",
    );
    assert!(!f.0.path().join("work/copied/store.lock").exists());
}

#[test]
fn timeline_from_store_parent_accepts_only_top_level_store_html() {
    let f = fixture();
    f.file("other/a", "untouched");
    run(&f, &["--record", "store", "health"]);
    let export = |out| f.value(&["replay", "ui", "store", "--out", out]);
    let reply = export("store/custom.html");
    assert_eq!(reply["ok"], true, "{reply}");
    assert!(f.0.path().join("store/custom.html").is_file());
    for out in [
        "work/report.html",
        "other/report.html",
        "store/branches/bad.html",
    ] {
        assert_eq!(export(out)["error"]["code"], "denied", "{out}");
        assert!(!f.0.path().join(out).exists());
    }
}

#[test]
fn timeline_checks_both_roots_and_reports_output_and_budget_errors() {
    let f = fixture();
    f.file("other/a", "untouched");
    run(&f, &["--record", "store", "health"]);
    for out in ["work/report.html", "other/report.html"] {
        fails(
            &f,
            &["--root", "other", "replay", "ui", "store", "--out", out],
            "denied",
            "outside the workspace",
        );
        assert!(!f.0.path().join(out).exists());
    }
    fails(
        &f,
        &[
            "--root",
            "work",
            "replay",
            "ui",
            "store",
            "--out=missing/out.html",
        ],
        "not_found",
        "parent directory",
    );
    assert_eq!(f.value(&["replay", "ui", "store"])["ok"], true);
    let page = fs::read_to_string(f.0.path().join("store/timeline.html")).unwrap();
    let payload = page
        .split_once(r#"<script id="tt-data" type="application/json">"#)
        .unwrap()
        .1
        .split_once("</script>")
        .unwrap()
        .0;
    let data: Value = serde_json::from_str(payload).unwrap();
    assert_eq!(data["calls"]["main"][0]["tool"], "health");
    assert!(page.contains("--allow-system") && page.contains("--allow-git"));
    let command = data["retry"].as_str().unwrap();
    assert!(command.contains("--allow-write replay retry '"));
    #[cfg(windows)]
    assert!(!command.contains(r"\\?\"), "{command}");
    run(
        &f,
        &["--record", "small", "--record-max-bytes=4096", "read", "a"],
    );
    for detail in ["--out FILE", "replay gc"] {
        fails(
            &f,
            &["--root", "work", "replay", "ui", "small"],
            "limit",
            detail,
        );
    }
    run(&f, &["replay", "ui", "small", "--out=out.html"]);
    assert!(f.0.path().join("out.html").is_file());
    assert!(!f.0.path().join("small/timeline.html").exists());
}

#[test]
fn diagnostics_identify_the_branch_sequence_and_damaged_payload() {
    let f = fixture();
    record(&f);
    fails(
        &f,
        &["replay", "show", "store", "6"],
        "invalid_argument",
        "1..=5",
    );
    fails(
        &f,
        &["replay", "gc", "store", "--max-bytes=512"],
        "invalid_argument",
        "Increase --max-bytes",
    );
    let hash = sha("base\r\n");
    f.file(&format!("store/blobs/{}/{hash}", &hash[..2]), "bad");
    fails(
        &f,
        &["replay", "show", "store", "2"],
        "incomplete_history",
        &format!("Corrupt or missing blob {hash}"),
    );
    f.file("store/branches/main.jsonl", "{}\n");
    fails(
        &f,
        &["replay", "list", "store"],
        "incomplete_history",
        "Invalid JSONL entry in branch main",
    );
}

#[test]
fn logs_and_lock_have_private_file_permissions() {
    let f = fixture();
    record(&f);
    replay(&f, "retry", &["3"]);
    #[cfg(windows)]
    let descriptor = |path: &Path| {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Security::{
            DACL_SECURITY_INFORMATION, GetFileSecurityW, SE_DACL_PROTECTED,
        };
        let wide = path
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>();
        let mut buf = vec![0u32; 16384];
        let mut size = 0;
        // The wide path is NUL-terminated and the aligned buffer holds the requested byte count.
        let ok = unsafe {
            GetFileSecurityW(
                wide.as_ptr(),
                DACL_SECURITY_INFORMATION,
                buf.as_mut_ptr().cast(),
                (buf.len() * 4) as u32,
                &mut size,
            )
        };
        assert_ne!(ok, 0);
        buf.truncate((size as usize).div_ceil(4));
        assert_ne!(buf[0] & (u32::from(SE_DACL_PROTECTED) << 16), 0);
        buf
    };
    let dir = f.0.path().join("store");
    for name in ["store.lock", "branches/main.jsonl", "branches/b1.jsonl"] {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dir.join(name)).unwrap().permissions().mode() & 0o077,
                0
            );
        }
        #[cfg(windows)]
        assert_eq!(
            descriptor(&dir.join(name)),
            descriptor(&dir.join("store.json"))
        );
    }
}
