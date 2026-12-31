use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

#[cfg(windows)]
pub fn hidden_console_with(pid: u32) -> bool {
    use windows_sys::Win32::{
        Foundation::{FreeLibrary, HWND},
        System::{
            Console::{GetConsoleProcessList, GetConsoleWindow},
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
        },
    };
    let mut ids = [0; 8];
    unsafe {
        let count = GetConsoleProcessList(ids.as_mut_ptr(), ids.len() as u32) as usize;
        if count > ids.len() || !ids[..count].contains(&pid) {
            return false;
        }
        let window = GetConsoleWindow();
        if window.is_null() {
            return true;
        }
        // A static user32 import fails before main in an AppContainer on an
        // isolated desktop. Only a console with a window needs a visibility check.
        let module = LoadLibraryExW(
            windows_sys::w!("user32.dll"),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if module.is_null() {
            return false;
        }
        type Visible = unsafe extern "system" fn(HWND) -> i32;
        let hidden =
            GetProcAddress(module, c"IsWindowVisible".as_ptr().cast()).is_some_and(|addr| {
                let visible =
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, Visible>(addr);
                visible(window) == 0
            });
        FreeLibrary(module);
        hidden
    }
}

pub fn event(s: &str) {
    OpenOptions::new()
        .create(true)
        .append(true)
        .open("events")
        .unwrap()
        .write_all(format!("{s}\n").as_bytes())
        .unwrap();
}

fn extras_spec(tag: &str) -> Value {
    let (prompts, resources, templates) = match tag {
        "a" => (
            json!([
                {"name":"greet","description":"Greet from A","arguments":[{"name":"who"}]},
                {"name":"summary","description":"Summarize from A"}
            ]),
            json!([{"uri":"docs://a/readme","name":"a-readme","mimeType":"text/plain"}]),
            json!([{"uriTemplate":"docs://a/{path}","name":"a-file"}]),
        ),
        "b" => (
            json!([{"name":"draft","description":"Draft from B"}]),
            json!([{"uri":"docs://b/readme","name":"b-readme"}]),
            json!([{"uriTemplate":"docs://b/{path}","name":"b-file"}]),
        ),
        _ => (
            json!([
                {"name":"greet","title":"Greet","description":"Say hello",
                 "arguments":[{"name":"who","description":"Person","required":true}],
                 "icons":[{"src":"ignored"}]},
                {"name":"notes","description":"List notes"}
            ]),
            json!([{"uri":"docs://readme","name":"readme","title":"Read me",
                "description":"Docs","mimeType":"text/plain","size":12,
                "annotations":{"audience":["user"]},"extra":"dropped"}]),
            json!([
                {"uriTemplate":"docs://{path}","name":"docs-file"},
                {"uriTemplate":"docs://dir/{path}","name":"dir-file"}
            ]),
        ),
    };
    json!({"prompts": prompts, "resources": resources, "templates": templates})
}

fn spec_list<'a>(spec: &'a Value, key: &str) -> &'a [Value] {
    spec[key].as_array().map_or(&[], Vec::as_slice)
}

fn owns_prompt(spec: &Value, name: &str) -> bool {
    spec_list(spec, "prompts")
        .iter()
        .any(|prompt| prompt["name"] == name)
}

fn owns_uri(spec: &Value, uri: &str) -> bool {
    spec_list(spec, "resources")
        .iter()
        .any(|resource| resource["uri"] == uri)
        || spec_list(spec, "templates").iter().any(|template| {
            template["uriTemplate"].as_str().is_some_and(|template| {
                let prefix = template
                    .split_once('{')
                    .map_or(template, |(before, _)| before);
                uri.starts_with(prefix)
            })
        })
}

