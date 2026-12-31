mod support;
use serde_json::{Value, json};
use std::{fs, process::Command};
use support::Fixture;

#[test]
fn bom_is_removed_once_per_ignore_file() {
    let f = Fixture::new();
    for path in ["hidden.txt", "dir/a", "dir/b", "dir/c"] {
        f.file(path, "match");
    }
    f.file(".gitignore", "\u{feff}hidden.txt\r\n");
    f.file("dir/.gitignore", "\u{feff}a\n");
    f.file("dir/.ignore", "\u{feff}b\n\u{feff}c\n");
    assert_eq!(f.value(&["find"])["data"], json!(["dir/c"]));
    assert_eq!(f.value(&["grep", "match", "--count"])["data"], 1);
}

#[test]
fn lists_in_stable_order_and_honors_ignore_stacks() {
    let f = Fixture::new();
    for name in [
        "src/c.rs",
        "src/z.rs",
        "src/skip.rs",
        "src/inner/t.rs",
        "a.txt",
        "src/X.txt",
        "target/cached.rs",
        ".config/hidden.rs",
        ".git/config",
        "normal/x.rs",
    ] {
        f.file(name, "test\n")
    }
    f.file(".gitignore", "skip.rs\nnormal/\n*.txt\n");
    f.file("src/.ignore", "!X.txt\nz.rs\n");
    assert_eq!(
        f.value(&["find"])["data"],
        json!(["src/X.txt", "src/c.rs", "src/inner/t.rs"])
    );
    assert_eq!(
        f.value(&["ls", "--depth", "2"])["data"],
        json!(["src/", "src/X.txt", "src/c.rs", "src/inner/"])
    );
    assert_eq!(f.value(&["find", "*.rs", "src", "--limit", "1"])["next"], 1);
    assert_eq!(
        f.value(&["find", "*.rs", "src", "--skip", "1"])["data"],
        json!(["src/inner/t.rs"])
    );
    assert_eq!(
        f.value(&["find", "*.rs", "--hidden", "--no-ignore", "--count"])["data"],
        7
    );
    let all = f.value(&["find", "--hidden", "--no-ignore"]);
    assert!(!all.to_string().contains(".git/config"));
    assert_eq!(
        f.value(&["find", "src/**/*.rs"])["data"],
        json!(["src/c.rs", "src/inner/t.rs"])
    );
}

#[test]
fn large_ignore_files_keep_rule_order_across_groups_and_directories() {
    let f = Fixture::new();
    let rules: String = (0..860)
        .map(|i| format!("gen/{i}/ignored*.txt\n"))
        .collect();
    f.file(
        ".gitignore",
        format!("*.txt\n!early.txt\n{rules}!later.txt\nearly.txt\n!sub/keep.txt\n"),
    );
    f.file(".ignore", "later.txt\n!keep.txt\n");
    f.file(
        "sub/.gitignore",
        format!("keep.txt\n!unhide.txt\n{rules}unhide.txt\n"),
    );
    f.file("sub/.ignore", "!unhide.txt\n");
    for file in [
        "early.txt",
        "later.txt",
        "keep.txt",
        "sub/keep.txt",
        "sub/unhide.txt",
        "sub/x.txt",
        "outside.rs",
    ] {
        f.file(file, "hit");
    }
    assert_eq!(
        f.value(&["find"])["data"],
        json!(["keep.txt", "outside.rs", "sub/unhide.txt"])
    );
    assert_eq!(
        f.value(&["find", "*", "sub"])["data"],
        json!(["sub/unhide.txt"])
    );
    assert_eq!(f.value(&["grep", "hit", "--count"])["data"], 3);
    assert_eq!(f.value(&["du"])["data"]["files"], 3);
    assert_eq!(f.value(&["find", "--count", "--no-ignore"])["data"], 7);
}

#[test]
fn grouped_rules_only_skip_irrelevant_literals_in_subtrees() {
    let f = Fixture::new();
    f.file(".gitignore", format!(
        "{}dir/\nx/a.ignore\n!/x/**/*.keep\n/*/wild.*\n**/other/omitted\n[xy]/nested/*.tmp\n\\!special/discard\n!z/ok.txt\n",
        "unused/no-match*.dat\n".repeat(810)
    ));
    for name in [
        "x/a.ignore",
        "y/a.ignore",
        "x/nested/dir/omit",
        "y/dir/omit",
        "y/wild.c",
        "x/wild.c",
        "z/other/omitted",
        "x/nested/test.tmp",
        "y/nested/test.tmp",
        "z/nested/test.tmp",
        "!special/discard",
        "z/ok.txt",
    ] {
        f.file(name, "x");
    }
    let normal = f.value(&["find"]);
    assert_eq!(
        normal["data"],
        json!(["y/a.ignore", "z/nested/test.tmp", "z/ok.txt"]),
        "{normal}"
    );
    assert_eq!(f.value(&["find", "*", "y"])["data"], json!(["y/a.ignore"]));
}

#[test]
fn search_honors_utf8_bytes_crlf_context_and_binary_skips() {
    let f = Fixture::new();
    f.file("a.txt", "first\r\nπ ΠATTERN!\r\nthird\r\nlast");
    f.file("bin", b"something\0PATTERN");
    let res = f.value(&["grep", "πattern", "-i", "--context", "1"]);
    assert_eq!(
        res["data"],
        json!([{"path":"a.txt","line":2,"column":4,"text":"π ΠATTERN!","before":["first"],"after":["third"]}])
    );
    assert_eq!(res["skipped"], 1);
    assert_eq!(
        f.value(&["grep", "^(?:first|third)$", "--regex", "--count"])["data"],
        2
    );
    assert_eq!(
        f.value(&["grep", "[", "--regex"])["error"]["code"],
        "invalid_argument"
    );
    assert_eq!(f.run(&["grep", "absent"], b"").status.code(), Some(1));
    assert_eq!(f.value(&["grep", "absent"])["data"], json!([]));
    assert_eq!(f.value(&["read", "bin"])["error"]["code"], "binary");
    let out = f.run(&["grep", "1", "-"], b"0\n11\n2\n");
    assert_eq!(out.stdout, b"-:2:1:11\n");
}

