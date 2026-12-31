use crate::catalog::{self, Access, Args, Kind, Tool};
use crate::timetravel::{self, Invocation, record_invocation};
use crate::workspace::{Permissions, Workspace, limited, text};
use crate::{
    Error, Reply, Result, VERSION,
    backends::{self, Backends},
    execute, protocol,
};
use serde_json::{Value, json};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

const GUIDE: &str = "Usage: bloody-tools [--root DIR] [--json] TOOL [ARGS]
       bloody-tools help [TOOL]                  Show parameters and examples
       bloody-tools tools [QUERY]                Search names, descriptions or equivalents such as rg, jq, tail
       bloody-tools call                         Read one JSON request from stdin
       bloody-tools rpc                          Read one JSON request per line
       bloody-tools mcp [--full]                 Start an MCP session on stdio
       bloody-tools --record DIR TOOL [ARGS]     Record calls outside the workspace
                    [--record-max-bytes N]       Limit a new store (minimum 512 bytes)
       bloody-tools replay COMMAND DIR           Inspect or retry calls (help replay)
       bloody-tools setup [--from FILE]          Print connection commands and optionally choose servers
       bloody-tools setup --inspect NAME         Show tools on a trusted server
       bloody-tools setup --pick NAME=TOOL,...   Write a new manifest and catalog [--out DIR]
       bloody-tools switch                       Move tool servers from Claude Code and Codex into Bloody Tools
       bloody-tools switch --undo                Put them back
       bloody-tools index MANIFEST CATALOG       Save approved backend schemas to a new file
       bloody-tools --catalog FILE tools         List native and indexed backend tools
       bloody-tools --catalog FILE NAME [JSON]   Call an indexed tool with a JSON object or --stdin
       bloody-tools browse URL                   Render a trusted page with Blood Browser
       bloody-tools --allow-browser mcp          Allow agents to browse trusted pages (unaudited)
       bloody-tools --browser FILE browse URL    Use a specific absolute browser path
       bloody-tools --firecrawl FILE scrape URL  Fetch a public page with a separate fcb executable
       bloody-tools --blood DIR csv FILE         Override the bundled data tools with an absolute directory

Workspace paths are relative to --root (default: current directory).
Use --allow-write, --allow-git or --allow-system to enable those tools in call, rpc or mcp.
Sessions reject catalogs and external programs inside the workspace unless --trust-workspace-programs is set without --allow-write.
Send {\"tool\":\"help\"} to call or rpc for enabled tools and {\"tool\":\"help\",\"args\":{\"name\":\"read\"}} for a schema.
Run bloody-tools help grep or bloody-tools help read for examples.";

#[derive(Default)]
struct Options {
    record: Option<PathBuf>,
    record_max_bytes: Option<u64>,
    root: Option<PathBuf>,
    catalog: Option<PathBuf>,
    browser: crate::blood::Browser,
    firecrawl: Option<PathBuf>,
    blood: Option<PathBuf>,
    json: bool,
    help: bool,
    full: bool,
    trust_workspace_programs: bool,
    permissions: Permissions,
    words: Vec<String>,
}

fn parse(args: Vec<String>, o: &mut Options) -> Result<()> {
    let mut it = args.into_iter();
    while let Some(s) = it.next() {
        let (name, inline) = match s.split_once('=') {
            Some((name, path)) => (name, Some(path)),
            None => (s.as_str(), None),
        };
        match s.as_str() {
            "--" => {
                o.words.push(s);
                o.words.extend(it);
                break;
            }
            "--json" => o.json = true,
            "--help" | "-h" => o.help = true,
            "--full" => o.full = true,
            "--trust-workspace-programs" => o.trust_workspace_programs = true,
            "--allow-write" => o.permissions.write = true,
            "--allow-git" => o.permissions.git = true,
            "--allow-system" => o.permissions.system = true,
            "--allow-browser" => o.browser.set(crate::blood::Browser::Bundled)?,
            _ if name == "--record-max-bytes" => {
                if o.record_max_bytes.is_some() {
                    return Err(Error::invalid("Repeated --record-max-bytes"));
                }
                o.record_max_bytes = Some(
                    inline
                        .map(str::to_owned)
                        .or_else(|| it.next())
                        .and_then(|s| s.parse().ok())
                        .filter(|&n| n >= 512)
                        .ok_or_else(|| Error::invalid("Expected --record-max-bytes N >= 512"))?,
                );
            }
            _ if o.words.first().is_some_and(|n| n == "replay")
                && matches!(
                    name,
                    "--set"
                        | "--unset"
                        | "--set-json"
                        | "--args"
                        | "--branch"
                        | "--name"
                        | "--externals"
                        | "--out"
                        | "--max-bytes"
                ) =>
            {
                o.words.push(name.to_owned());
                o.words
                    .extend(inline.map(str::to_owned).or_else(|| it.next()));
            }
            _ if matches!(
                (o.words.first().map(String::as_str), s.as_str()),
                (Some("csv"), "--value")
                    | (Some("markdown"), "--heading")
                    | (Some("fuzzy"), "--query")
            ) =>
            {
                o.words.push(s);
                o.words.extend(it.next());
            }
            _ if matches!(
                name,
                "--root" | "--catalog" | "--browser" | "--blood" | "--firecrawl" | "--record"
            ) =>
            {
                let path = inline
                    .map(str::to_owned)
                    .or_else(|| it.next())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::invalid(format!("Missing path for {name}")))?;
                if name == "--browser" {
                    o.browser.set(crate::blood::Browser::File(path.into()))?;
                    continue;
                }
                let slot = match name {
                    "--root" => &mut o.root,
                    "--record" => &mut o.record,
                    "--blood" => &mut o.blood,
                    "--firecrawl" => &mut o.firecrawl,
                    _ => &mut o.catalog,
                };
                if slot.is_some() {
                    return Err(Error::invalid(format!("Repeated {name}")));
                }
                *slot = Some(path.into());
            }
            _ => o.words.push(s),
        }
    }
    Ok(())
}