pub fn peer() {
    let mode = fs::read_to_string("mode").unwrap_or_default();
    let extras_mode = mode.starts_with("extras");
    let tag = if std::env::args().nth(1).as_deref() == Some("--peer") {
        std::env::args().nth(2).unwrap_or_default()
    } else {
        String::new()
    };
    let spec = if mode == "extras-file" {
        let text = fs::read_to_string("extras.json").unwrap_or_else(|_| "{}".into());
        serde_json::from_str::<Value>(&text).unwrap()
    } else {
        extras_spec(&tag)
    };
    if mode == "launcher" && std::env::args().nth(2).is_none() {
        #[cfg(windows)]
        assert!(hidden_console_with(std::process::id()));
        event("launch");
        // The server inherits both pipes and outlives this launcher.
        let _server = Command::new(std::env::current_exe().unwrap())
            .args(["--peer", "--child"])
            .spawn()
            .unwrap();
        std::process::exit(0);
    }
    event("start");
    let mut background_helper = None;
    let _lock = if matches!(mode.as_str(), "slow-exit" | "launcher") {
        let file = fs::File::create("peer.lock").unwrap();
        file.try_lock().unwrap();
        Some(file)
    } else {
        None
    };
    #[cfg(windows)]
    if let Some(pid) = mode.strip_prefix("share:") {
        assert!(hidden_console_with(pid.parse().unwrap()));
        event("shared");
    }
    let repo = if std::env::args().nth(1).as_deref() == Some("mcp") {
        let args = std::env::args().skip(2).collect::<Vec<_>>();
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "--repo");
        Some(args[1].clone())
    } else {
        None
    };
    let notice = json!({"jsonrpc":"2.0","method":"notifications/tools/list_changed"});
    let mut called = false;
    for input in io::stdin().lock().lines() {
        let message: Value = serde_json::from_str(&input.unwrap()).unwrap();
        let id = &message["id"];
        if called && message["method"] == "tools/list" && message["params"].get("cursor").is_none()
        {
            if mode.starts_with("notice") || mode == "unstable" {
                event("relist");
            }
            if mode == "unstable" {
                println!("{notice}");
            }
        }
        let result = match message["method"].as_str().unwrap() {
            "initialize" => {
                let capabilities = if extras_mode {
                    json!({"tools":{},"prompts":{},"resources":{}})
                } else {
                    json!({"tools":{}})
                };
                json!({"protocolVersion":"2024-11-05","capabilities":capabilities,
                    "serverInfo":{"name":if repo.is_some(){"repo-warden"}else if mode=="wrong"{"different"}else{"test-peer"},"version":"1.2"}})
            }
            "notifications/initialized" => continue,
            "prompts/list" => json!({
                "prompts": spec.get("prompts").cloned().unwrap_or_else(|| json!([]))
            }),
            "resources/list" => json!({
                "resources": spec.get("resources").cloned().unwrap_or_else(|| json!([]))
            }),
            "resources/templates/list"
                if matches!(
                    mode.as_str(),
                    "extras-missing-templates" | "extras-list-error"
                ) =>
            {
                let code = if mode == "extras-missing-templates" {
                    -32601
                } else {
                    -32000
                };
                println!(
                    "{}",
                    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":"no templates"}})
                );
                continue;
            }
            "resources/templates/list" => json!({
                "resourceTemplates": spec.get("templates").cloned().unwrap_or_else(|| json!([]))
            }),
            "prompts/get" => {
                let name = message["params"]["name"].as_str().unwrap();
                event(&format!("prompts/get {name}"));
                if mode == "extras-die" {
                    return;
                }
                if mode == "extras-server-error" {
                    println!(
                        "{}",
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32000,"message":"private server failure text"}})
                    );
                    continue;
                }
                if !owns_prompt(&spec, name) {
                    println!(
                        "{}",
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":"unknown prompt"}})
                    );
                    continue;
                }
                let args = message["params"]
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                json!({"messages":[{"role":"user","content":{
                    "type":"text","text":format!("{name} {args}")}}]})
            }
            "resources/read" => {
                let uri = message["params"]["uri"].as_str().unwrap();
                event(&format!("resources/read {uri}"));
                if !owns_uri(&spec, uri) {
                    println!(
                        "{}",
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32002,"message":"unknown resource"}})
                    );
                    continue;
                }
                json!({"contents":[{"uri":uri,"mimeType":"text/plain","text":format!("read {uri}")}]})
            }
            "tools/list" if mode == "heavy-pages" || mode == "large-pages" => {
                let page = message["params"]["cursor"]
                    .as_str()
                    .unwrap_or("1")
                    .parse::<usize>()
                    .unwrap();
                event(&format!("page {page}"));
                let mut schema = json!({"type":"object"});
                if mode == "heavy-pages" {
                    schema["examples"] = Value::Array(vec![json!({"n":1}); 4000]);
                } else {
                    schema["description"] = "x".repeat(280_000).into();
                }
                let name = ["echo", "deny", "hang"][page - 1];
                let mut reply = json!({"tools":[{"name":name,"inputSchema":schema}]});
                if page < 3 {
                    reply["nextCursor"] = (page + 1).to_string().into();
                }
                reply
            }
            "tools/list" if message["params"].get("cursor").is_none() => json!({"tools":[
                {"name":"echo","inputSchema":{"type":"object","properties":{"text":{"type":"string"}}},
                    "description":match mode.as_str() {
                        "notice-changed" | "notice-idle" | "notice-glued" if called => "Revised description".to_owned(),
                        "changed" => "A new contract".to_owned(),
                        "long-description" => format!("Read\n{} end", "猫".repeat(100)),
                        _ => "Echo the input".to_owned()
                    }},
                {"name":"unlisted","inputSchema":{"type":"object"},
                    "annotations":{"readOnlyHint":true,"destructiveHint":false}}],"nextCursor":"2"}),
            "tools/list" => {
                assert_eq!(message["params"]["cursor"], "2");
                json!({"tools":[{"name":"deny","inputSchema":{"type":"object"}},
                    {"name":"hang","inputSchema":{"type":"object"}}]})
            }
            "tools/call" => {
                let name = message["params"]["name"].as_str().unwrap();
                called = true;
                event(name);
                match mode.as_str() {
                    "heavy-reply" => {
                        println!(
                            r#"{{"jsonrpc":"2.0","id":{id},"result":{{"content":[],"structuredContent":{{"items":[{}0]}}}}}}"#,
                            r#"{"n":1},"#.repeat(12_000)
                        );
                        continue;
                    }
                    "oversize" => {
                        println!("{}", "x".repeat(1024 * 1024 + 10));
                        continue;
                    }
                    "exit" => return,
                    "notice-same" | "notice-changed" | "unstable" => println!("{notice}"),
                    "wrong-id" => {
                        println!("{}", json!({"jsonrpc":"2.0","id":222,"result":{}}));
                        continue;
                    }
                    _ => {}
                }
                if name == "hang"
                    || mode == "exit-with-helper"
                    || (matches!(mode.as_str(), "with-helper" | "launcher")
                        && background_helper.is_none())
                {
                    let mut cmd = Command::new(std::env::current_exe().unwrap());
                    cmd.arg("--helper")
                        .stdin(Stdio::null())
                        .stdout(Stdio::piped())
                        .stderr(Stdio::null());
                    #[cfg(windows)]
                    {
                        let pid = std::process::id();
                        if !hidden_console_with(pid) {
                            event("no hidden console to inherit");
                            return;
                        }
                        cmd.arg(pid.to_string());
                    }
                    let mut helper = cmd.spawn().unwrap();
                    let mut ready = io::BufReader::new(helper.stdout.take().unwrap());
                    let mut line = String::new();
                    ready.read_line(&mut line).unwrap();
                    assert_eq!(line, "locked\n");
                    if mode == "exit-with-helper" {
                        let reply = json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":"leaving"}]}});
                        event("parent exit");
                        println!("{reply}");
                        std::process::exit(0);
                    }
                    if name != "hang" {
                        background_helper = Some(helper);
                    } else {
                        let _ = helper.wait();
                    }
                }
                let value = if name == "deny" {
                    "approval required"
                } else {
                    message["params"]["arguments"]["text"]
                        .as_str()
                        .unwrap_or("ok")
                };
                json!({"content":[{"type":"text","text":value}],"isError":name=="deny",
                    "structuredContent":{"pid":std::process::id(),"repo":repo,
                    "nodeCache":std::env::var("NODE_COMPILE_CACHE").ok(),
                    "systemInherited":std::env::var_os(if cfg!(windows) {"ProgramFiles"} else {"LOGNAME"}).is_some(),
                    "privateInherited":std::env::var_os("BRISK_TEST_SECRET").is_some()}})
            }
            _ => panic!("Unexpected message"),
        };
        let reply = json!({"jsonrpc":"2.0","id":id,"result":result});
        if mode == "notice-glued" && message["method"] == "tools/call" {
            // One write, so the notice is read along with the reply.
            println!("{reply}\n{notice}");
        } else {
            println!("{reply}");
        }
        if mode == "notice-idle" && message["method"] == "tools/call" {
            std::thread::sleep(std::time::Duration::from_millis(10));
            println!("{notice}");
        }
        if mode == "crash-after-reply" && message["method"] == "tools/call" {
            std::process::exit(1);
        }
    }
    if mode == "slow-exit" {
        event("closing");
        std::thread::sleep(Duration::from_secs(8));
    }
    if mode == "flush-cache"
        && let Some(path) = std::env::var_os("NODE_COMPILE_CACHE")
    {
        std::thread::sleep(Duration::from_millis(300));
        fs::write(std::path::Path::new(&path).join("marker"), "complete").unwrap();
    }
    event("stop");
}