#[test]
fn grep_distinguishes_clipped_neighbors_from_clipped_hits_and_pages() {
    let f = Fixture::new();
    let long = format!("{}π end", "a".repeat(255));
    let exact = "b".repeat(256);
    f.file(
        "log",
        format!("hit 1\r\n{long}\r\nhit 3\nhit 4\n{exact}\nhit 6\n"),
    );
    let res = f.value(&["grep", "hit", "log", "--context", "1"]);
    assert_eq!(res["truncated"], false);
    let hits = res["data"].as_array().unwrap();
    assert_eq!(hits.len(), 4);
    assert_eq!(hits[0]["after"], json!(["a".repeat(255)]));
    assert_eq!(hits[1]["before"], hits[0]["after"]);
    for hit in &hits[..2] {
        assert_eq!(hit["context_clipped"], true);
        assert!(hit.get("clipped").is_none());
    }
    for hit in &hits[2..] {
        assert!(hit.get("context_clipped").is_none());
    }
    assert_eq!(hits[2]["after"], json!([exact]));
    let row = f.value(&["read", "log", "--start", "2", "--end", "2"]);
    assert_eq!(row["data"]["text"], format!("{long}\r\n"));
}

#[test]
fn read_uses_complete_characters_and_continuation_offsets() {
    let f = Fixture::new();
    f.file("one", "字");
    assert_eq!(
        f.value(&["read", "one", "--tail", "1", "--bytes", "1"])["error"]["code"],
        "limit"
    );
    f.file("lines", "αβ\r\nthree\nfour\n");
    let a = f.value(&["read", "lines", "--bytes", "3"]);
    assert_eq!(a["data"]["text"], "α");
    assert_eq!(a["data"]["next_offset"], 2);
    assert_eq!(a["data"]["eof"], false);
    assert_eq!(a["data"]["complete"], false);
    assert_eq!(a["truncated"], true);
    let rest = f.value(&["read", "lines", "--offset", "2"]);
    assert_eq!(rest["data"]["text"], "β\r\nthree\nfour\n");
    assert_eq!(rest["data"]["eof"], true);
    assert_eq!(rest["data"]["complete"], false);
    assert!(rest["data"].get("next_offset").is_none());
    let middle = f.value(&["read", "lines", "--start", "2", "--end", "2"]);
    assert_eq!(middle["truncated"], false);
    assert_eq!(
        middle["data"],
        json!({
            "path":"lines", "start":2, "lines":1, "offset":6, "text":"three\n",
            "eof":false, "complete":false, "next_offset":12
        })
    );
    assert_eq!(
        f.value(&["read", "lines", "--tail", "2", "--start", "1"])["ok"],
        false
    );
    assert_eq!(
        f.run(&["read", "lines", "--start", "3", "-n"], b"").stdout,
        b"3\tfour\n"
    );
    f.file("lines", "alpha\nbravo");
    assert_eq!(
        f.value(&["read", "lines", "--tail", "1"])["data"]["text"],
        "bravo"
    );
    let past = f.value(&["read", "lines", "--start", "7"]);
    assert_eq!(past["data"]["text"], "");
    assert_eq!(past["data"]["offset"], 11);
    assert_eq!(past["data"]["eof"], true);
    assert_eq!(past["data"]["complete"], false);
    assert!(past["data"].get("next_offset").is_none());
    assert_eq!(
        f.value(&["count", "lines"])["data"],
        json!({"bytes":11,"words":2,"lines":2})
    );
    f.file("empty", b"");
    assert_eq!(
        f.value(&["hash", "empty"])["data"],
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(f.value(&["stat", "empty"])["data"]["bytes"], 0);
}

#[test]
fn read_distinguishes_line_and_byte_limits_from_eof() {
    let f = Fixture::new();
    f.file("empty", "");
    f.file("two", "α\r\nb\n");
    for args in [
        vec!["read", "empty"],
        vec!["read", "two", "--end", "2", "--bytes", "6"],
        vec!["read", "two", "--offset", "0", "--bytes", "6"],
    ] {
        let r = f.value(&args);
        assert_eq!(r["truncated"], false, "{args:?}");
        assert_eq!(r["data"]["eof"], true, "{args:?}");
        assert_eq!(r["data"]["complete"], true, "{args:?}");
        assert!(r["data"].get("next_offset").is_none());
    }
    let range = ["read", "two", "--end", "1", "--bytes", "4"];
    let r = f.value(&range);
    assert_eq!(r["truncated"], false);
    assert_eq!(r["data"]["eof"], false);
    assert_eq!(r["data"]["complete"], false);
    assert_eq!(r["data"]["next_offset"], 4);
    let plain = f.run(&range, b"");
    assert_eq!(plain.stdout, "α\r\n".as_bytes());
    assert!(plain.stderr.is_empty());

    let prefix = f.value(&["read", "two", "--bytes", "4"]);
    assert_eq!(prefix["truncated"], true);
    assert_eq!(prefix["data"], r["data"]);

    f.file("boundary", format!("{}\nb\nc", "a".repeat(65533)));
    let block = f.value(&["read", "boundary", "--start", "2", "--end", "2"]);
    assert_eq!(block["data"]["text"], "b\n");
    assert_eq!(block["data"]["eof"], false);
    assert_eq!(block["data"]["next_offset"], 65536);

    let piped = f.run(&["--json", "read", "-", "--end", "1"], b"a\nb\n");
    let value: Value = serde_json::from_slice(&piped.stdout).unwrap();
    assert_eq!(value["data"]["text"], "a\n");
    assert!(value["data"].get("eof").is_none());
    assert!(value["data"].get("complete").is_none());
    assert!(value["data"].get("next_offset").is_none());
}

#[test]
fn tail_reaches_eof_even_when_the_byte_limit_cuts_its_start() {
    let f = Fixture::new();
    f.file("lines", "αβ\r\nthree\nfour\n");
    for (lines, bytes, offset, text, clipped) in [
        ("3", "17", 0, "αβ\r\nthree\nfour\n", false),
        ("2", "11", 6, "three\nfour\n", false),
        ("1", "4", 13, "our\n", true),
        ("3", "16", 2, "β\r\nthree\nfour\n", true),
    ] {
        let r = f.value(&["read", "lines", "--tail", lines, "--bytes", bytes]);
        assert_eq!(r["truncated"], clipped, "{r}");
        assert_eq!(r["data"]["text"], text);
        assert_eq!(r["data"]["offset"], offset);
        assert_eq!(r["data"]["eof"], true);
        assert_eq!(r["data"]["complete"], offset == 0);
        assert!(r["data"].get("next_offset").is_none());
    }
}

#[test]
fn tail_keeps_whole_lines_across_a_multibyte_boundary() {
    let f = Fixture::new();
    let prefix = "header\n".repeat(6000);
    // The last 4096 bytes start inside the two-byte character.
    let rest = format!("{}\nseal\n", "x".repeat(4089));
    let suffix = format!("ñ{rest}");
    f.file("lines", format!("{prefix}{suffix}"));
    for (bytes, expected, skipped) in [("4097", &suffix, 0), ("4096", &rest, 2)] {
        let r = f.value(&["read", "lines", "--tail", "2", "--bytes", bytes]);
        assert_eq!(r["data"]["text"], expected.as_str());
        assert_eq!(r["data"]["offset"], prefix.len() + skipped);
        assert_eq!(r["truncated"], skipped > 0);
        assert_eq!(r["data"]["eof"], true);
        assert_eq!(r["data"]["complete"], false);
        assert!(r["data"].get("next_offset").is_none());
    }
}

#[test]
fn streaming_skips_whole_blocks_and_bounds_large_lines() {
    let f = Fixture::new();
    let data = format!("{}tail\n", "text here\n".repeat(50000));
    f.file("data", data);
    assert_eq!(
        f.value(&["read", "data", "--start", "50001"])["data"]["text"],
        "tail\n"
    );
    f.file("huge", format!("{}\nfinal\n", "x".repeat(524288)));
    assert_eq!(
        f.value(&["read", "huge", "--tail", "1"])["data"]["text"],
        "final\n"
    );
    assert_eq!(f.value(&["jsonl", "huge"])["error"]["code"], "limit");
    assert_eq!(f.value(&["grep", "x", "huge"])["skipped"], 1);
    let last = f.value(&["grep", "final", "huge"]);
    assert_eq!(last["data"][0]["line"], 2);
    assert_eq!(last["skipped"], 1);
    let boundary = format!("{}\n{}caféXYZ\nXYZ\n", "q".repeat(65529), "q".repeat(2));
    f.file("boundary", boundary);
    let matches = f.value(&["grep", "XYZ", "boundary"]);
    assert_eq!(matches["data"][0]["line"], 2);
    assert_eq!(matches["data"][0]["column"], 8);
    assert_eq!(matches["data"][1]["line"], 3);
    let line = "a".repeat(1024);
    f.file("dense", format!("{}\n", line).repeat(1000));
    assert_eq!(f.value(&["grep", "a", "dense", "--count"])["data"], 1000);
    assert_eq!(
        f.value(&["read", "huge", "--bytes", "100"])["truncated"],
        true
    );
}

#[test]
fn dense_json_queries_keep_only_the_requested_projection() {
    let f = Fixture::new();
    let many = r#"{"x":1},"#.repeat(127_000);
    f.file(
        "dense",
        format!(r#"{{"array":[{many}{{"x":2}}],"a/b":{{"tag":"old","tag":"π楼"}}}}"#),
    );
    for (args, expected) in [
        (vec!["/array", "--length"], json!(127_001)),
        (vec!["/array/127000/x"], json!(2)),
        (vec!["/array/0", "--keys"], json!(["x"])),
        (vec!["/a~1b/tag", "--length"], json!(2)),
        (vec!["/a~1b", "--length"], json!(1)),
        (vec!["--keys"], json!(["a/b", "array"])),
    ] {
        let mut cmd = vec!["json", "dense"];
        cmd.extend(args);
        assert_eq!(f.value(&cmd)["data"], expected);
    }
    for p in [
        "/array/00",
        "/array/+1",
        "/array/-",
        "/array/127001",
        "/array/0/bad",
    ] {
        assert_eq!(f.value(&["json", "dense", p])["error"]["code"], "not_found");
    }
    assert_eq!(
        f.value(&["json", "dense", "/array"])["error"]["code"],
        "limit"
    );
    f.file("bad", format!(r#"{{"selected":7,"junk":[{many}1e500]}}"#));
    assert_eq!(
        f.value(&["json", "bad", "/selected"])["error"]["code"],
        "invalid_json"
    );
}

#[test]
fn jsonl_accepts_split_records_and_reports_the_first_oversized_row() {
    let f = Fixture::new();
    let prefix = "{\"label\":\"";
    let fill = "z".repeat(65535 - prefix.len());
    let part = format!("{prefix}{fill}π\",\"id\":7}}\r\n");
    let exact = format!("\"{}\"\n", "v".repeat(262141));
    let input = format!("{part}\n{exact}{{\"id\":9}}");
    f.file("split", &input);
    assert_eq!(
        f.value(&["jsonl", "split", "/id", "--where", "/id"])["data"],
        json!([7, 9])
    );
    assert_eq!(f.value(&["jsonl", "split", "--count"])["data"], 3);
    let piped = f.run(&["--json", "jsonl", "-", "--count"], input.as_bytes());
    assert!(piped.status.success(), "{piped:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&piped.stdout).unwrap()["data"],
        3
    );
    f.file("large", format!("{part}\n\"{}\"\n", "x".repeat(262142)));
    let result = f.value(&["jsonl", "large", "--count"]);
    assert_eq!(result["error"]["code"], "limit");
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Record 3")
    );
    f.file("broken", format!("{part}\n{{\"id\":9,"));
    let result = f.value(&["jsonl", "broken", "--count"]);
    assert_eq!(result["error"]["code"], "invalid_json");
    assert!(
        result["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Record 3")
    );
}

#[test]
fn bom_at_byte_zero_works_for_json_and_jsonl_and_counts_toward_limits() {
    let f = Fixture::new();
    f.file("doc", "\u{feff}{\"id\":4}");
    assert_eq!(f.value(&["json", "doc", "/id"])["data"], 4);
    assert_eq!(f.value(&["jsonl", "doc", "/id"])["data"], json!([4]));
    f.file("events", "\u{feff}{\"id\":4}\r\n{\"id\":7}\n");
    assert_eq!(f.value(&["jsonl", "events", "--count"])["data"], 2);
    let piped = f.run(&["jsonl", "-", "--count"], b"\xef\xbb\xbf42\n");
    assert_eq!(piped.stdout, b"1\n");
    f.file("bad", "0\n\u{feff}1\n");
    let r = f.value(&["jsonl", "bad", "--count"]);
    assert_eq!(r["error"]["code"], "invalid_json");
    assert!(r["error"]["message"].as_str().unwrap().contains("Record 2"));
    for (kind, max) in [("json", 1024 * 1024), ("jsonl", 256 * 1024)] {
        f.file("long", format!("\u{feff}{}0", " ".repeat(max - 3)));
        assert_eq!(f.value(&[kind, "long"])["error"]["code"], "limit");
    }
}

#[test]
fn filtered_counts_preserve_json_pointer_and_validation_rules() {
    let f = Fixture::new();
    let rows = [
        r#"{"tag":"yes","tag":"no","k":1}"#,
        r#"{"t\u0061g":"yes","tag":"yes","k":2}"#,
        r#"{"tag":"y\u0065s","k":3}"#,
        r#"{"tag":true,"k":4}"#,
        r#"{"tag":null,"k":5}"#,
        r#"{"a/b":"ok","x~y":"ok","tag":{"key":"yes"}}"#,
        r#"["first","second"]"#,
        r#"{"0":"first","tag":["yes"]}"#,
        "null",
    ];
    f.file("rows", rows.join("\n"));
    for (options, want) in [
        (vec![], 9),
        (vec!["--where", "/tag"], 7),
        (vec!["--where", ".tag", "--eq", "yes"], 2),
        (vec!["--where", "/tag", "--equals-json", "true"], 1),
        (vec!["--where", "/tag", "--equals-json", "null"], 1),
        (vec!["--where", "/tag/key", "--eq", "yes"], 1),
        (vec!["--where", "/0", "--eq", "first"], 2),
        (vec!["--where", "/a~1b", "--eq", "ok"], 1),
        (vec!["--where", "/x~0y", "--eq", "ok"], 1),
    ] {
        let mut cmd = vec!["jsonl", "rows"];
        cmd.extend(options);
        assert_eq!(f.value(&cmd)["data"].as_array().unwrap().len(), want);
        cmd.push("--count");
        assert_eq!(f.value(&cmd)["data"], want);
    }
    for invalid in [
        br#"{"tag":"no","unused":"\uDEAD"}"#.as_slice(),
        br#"{"tag":"yes","unused":1e500}"#,
        br#"{"tag":"no"} true"#,
        br#"{"tag":"no","aux":[{"broken":}]}"#,
        b"{\"tag\":\"no\",\"aux\":\"\xff\"}",
    ] {
        f.file("bad", invalid);
        assert_eq!(
            f.value(&["jsonl", "bad", "--where", "/tag", "--eq", "yes", "--count"])["error"]["code"],
            "invalid_json"
        );
    }
    let heavy = r#"{"x":0},"#.repeat(23000);
    f.file(
        "different",
        format!(
            r#"{{"tag":[{heavy}0]}}
{{"tag":"yes","id":5}}"#
        ),
    );
    let item = f.value(&[
        "jsonl",
        "different",
        "/id",
        "--where",
        "/tag",
        "--eq",
        "yes",
    ]);
    assert_eq!(item["data"], json!([5]));
}

#[test]
fn json_and_jsonl_preserve_types_and_fail_on_bad_records() {
    let f = Fixture::new();
    f.file("doc", r#"{"a":[false,null,3],"a/b":{"~c":"hi"},"s":"ž字"}"#);
    for (p, want) in [
        (".a.0", json!(false)),
        ("/a/1", Value::Null),
        ("/a~1b/~0c", json!("hi")),
    ] {
        assert_eq!(f.value(&["json", "doc", p])["data"], want);
    }
    assert_eq!(f.value(&["json", "doc", ".s", "--length"])["data"], 2);
    assert_eq!(
        f.value(&["json", "doc", "--keys"])["data"],
        json!(["a", "a/b", "s"])
    );
    assert_eq!(
        f.value(&["json", "doc", "/absent"])["error"]["code"],
        "not_found"
    );
    assert_eq!(
        f.value(&["json", "doc", "/a~3b"])["error"]["code"],
        "invalid_argument"
    );
    f.file(
        "rows",
        "{\"id\":1,\"tag\":true}\n\n{\"id\":2,\"tag\":\"true\"}\n{\"id\":3}\n",
    );
    assert_eq!(
        f.value(&["jsonl", "rows", "/id", "--where", "/tag", "--eq", "true"])["data"],
        json!([2])
    );
    assert_eq!(
        f.value(&[
            "jsonl",
            "rows",
            "/id",
            "--where",
            "/tag",
            "--equals-json",
            "true"
        ])["data"],
        json!([1])
    );
    assert_eq!(
        f.value(&["jsonl", "rows", "--where", "/tag", "--count"])["data"],
        2
    );
    let page = f.value(&["jsonl", "rows", "/id", "--skip", "1", "--limit", "1"]);
    assert_eq!(page["data"], json!([2]));
    assert_eq!(page["next"], 2);
    f.file("bad", "{}\nnot-json\n");
    assert_eq!(
        f.value(&["jsonl", "bad", "--count"])["error"]["code"],
        "invalid_json"
    );
    assert_eq!(
        f.run(&["json", "-", "/tag", "--raw"], br#"{"tag":"yes"}"#)
            .stdout,
        b"yes\n"
    );
}

#[test]
fn stale_edit_reports_conflict_before_matching_the_replacement_text() {
    let f = Fixture::new();
    f.file("x", "old");
    let preview = f.value(&["edit", "x", "old", "mine"]);
    let digest = preview["data"]["before"].as_str().unwrap();
    let change = ["edit", "x", "old", "mine", "--apply", "--expect", digest];
    for other in ["theirs", "old old", "old suffix"] {
        f.file("x", other);
        let result = f.value(&change);
        assert_eq!(result["error"]["code"], "conflict", "{result}");
        assert_eq!(fs::read_to_string(f.0.path().join("x")).unwrap(), other);
    }
    fs::rename(f.0.path().join("x"), f.0.path().join("moved")).unwrap();
    assert_eq!(f.value(&change)["error"]["code"], "conflict");
    assert_eq!(
        f.value(&["edit", "x", "old", "mine"])["error"]["code"],
        "not_found"
    );
    assert!(!f.0.path().join("x").exists());
    f.file("x", "old");
    assert_eq!(f.value(&change)["data"]["applied"], true);
    assert_eq!(f.value(&change)["error"]["code"], "conflict");
    assert_eq!(fs::read(f.0.path().join("x")).unwrap(), b"mine");
}

#[test]
fn preview_conflict_apply_and_no_clobber() {
    let f = Fixture::new();
    f.file("notes", "old\r\nold\r\n");
    assert_eq!(
        f.value(&["edit", "notes", "old", "new"])["error"]["code"],
        "ambiguous"
    );
    let p = f.value(&["edit", "notes", "old", "new", "--all"]);
    let digest = p["data"]["before"].as_str().unwrap();
    assert_eq!(p["data"]["applied"], false);
    assert_eq!(p["data"]["replacements"], 2);
    assert_eq!(
        fs::read(f.0.path().join("notes")).unwrap(),
        b"old\r\nold\r\n"
    );
    let cmd = [
        "edit", "notes", "old", "new", "--all", "--apply", "--expect", digest,
    ];
    let result = f.value(&cmd);
    assert_eq!(result["data"]["applied"], true, "{result}");
    assert_eq!(
        fs::read(f.0.path().join("notes")).unwrap(),
        b"new\r\nnew\r\n"
    );
    assert_eq!(
        f.value(&["write", "notes", "stale", "--apply", "--expect", digest])["error"]["code"],
        "conflict"
    );
    assert_eq!(
        f.value(&["write", "notes", "overwrite", "--apply"])["error"]["code"],
        "precondition"
    );
    assert_eq!(
        f.value(&["write", "other", "hello"])["data"]["applied"],
        false
    );
    assert!(!f.0.path().join("other").exists());
    assert!(
        f.run(&["write", "other", "--stdin", "--apply"], b"world\n")
            .status
            .success()
    );
    let diff = f.value(&["diff", "notes", "other"]);
    assert!(diff["data"]["diff"].as_str().unwrap().contains("+world"));
    assert_eq!(fs::read_dir(f.0.path()).unwrap().count(), 2);
}

#[test]
fn workspace_refuses_absolute_paths_links_and_bad_arguments() {
    let f = Fixture::new();
    f.file("dir/a", "value");
    for path in [
        "../outside",
        "dir/../../outside",
        ".git/config",
        f.0.path().to_str().unwrap(),
    ] {
        assert_eq!(f.value(&["read", path])["error"]["code"], "denied");
    }
    #[cfg(windows)]
    for path in [
        "NUL",
        "CON.txt",
        "dir/a:stream",
        "C:relative",
        "\\\\server\\share",
    ] {
        assert_eq!(f.value(&["read", path])["error"]["code"], "denied");
    }
    for args in [
        vec!["read", "dir/a", "--bytes", "0"],
        vec!["read", "dir/a", "--bytes", "65536", "--bytes", "5"],
        vec!["read", "dir/a", "--random"],
    ] {
        assert_eq!(f.value(&args)["error"]["code"], "invalid_argument");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/tmp", f.0.path().join("link")).unwrap();
        assert_eq!(
            f.value(&["write", "link/nope", "x", "--apply"])["error"]["code"],
            "denied"
        );
        assert_eq!(f.value(&["find"])["skipped"], 1);
    }
}

#[test]
fn sizes_and_processes_use_bounded_rankings() {
    let f = Fixture::new();
    for (name, value) in [
        ("third", "cc"),
        ("a/second", "bbb"),
        ("first", "aaaa"),
        ("target/ignored", "zzzzz"),
    ] {
        f.file(name, value)
    }
    let usage = f.value(&["du", "--limit", "2"]);
    assert_eq!(
        usage["data"],
        json!({"files":3,"bytes":9,"largest":[{"path":"first","bytes":4},{"path":"a/second","bytes":3}]})
    );
    assert_eq!(f.value(&["du", "--no-ignore"])["data"]["bytes"], 14);
    let r = f.value(&["grep", "a", ".", "--max-file-bytes", "3"]);
    assert_eq!(r["skipped"], 1);
    assert_eq!(r["data"], json!([]));
    #[cfg(any(target_os = "linux", windows))]
    {
        let rows = f.value(&["top", "BLOODY-TOOLS", "--limit", "2"]);
        let items = rows["data"].as_array().unwrap();
        assert!(!items.is_empty() && items.len() <= 2);
        for p in items {
            assert_eq!(p.as_object().unwrap().len(), 3);
            assert!(
                p["name"]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
                    .contains("bloody-tools")
            );
            assert!(p["pid"].as_u64().unwrap() > 0);
            assert!(p["resident_bytes"].as_u64().is_some());
        }
    }
}

#[test]
fn malformed_log_lines_cannot_hide_later_matches() {
    let f = Fixture::new();
    f.file("mixed", b"bad \xff hit\nok hit\nbad \xfe\nhit\n");
    for mode in [vec![], vec!["--regex"], vec!["--ignore-case"]] {
        let mut call = vec!["grep", "hit", "mixed"];
        call.extend(mode);
        let rows = f.value(&call);
        assert_eq!(rows["skipped"], 2, "{rows}");
        assert_eq!(rows["data"][0]["line"], 2);
        assert_eq!(rows["data"][1]["line"], 4);
        call.push("--count");
        assert_eq!(f.value(&call)["data"], 2);
    }
}

#[test]
fn a_late_binary_record_is_counted_even_when_skipping_text_blocks() {
    let f = Fixture::new();
    let mut log = b"a\n".repeat(32768);
    log.extend_from_slice(b"valid\nbad\0row\nfound\n");
    f.file("mixed", log);
    for option in [vec![], vec!["--regex"], vec!["--ignore-case"]] {
        let mut args = vec!["grep", "found", "mixed"];
        args.extend(option);
        let result = f.value(&args);
        assert_eq!(result["skipped"], 1, "{result}");
        assert_eq!(result["data"][0]["line"], 32771);
    }
}

#[test]
fn mixed_log_pages_keep_byte_positions_across_buffer_boundaries() {
    let f = Fixture::new();
    let mut log = Vec::new();
    let mut expected = Vec::new();
    let mut invalid = 0;
    for n in 1..=20_000 {
        if n % 59 == 0 {
            log.extend_from_slice(b"bad \xff needle\n");
            invalid += 1;
        } else if n % 31 == 0 {
            log.extend_from_slice(b"\x80\n");
            invalid += 1;
        } else if n % 73 == 0 {
            let start = "π".repeat(n % 11);
            expected.push((n, start.len() + 1));
            log.extend_from_slice(format!("{start}needle\r\n").as_bytes());
        } else {
            log.extend_from_slice(b"sample line\n");
        }
    }
    f.file("log", log);
    let mut skip = 0;
    let mut hits = Vec::new();
    loop {
        let r = f.value(&[
            "grep",
            "needle",
            "log",
            "--limit",
            "43",
            "--skip",
            &skip.to_string(),
        ]);
        let page = r["data"].as_array().unwrap();
        for row in page {
            hits.push((
                row["line"].as_u64().unwrap() as usize,
                row["column"].as_u64().unwrap() as usize,
            ));
        }
        if r["truncated"] == false {
            assert_eq!(r["skipped"], invalid);
            break;
        }
        assert_eq!(page.len(), 43);
        skip += 43;
        assert_eq!(r["next"], skip);
    }
    assert_eq!(hits, expected);
    let count = f.value(&["grep", "needle", "log", "--count"]);
    assert_eq!(count["data"], expected.len());
    assert_eq!(count["skipped"], invalid);
}

#[test]
fn bad_nested_rules_exclude_the_subtree_but_keep_other_matches() {
    let f = Fixture::new();
    f.file("nested/.gitignore", b"\xff");
    f.file("nested/not-visible", "needle");
    f.file("oversized/.ignore", "a".repeat(65537));
    f.file("oversized/ignore-me", "needle");
    f.file("valid", "needle");
    let hits = f.value(&["grep", "needle"]);
    assert_eq!(hits["skipped"], 2, "{hits}");
    assert_eq!(hits["data"].as_array().unwrap().len(), 1);
    assert_eq!(hits["data"][0]["path"], "valid");
    assert_eq!(f.value(&["find", "*", "nested"])["ok"], false);
}

#[cfg(windows)]
fn short_name(path: &std::path::Path) -> String {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    let full: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut short = vec![0u16; 32768];
    // The path is NUL-terminated and the buffer length is in UTF-16 code units.
    let len = unsafe { GetShortPathNameW(full.as_ptr(), short.as_mut_ptr(), short.len() as u32) };
    assert!((1..32768).contains(&len));
    let p = std::path::PathBuf::from(std::ffi::OsString::from_wide(&short[..len as usize]));
    p.file_name().unwrap().to_str().unwrap().to_owned()
}

#[cfg(windows)]
#[test]
fn windows_short_names_cannot_reach_git() {
    let f = Fixture::new();
    f.file(".git/test", "original");
    let path = f.0.path().join(".git");
    let alias = short_name(&path);
    for args in [
        vec!["read", &format!("{alias}/test")],
        vec!["write", &format!("{alias}/new"), "x", "--apply"],
    ] {
        assert_eq!(f.value(&args)["error"]["code"], "denied");
    }
    assert!(!path.join("new").exists());
}

#[cfg(windows)]
#[test]
fn windows_case_and_short_aliases_update_only_the_named_file() {
    let f = Fixture::new();
    let original = "A file with a long name.txt";
    f.file(original, "old");
    let path = f.0.path().join(original);
    let alias = short_name(&path);
    let preview = f.value(&["edit", &original.to_lowercase(), "old", "new"]);
    assert_eq!(preview["ok"], true, "{preview}");
    let digest = preview["data"]["before"].as_str().unwrap();
    let outcome = f.value(&["edit", &alias, "old", "new", "--expect", digest, "--apply"]);
    assert_eq!(outcome["data"]["applied"], true, "{outcome}");
    assert_eq!(fs::read(path).unwrap(), b"new");
    assert_eq!(fs::read_dir(f.0.path()).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn locked_sibling_does_not_lose_matches() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = Fixture::new();
    f.file("busy", "hit");
    f.file("free", "hit");
    let _hold = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(f.0.path().join("busy"))
        .unwrap();
    let r = f.value(&["grep", "hit"]);
    assert_eq!(r["skipped"], 1, "{r}");
    assert_eq!(r["data"][0]["path"], "free");
    assert_eq!(
        f.value(&["grep", "hit", "busy"])["error"]["code"],
        "conflict"
    );
}

#[test]
fn update_does_not_split_hard_links() {
    let f = Fixture::new();
    f.file("one", "original");
    let p = f.0.path();
    fs::hard_link(p.join("one"), p.join("two")).unwrap();
    let h = f.value(&["hash", "one"]);
    let result = f.value(&[
        "write",
        "one",
        "changed",
        "--apply",
        "--expect",
        h["data"].as_str().unwrap(),
    ]);
    assert_eq!(result["error"]["code"], "denied");
    assert_eq!(fs::read(p.join("one")).unwrap(), b"original");
    assert_eq!(fs::read(p.join("two")).unwrap(), b"original");
    assert_eq!(fs::read_dir(p).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn create_respects_umask_and_update_preserves_executable_mode() {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let f = Fixture::new();
    let p = f.0.path();
    f.file("control", "x");
    let perms = |name: &str| fs::metadata(p.join(name)).unwrap().mode() & 0o777;
    assert_eq!(f.value(&["write", "new", "x", "--apply"])["ok"], true);
    assert_eq!(perms("control"), perms("new"));
    fs::OpenOptions::new()
        .mode(0o750)
        .create_new(true)
        .write(true)
        .open(p.join("script"))
        .unwrap();
    let before = perms("script");
    let h = f.value(&["hash", "script"]);
    let result = f.value(&[
        "write",
        "script",
        "updated",
        "--apply",
        "--expect",
        h["data"].as_str().unwrap(),
    ]);
    assert_eq!(result["ok"], true, "{result}");
    assert_eq!(perms("script"), before);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_preserves_files_with_nonportable_attributes() {
    use std::os::fd::AsRawFd;
    let f = Fixture::new();
    f.file("marked", "original");
    let file = fs::File::open(f.0.path().join("marked")).unwrap();
    // The fixture stores exactly one byte. Some temporary filesystems have no xattr support.
    let result = unsafe {
        libc::fsetxattr(
            file.as_raw_fd(),
            c"user.bloody-tools".as_ptr(),
            b"1".as_ptr().cast(),
            1,
            0,
        )
    };
    if result != 0 {
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ENOTSUP)
        );
        return;
    }
    let h = f.value(&["hash", "marked"]);
    let update = f.value(&[
        "write",
        "marked",
        "test",
        "--expect",
        h["data"].as_str().unwrap(),
        "--apply",
    ]);
    assert_eq!(update["error"]["code"], "denied");
    assert_eq!(fs::read(f.0.path().join("marked")).unwrap(), b"original");
}

#[cfg(windows)]
#[test]
fn windows_keeps_the_file_access_descriptor() {
    use std::io::Write;
    use std::os::windows::{ffi::OsStrExt, io::FromRawHandle};
    use windows_sys::Win32::Foundation::{GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, GetFileSecurityW,
        OWNER_SECURITY_INFORMATION, SE_DACL_AUTO_INHERITED, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES,
    };
    use windows_sys::Win32::Storage::FileSystem::{CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL};
    let f = Fixture::new();
    let wide = |name: &str| {
        f.0.path()
            .join(name)
            .as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<u16>>()
    };
    let path = wide("x");
    f.file("control", "old");
    // Deny file execution even for the owner, unlike the private stage or an inherited file.
    let mut attrs = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        ..Default::default()
    };
    unsafe {
        assert_ne!(
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                windows_sys::core::w!("D:P(D;;0x20;;;OW)(A;;FA;;;OW)"),
                SDDL_REVISION_1,
                &mut attrs.lpSecurityDescriptor,
                std::ptr::null_mut(),
            ),
            0
        );
        let handle = CreateFileW(
            path.as_ptr(),
            GENERIC_WRITE,
            0,
            &attrs,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        );
        LocalFree(attrs.lpSecurityDescriptor);
        assert_ne!(handle, INVALID_HANDLE_VALUE);
        fs::File::from_raw_handle(handle).write_all(b"old").unwrap();
    }
    let security = |path: &[u16]| {
        let mut desc = vec![0u32; 16384];
        let mut size = 0;
        // GetFileSecurityW requires a NUL-terminated path and a byte count.
        let ok = unsafe {
            GetFileSecurityW(
                path.as_ptr(),
                DACL_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION,
                desc.as_mut_ptr().cast(),
                (desc.len() * 4) as u32,
                &mut size,
            )
        };
        assert_ne!(ok, 0);
        desc.truncate((size as usize).div_ceil(4));
        // Windows records ACL processing in the high word of the first DWORD.
        // Compare owner, group, every ACE and the protected bit, ignoring only this history bit.
        desc[0] &= !(u32::from(SE_DACL_AUTO_INHERITED) << 16);
        desc
    };
    let before = security(&path);
    assert_ne!(before[0] & (u32::from(SE_DACL_PROTECTED) << 16), 0);
    assert!(
        before != security(&wide("control")),
        "the fixture must differ from a fresh file"
    );
    for name in ["x", "control"] {
        let path = wide(name);
        let before = security(&path);
        let h = f.value(&["hash", name]);
        let update = f.value(&[
            "write",
            name,
            "new",
            "--apply",
            "--expect",
            h["data"].as_str().unwrap(),
        ]);
        assert_eq!(update["ok"], true, "{update}");
        assert_eq!(fs::read(f.0.path().join(name)).unwrap(), b"new");
        assert!(
            security(&path) == before,
            "{name} owner, group or DACL changed"
        );
        assert_eq!(fs::read_dir(f.0.path()).unwrap().count(), 2);
    }
}

#[cfg(windows)]
#[test]
fn windows_locked_edits_and_writes_are_conflicts_and_leave_just_the_original() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    let f = Fixture::new();
    f.file("data", "original");
    let name = f.0.path().join("data");
    let h = f.value(&["hash", "data"]);
    for share in [Some(0), None, Some(FILE_SHARE_READ | FILE_SHARE_WRITE)] {
        let mut options = fs::OpenOptions::new();
        options.read(true);
        if let Some(flags) = share {
            options.share_mode(flags);
        }
        let open = options.open(&name).unwrap();
        if share.is_none() {
            open.try_lock().unwrap();
        }
        for args in [
            &["edit", "data", "original", "other"][..],
            &["write", "data", "other"],
        ] {
            let mut cmd = vec!["--json"];
            cmd.extend(args);
            cmd.extend(["--apply", "--expect", h["data"].as_str().unwrap()]);
            let output = f.run(&cmd, b"");
            let update: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(output.status.code(), Some(3), "{share:?} {cmd:?} {update}");
            assert_eq!(update["error"]["code"], "conflict");
            assert!(update["error"]["outcome_unknown"].is_null());
        }
        drop(open);
        assert_eq!(fs::read(&name).unwrap(), b"original");
        assert_eq!(fs::read_dir(f.0.path()).unwrap().count(), 1);
    }
}

#[test]
fn git_uses_checkout_line_endings_but_ignores_unrelated_global_options() {
    let f = Fixture::new();
    let settings = Fixture::new();
    settings.file("system", "[core]\n\tautocrlf = true\n\teol = crlf\n");
    settings.file("global", "[diff]\n\tnoprefix = true\n");
    let run = |program: &std::path::Path, args: &[&str]| {
        let output = Command::new(program)
            .current_dir(f.0.path())
            .env_remove("GIT_CONFIG_NOSYSTEM")
            .env("GIT_CONFIG_SYSTEM", settings.0.path().join("system"))
            .env("GIT_CONFIG_GLOBAL", settings.0.path().join("global"))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?} {output:?}");
        output.stdout
    };
    let git = |args: &[&str]| run(std::path::Path::new("git"), args);
    let bloody_tools = |args: &[&str]| {
        let result: Value = serde_json::from_slice(&run(&support::bin(), args)).unwrap();
        result["data"]["text"].as_str().unwrap().to_owned()
    };
    git(&["init", "-q"]);
    f.file("lines.txt", "first\r\nsecond\r\nthird\r\n");
    git(&["add", "lines.txt"]);
    assert_eq!(git(&["show", ":lines.txt"]), b"first\nsecond\nthird\n");
    f.file("lines.txt", "first\r\nupdated\r\nthird\r\n");
    let diff = ["--json", "git", "diff"];
    let stat = ["--json", "git", "diff", "--stat"];
    let check_normalized = || {
        let patch = bloody_tools(&diff);
        assert!(patch.contains("--- a/lines.txt"), "{patch}");
        assert!(
            patch.contains(" first\n-second\n+updated\n third\n"),
            "{patch}"
        );
        let summary = bloody_tools(&stat);
        assert!(
            summary.contains("1 insertion(+), 1 deletion(-)"),
            "{summary}"
        );
    };
    check_normalized();
    settings.file("global", "[core]\n\tautocrlf = false\n");
    assert!(bloody_tools(&stat).contains("3 insertions(+), 3 deletions(-)"));
    git(&["config", "core.autocrlf", "input"]);
    check_normalized();
    settings.file("system", "");
    settings.file("global", "");
    git(&["config", "--unset", "core.autocrlf"]);
    assert!(bloody_tools(&stat).contains("3 insertions(+), 3 deletions(-)"));
}

#[test]
fn git_only_runs_scoped_nonmutating_actions() {
    let f = Fixture::new();
    let git = |args: &[&str]| {
        let status = Command::new("git")
            .current_dir(f.0.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(status.status.success(), "{status:?}")
    };
    git(&["init", "-q"]);
    f.file("literal & name", "one\n");
    git(&["add", "."]);
    git(&["commit", "-qm", "first"]);
    f.file("literal & name", "two\n");
    let sample = f.run(
        &["call", "--allow-git"],
        br#"{"tool":"help","args":{"name":"git"}}"#,
    );
    let help: Value = serde_json::from_slice(&sample.stdout).unwrap();
    let example = help["data"]["request"].to_string();
    let output = f.run(&["call", "--allow-git"], example.as_bytes());
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["data"]["action"], "diff");
    assert!(
        result["data"]["text"]
            .as_str()
            .unwrap()
            .contains("literal & name")
    );
    let patch = f.value(&["git", "diff", "literal & name"]);
    assert!(
        patch["data"]["text"].as_str().unwrap().contains("+two"),
        "{patch}"
    );
    assert!(
        f.value(&["git", "status"])["data"]["text"]
            .as_str()
            .unwrap()
            .contains("literal & name")
    );
    assert!(
        f.value(&["git", "log"])["data"]["text"]
            .as_str()
            .unwrap()
            .contains("first")
    );
    assert_eq!(f.value(&["git", "diff", "--bytes", "4"])["truncated"], true);
    assert_eq!(
        f.value(&["git", "reset"])["error"]["code"],
        "invalid_argument"
    );
    assert_eq!(
        fs::read(f.0.path().join("literal & name")).unwrap(),
        b"two\n"
    );
}