fn bind(tool: &Tool, words: &[String]) -> Result<Args> {
    let mut args = Args::default();
    let mut positional = 0;
    let mut literal = false;
    let mut stdin = false;
    let mut it = words.iter();
    while let Some(word) = it.next() {
        if !literal && word == "--" {
            literal = true;
            continue;
        }
        if !literal && word == "--stdin" && matches!(tool.name, "write" | "browse") && !stdin {
            stdin = true;
            continue;
        }
        let flag = if literal {
            None
        } else {
            match word.as_str() {
                "-i" => Some("ignore-case"),
                "-r" => Some("regex"),
                "-n" => Some("numbers"),
                other => other.strip_prefix("--"),
            }
        };
        let (key, value) = if let Some(flag) = flag {
            let (key, inline) = match flag.split_once('=') {
                Some((k, v)) => (k, Some(v)),
                None => (flag, None),
            };
            let key = key.replace('-', "_");
            let field = tool.field(&key).ok_or_else(|| {
                Error::invalid(format!(
                    "Unknown option --{flag:.80}. Run bloody-tools help {}",
                    tool.name
                ))
            })?;
            let value = if matches!(field.kind, Kind::Flag) {
                if inline.is_some() {
                    return Err(Error::invalid(format!("--{key} takes no value")));
                }
                true.into()
            } else {
                let raw = inline
                    .or_else(|| it.next().map(String::as_str))
                    .ok_or_else(|| Error::invalid(format!("Missing value for --{key}")))?;
                match field.kind {
                    Kind::Number(..) => raw
                        .parse::<u64>()
                        .map(Value::from)
                        .map_err(|_| Error::invalid(format!("--{key} takes an integer")))?,
                    _ => Value::from(raw),
                }
            };
            (key, value)
        } else {
            while positional < tool.positional && args.has(tool.fields[positional].name) {
                positional += 1
            }
            if positional >= tool.positional {
                return Err(Error::invalid(format!(
                    "Unexpected argument. Run bloody-tools help {}",
                    tool.name
                )));
            }
            let key = tool.fields[positional].name;
            positional += 1;
            (key.into(), word.as_str().into())
        };
        if args.0.insert(key.clone(), value).is_some() {
            return Err(Error::invalid(format!("Repeated argument {key}")));
        }
    }
    if stdin {
        let (field, max) = if tool.name == "browse" {
            ("html", crate::browser::MAX_HTML)
        } else {
            ("content", 2 * 1024 * 1024)
        };
        if args.has(field) {
            return Err(Error::invalid(format!("Use {field} or --stdin once")));
        }
        let content = limited(io::stdin().lock(), max)?;
        args.0.insert(field.into(), text(&content)?.into());
    }
    Ok(args)
}

fn example(tool: &Tool) -> String {
    let mut out = if tool.access == Access::Firecrawl {
        format!("bloody-tools --firecrawl FILE {}", tool.name)
    } else {
        format!("bloody-tools {}", tool.name)
    };
    let args = tool.example();
    for (index, field) in tool.fields.iter().enumerate() {
        let Some(value) = args.get(field.name) else {
            continue;
        };
        if index >= tool.positional {
            out.push_str(" --");
            out.push_str(&field.name.replace('_', "-"));
        }
        if value.is_boolean() {
            continue;
        }
        out.push(' ');
        match value.as_str() {
            Some(s) if !s.contains([' ', '*', '?']) => out.push_str(s),
            _ => out.push_str(&value.to_string()),
        }
    }
    out
}

fn help(
    o: &Options,
    name: Option<&str>,
    query: &str,
    backends: &Backends,
    w: &mut impl Write,
) -> Result<()> {
    if let Some(name) = name {
        if let Some(t) = backends.describe(name) {
            if o.json {
                writeln!(w, "{t}")?
            } else {
                writeln!(w, "{t:#}")?
            }
            return Ok(());
        }
        let t = catalog::lookup(name)?;
        if o.json {
            writeln!(
                w,
                "{}",
                json!({"name":t.name,"description":t.about,"usage":t.usage(),
                "inputSchema":t.schema(),"example":example(t),"server_flag":t.access.flag()})
            )?;
        } else {
            writeln!(w, "{}\n{}\n", t.usage(), t.about)?;
            for f in t.fields {
                let arg = format!("--{}", f.name.replace('_', "-"));
                writeln!(w, "  {arg:16} {}", f.hint)?;
            }
            match t.access {
                Access::Read => (),
                Access::Blood => writeln!(w, "\nUses bundled tools or --blood DIR.")?,
                Access::Firecrawl => writeln!(
                    w,
                    "\nRequires --firecrawl FILE at startup. Use the absolute path to a trusted fcb executable."
                )?,
                Access::Browser => writeln!(
                    w,
                    "\nSessions require --allow-browser or --browser FILE. Trusted pages only."
                )?,
                access => writeln!(w, "\nSession flag: {}", access.flag())?,
            }
            writeln!(w, "\nExample: {}", example(t))?;
        }
    } else {
        let query = query.trim();
        let rows = crate::discovery::Index::new(backends, |_| true, true).search(query);
        if o.json {
            let result = if query.is_empty() {
                Value::Array(rows)
            } else {
                crate::discovery::matches_json(rows)
            };
            writeln!(w, "{result}")?;
        } else {
            if query.is_empty() {
                writeln!(w, "bloody-tools {VERSION}\n{GUIDE}\n")?;
            } else {
                writeln!(w, "Closest matches")?;
            }
            if rows.is_empty() {
                writeln!(
                    w,
                    "No matching tools. Run bloody-tools tools to list all tools."
                )?;
            }
            for row in rows {
                let width = if row.get("usage").is_some() { 10 } else { 28 };
                writeln!(
                    w,
                    "  {:width$} {}",
                    row["name"].as_str().unwrap(),
                    row["description"].as_str().unwrap()
                )?;
            }
        }
    }
    Ok(())
}

fn render_hit(w: &mut impl Write, v: &Value) -> Result<()> {
    let path = v["path"].as_str().unwrap_or("");
    let n = v["line"].as_u64().unwrap_or_default();
    if let Some(lines) = v["before"].as_array() {
        for (i, s) in lines.iter().enumerate() {
            writeln!(
                w,
                "{path}-{}-{}",
                n - lines.len() as u64 + i as u64,
                s.as_str().unwrap_or("")
            )?;
        }
    }
    writeln!(
        w,
        "{path}:{n}:{}:{}",
        v["column"],
        v["text"].as_str().unwrap_or("")
    )?;
    if let Some(lines) = v["after"].as_array() {
        for (i, s) in lines.iter().enumerate() {
            writeln!(
                w,
                "{path}-{}-{}",
                n + 1 + i as u64,
                s.as_str().unwrap_or("")
            )?;
        }
    }
    Ok(())
}

fn render(name: &str, a: &Args, r: &Reply, w: &mut impl Write) -> Result<()> {
    let v = &r.data;
    match name {
        "csv" | "sort" if v.is_string() => write!(w, "{}", v.as_str().unwrap())?,
        "scrape" => {
            let status = &v["metadata"]["statusCode"];
            if v["blocked"] == true {
                eprintln!("bloody-tools: the site blocked the request (HTTP {status})");
            } else {
                if status.as_u64().is_some_and(|code| code >= 400) {
                    eprintln!("bloody-tools: the site returned HTTP {status}");
                }
                if let Some(warning) = v["warning"].as_str() {
                    eprintln!("bloody-tools: scrape warning: {warning:?}");
                }
            }
            write!(w, "{}", v["markdown"].as_str().unwrap())?;
        }
        "browse" if v["content"].is_string() => {
            let content = v["content"].as_str().unwrap();
            write!(w, "{content}")?;
            if !content.ends_with('\n') {
                writeln!(w)?;
            }
        }
        "markdown" if v.is_object() => write!(w, "{}", v["text"].as_str().unwrap())?,
        "read" | "git" => {
            let s = v["text"].as_str().unwrap_or("");
            if a.flag("numbers") {
                let start = a.num("start", 1);
                for (i, line) in s.lines().enumerate() {
                    writeln!(w, "{}\t{line}", start + i)?
                }
            } else {
                write!(w, "{s}")?
            }
        }
        "grep" | "ls" | "find" | "fuzzy" | "jsonl" if v.is_array() => {
            for row in v.as_array().unwrap() {
                if name == "grep" {
                    render_hit(w, row)?
                } else if (name != "jsonl" || a.flag("raw"))
                    && let Some(s) = row.as_str()
                {
                    writeln!(w, "{s}")?
                } else {
                    writeln!(w, "{row}")?
                }
            }
        }
        "edit" | "write" | "diff" => {
            if name != "diff" {
                let state = if v["applied"] == true {
                    "applied"
                } else if v["changed"] == false {
                    "unchanged"
                } else {
                    "preview"
                };
                writeln!(w, "{state}  {}  {} bytes", a.path(), v["bytes"])?;
                if let Some(s) = v["before"].as_str() {
                    writeln!(w, "before  {s}")?
                }
                if let Some(s) = v["after"].as_str() {
                    writeln!(w, "after   {s}")?
                }
            }
            write!(w, "{}", v["diff"].as_str().unwrap_or(""))?;
        }
        "json" | "yaml" if a.flag("pretty") => writeln!(w, "{v:#}")?,
        _ if (name == "hash" || a.flag("raw")) && v.is_string() => {
            writeln!(w, "{}", v.as_str().unwrap())?
        }
        _ => {
            writeln!(w, "{v}")?;
            if name == "csv" && !a.has("action") {
                eprintln!(
                    "Use --action rows to print rows, or --action stats --column NAME for column statistics."
                );
            }
        }
    }
    if r.truncated {
        if let Some(skip) = r.next {
            eprintln!("bloody-tools: truncated. Continue with --skip {skip}")
        } else if let Some(n) = r.data["next_offset"].as_u64() {
            eprintln!("bloody-tools: truncated. Continue with --offset {n}")
        } else {
            eprintln!("bloody-tools: output truncated")
        }
    }
    if r.skipped > 0 {
        if name == "top" {
            eprintln!("bloody-tools: could not inspect {} processes", r.skipped)
        } else {
            eprintln!(
                "bloody-tools: skipped {} inaccessible, binary, oversized, or unsupported entries",
                r.skipped
            )
        }
    }
    Ok(())
}

fn dispatch(o: &Options, w: &mut impl Write) -> Result<u8> {
    let name = o.words.first().map(String::as_str).unwrap_or("help");
    let words = o.words.get(1..).unwrap_or_default();
    if o.record_max_bytes.is_some() && o.record.is_none() {
        return Err(Error::invalid("--record-max-bytes requires --record"));
    }
    if o.record.is_some() && matches!(name, "setup" | "switch" | "index" | "replay") {
        return Err(Error::invalid(format!(
            "bloody-tools {name} does not use --record"
        )));
    }
    if matches!(name, "--version" | "-V" | "version") {
        if o.json {
            writeln!(w, "{}", json!({"name":"bloody-tools","version":VERSION}))?
        } else {
            writeln!(w, "bloody-tools {VERSION}")?
        }
        return Ok(0);
    }
    if matches!(name, "switch" | "setup") && !o.help && o.firecrawl.is_some() {
        return Err(Error::invalid(format!(
            "bloody-tools {name} does not use --firecrawl"
        )));
    }
    if name == "switch" && !o.help {
        let unsupported = [
            (o.catalog.is_some(), "--catalog"),
            (o.permissions.write, "--allow-write"),
            (o.permissions.git, "--allow-git"),
            (o.permissions.system, "--allow-system"),
            (o.blood.is_some(), "--blood"),
            (
                matches!(o.browser, crate::blood::Browser::Bundled),
                "--allow-browser",
            ),
            (
                matches!(o.browser, crate::blood::Browser::File(_)),
                "--browser",
            ),
            (o.trust_workspace_programs, "--trust-workspace-programs"),
        ];
        if let Some((_, flag)) = unsupported.iter().find(|(set, _)| *set) {
            return Err(Error::invalid(format!(
                "bloody-tools switch does not use {flag}"
            )));
        }
    }
    let backends = Backends::load(o.catalog.as_deref())?;
    if (name == "replay" && (o.help || words.first().is_some_and(|s| s == "help")))
        || (name == "help" && words.first().is_some_and(|s| s == "replay"))
    {
        return timetravel::help(o.json, w);
    }
    if (name == "setup" && o.help)
        || (name == "help" && words.first().is_some_and(|s| s == "setup"))
    {
        return backends::setup::help(o.json, w);
    }
    if (name == "switch" && o.help)
        || (name == "help" && words.first().is_some_and(|s| s == "switch"))
    {
        return backends::setup::switch::help(o.json, w);
    }
    if o.help || matches!(name, "help" | "tools") {
        let target = match name {
            "tools" => None,
            "help" => words.first().map(String::as_str),
            _ => Some(name),
        };
        let query = if name == "tools" {
            match words {
                [first, rest @ ..] if first == "--" => rest.join(" "),
                _ => words.join(" "),
            }
        } else {
            String::new()
        };
        help(o, target, &query, &backends, w)?;
        return Ok(0);
    }
    let session = matches!(name, "rpc" | "mcp" | "call");
    if o.full && name != "mcp" {
        return Err(Error::invalid("--full is for mcp only"));
    }
    if o.trust_workspace_programs && !session {
        return Err(Error::invalid(
            "--trust-workspace-programs is for call, rpc or mcp",
        ));
    }
    if o.trust_workspace_programs && o.permissions.write {
        return Err(Error::invalid(
            "Use --trust-workspace-programs without --allow-write",
        ));
    }
    let mut permissions = o.permissions;
    permissions.trust_workspace_programs = o.trust_workspace_programs;
    permissions.direct = !session && name != "replay";
    let root = o.root.as_deref().unwrap_or(std::path::Path::new("."));
    let mut ws = Workspace::new(
        root,
        permissions,
        backends,
        if name == "browse" && matches!(o.browser, crate::blood::Browser::Off) {
            &crate::blood::Browser::Bundled
        } else {
            &o.browser
        },
        o.blood.as_deref(),
        o.firecrawl.as_deref(),
    )?;
    if name == "replay" {
        if o.blood.is_none() {
            ws.blood.clear();
        }
        let result = timetravel::run(&mut ws, words)?;
        if o.json {
            writeln!(w, "{}", Reply::new(result).wire())?
        } else {
            timetravel::render(&words[0], &result, w)?
        }
        return Ok(0);
    }
    if let Some(dir) = &o.record {
        ws.recorder = Some(Box::new(
            timetravel::Recorder::start(&ws, dir, o.record_max_bytes)?.into(),
        ));
    }
    if name == "switch" {
        return backends::setup::switch::run(words, &ws.root, o.json, w);
    }
    if name == "setup" {
        if o.catalog.is_some() {
            return Err(Error::invalid("bloody-tools setup does not use --catalog"));
        }
        let connection = backends::setup::Connection {
            root: o.root.as_ref().map(|_| ws.root.as_path()),
            blood: o.blood.as_deref(),
            browser: &o.browser,
        };
        return backends::setup::run(words, &ws.root, connection, o.json, w);
    }
    if name == "index" {
        if words.len() != 2 || o.catalog.is_some() {
            return Err(Error::invalid("Use bloody-tools index MANIFEST CATALOG"));
        }
        let indexed = backends::index(words[0].as_ref(), words[1].as_ref(), &ws.root)?;
        if o.json {
            writeln!(w, "{}", json!({"ok":true,"indexed":indexed}))?
        } else {
            writeln!(w, "Indexed {indexed} tools in {}", words[1])?
        }
        return Ok(0);
    }
    if ws.backends.has(name) {
        let args = (|| {
            let data = match words {
                [] => b"{}".to_vec(),
                [arg] if arg == "--stdin" => limited(io::stdin().lock(), crate::MAX_FRAME)?,
                [arg] => arg.as_bytes().to_vec(),
                _ => return Err(Error::invalid("Pass a single JSON object or --stdin")),
            };
            let Value::Object(args) = crate::document::parse(crate::without_bom(&data))? else {
                return Err(Error::invalid("Expected a JSON arguments object"));
            };
            Ok(args)
        })();
        let result = record_invocation(
            &ws,
            args,
            |args| {
                Invocation::new(
                    "cli",
                    name,
                    args.as_ref()
                        .map_or_else(|_| json!(words), |a| Value::Object(a.clone())),
                )
            },
            |args| ws.backends.call(&ws.root, name, args?),
            Clone::clone,
        )?;
        let failed = result["isError"] == true;
        if o.json {
            writeln!(w, "{}", backends::as_rpc(result))?
        } else if let Some(content) = result["content"].as_array()
            && content
                .iter()
                .all(|c| c["type"] == "text" && c["text"].is_string())
        {
            for part in content {
                writeln!(w, "{}", part["text"].as_str().unwrap())?
            }
        } else {
            writeln!(w, "{result}")?
        }
        return Ok(if failed { 2 } else { 0 });
    }
    if session {
        if !words.is_empty() {
            return Err(Error::invalid("Session modes take requests from stdin"));
        }
        if let Some(path) = &o.catalog
            && (permissions.write || !permissions.trust_workspace_programs)
        {
            ws.backends
                .check_launch_roots(&ws.root, path, permissions.write)?;
        }
        return protocol::serve(
            name,
            &ws,
            &protocol::BloodyTools { full: o.full },
            io::stdin().lock(),
            w,
        );
    }
    let bound = catalog::lookup(name).and_then(|tool| Ok((tool, bind(tool, words)?)));
    let (args, r) = record_invocation(
        &ws,
        bound,
        |bound| {
            Invocation::new(
                "cli",
                name,
                bound
                    .as_ref()
                    .map_or_else(|_| json!(words), |(_, a)| Value::Object(a.0.clone())),
            )
        },
        |bound| {
            let (tool, args) = bound?;
            let r = execute(&ws, tool, &args)?;
            Ok((args, r))
        },
        |(_, r)| r.clone().wire(),
    )?;
    let empty =
        matches!(name, "grep" | "find" | "fuzzy") && r.data.as_array().is_some_and(Vec::is_empty);
    if o.json {
        writeln!(w, "{}", r.wire())?
    } else {
        render(name, &args, &r, w)?
    }
    Ok(u8::from(empty && !o.json))
}

pub fn main() -> ExitCode {
    let mut opts = Options::default();
    let mut out = io::BufWriter::new(io::stdout().lock());
    let args: Result<Vec<_>> = std::env::args_os()
        .skip(1)
        .map(|x| {
            x.into_string()
                .map_err(|_| Error::invalid("Use UTF-8 arguments"))
        })
        .collect();
    let result = args.and_then(|v| {
        if v.is_empty() {
            let command = backends::setup::shell_command()?;
            writeln!(
                out,
                "Bloody Tools {VERSION} helps you and your agent search files and work with data.
Blood inside. Rust outside.

List files, connect your agent, or see all commands.
{command} ls
{command} setup
{command} help"
            )?;
            return Ok(0);
        }
        parse(v, &mut opts)?;
        dispatch(&opts, &mut out)
    });
    let code = match result {
        Ok(n) => n,
        Err(e) => {
            let code = match e.code {
                "conflict" | "precondition" | "ambiguous" => 3,
                "denied" => 4,
                _ => 2,
            };
            if opts.json || opts.words.first().is_some_and(|s| s == "call") {
                let _ = writeln!(out, "{}", e.wire());
            } else {
                let _ = out.flush();
                eprintln!("bloody-tools: {}: {}", e.code, e.message)
            }
            code
        }
    };
    match out.flush() {
        Ok(()) => ExitCode::from(code),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(_) => ExitCode::from(2),
    }
}
