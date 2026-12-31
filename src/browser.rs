use crate::{
    Args, Error, MAX_FRAME, Reply, Result, Workspace,
    child::{Captured, Managed},
    document, encoded_len,
};
use serde_json::Value;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

pub(crate) const MAX_HTML: usize = 12 * 1024;
const MAX_OUTPUT: usize = MAX_FRAME - 4096;

pub(crate) fn validate_url(url: &str) -> Result<()> {
    let invalid = || Error::invalid("Use a trusted http:// or https:// URL without credentials");
    if url.len() > 4096
        || url.contains('\\')
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid());
    }
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(invalid)?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let port = if let Some(address) = authority.strip_prefix('[') {
        let (ip, tail) = address.split_once(']').ok_or_else(invalid)?;
        ip.parse::<std::net::Ipv6Addr>().map_err(|_| invalid())?;
        if tail.is_empty() {
            None
        } else {
            Some(tail.strip_prefix(':').ok_or_else(invalid)?)
        }
    } else {
        let (host, port) = authority
            .split_once(':')
            .map_or((authority, None), |(h, p)| (h, Some(p)));
        if host.is_empty()
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
        {
            return Err(invalid());
        }
        port
    };
    if let Some(port) = port
        && (!port.bytes().all(|b| b.is_ascii_digit()) || !matches!(port.parse::<u16>(), Ok(1..)))
    {
        return Err(invalid());
    }
    Ok(())
}

fn command(program: &Path, args: &Args, format: &str, timeout: usize) -> Result<Command> {
    let mut cmd = Command::new(program);
    cmd.args([format, "--json", "--concurrency=1"])
        .arg(format!("--timeout={timeout}"));
    if args.flag("no_js") {
        cmd.arg("--no-js");
    }
    if format == "screenshot" {
        cmd.args(["--width=960", "--height=540"]);
    }
    if !matches!(format, "text" | "markdown" | "html") && args.has("selector") {
        return Err(Error::invalid("selector supports text, markdown and html"));
    }
    for (name, flag) in [("selector", "selector"), ("wait_for", "wait-for")] {
        if let Some(value) = args.get(name) {
            if value.trim().is_empty() || value.len() > 512 || value.chars().any(char::is_control) {
                return Err(Error::invalid(
                    "Use a single-line CSS selector of 1 to 512 bytes",
                ));
            }
            cmd.arg(format!("--{flag}={value}"));
        }
    }
    match (args.get("url"), args.get("html")) {
        (Some(url), None) => {
            validate_url(url)?;
            cmd.arg(url);
        }
        (None, Some(html)) => {
            if html.trim().is_empty() || html.contains('\0') || html.len() > MAX_HTML {
                return Err(Error::invalid(
                    "Use 1 to 12288 bytes of nonempty HTML without NUL",
                ));
            }
            cmd.arg(format!("--html={html}"));
        }
        _ => return Err(Error::invalid("Provide exactly one of url or html")),
    }
    Ok(cmd)
}

fn failed(status: std::process::ExitStatus, body: &[u8]) -> Error {
    if status.code() == Some(5) {
        return Error::new("timeout", "Blood Browser reached the page timeout.").uncertain();
    }
    if status.code() == Some(6)
        && document::parse(body).is_ok_and(|v| v["error"]["code"] == "no_such_element")
    {
        return Error::new("no_such_element", "No element matched the page selector");
    }
    Error::new(
        "browser",
        format!("Blood Browser failed ({status}). Check the page, platform and engine version."),
    )
}

fn page(body: &[u8], format: &str, bytes: usize) -> Result<Reply> {
    let invalid = || Error::new("browser", "Invalid Blood Browser response");
    let mut page =
        document::parse(body).map_err(|e| if e.code == "limit" { e } else { invalid() })?;
    if !page["url"].is_string() || !page["status"].is_u64() || page.get("error").is_some() {
        return Err(invalid());
    }
    let mut truncated = false;
    match format {
        "text" | "markdown" | "html" => {
            let Value::String(content) = &mut page["content"] else {
                return Err(invalid());
            };
            if content.len() > bytes {
                content.truncate(content.floor_char_boundary(bytes));
                truncated = true;
            }
        }
        "links" if page["data"].is_array() => (),
        "metadata" if page["data"].is_object() => (),
        "screenshot"
            if page["content_type"] == "image/png"
                && page["width"] == 960
                && page["height"] == 540
                && page["base64"].as_str().is_some_and(|data| {
                    data.starts_with("iVBORw0KGgoAAAANSUhEUg") && data.len().is_multiple_of(4)
                }) => {}
        _ => return Err(invalid()),
    }
    if format != "screenshot" && page.get("base64").is_some() {
        return Err(invalid());
    }
    if encoded_len(&page) > MAX_OUTPUT {
        return Err(Error::limit(
            "Page exceeds the response budget. Narrow the selection",
        ));
    }
    let mut reply = Reply::new(page);
    reply.truncated = truncated;
    Ok(reply)
}

pub(crate) fn run(ws: &Workspace, args: &Args) -> Result<Reply> {
    let program = ws
        .browser
        .as_deref()
        .ok_or_else(|| Error::denied("Use --browser FILE at startup"))?;
    let format = args.get("format").unwrap_or("text");
    if args.has("bytes") && !matches!(format, "text" | "markdown" | "html") {
        return Err(Error::invalid(
            "bytes applies to text, markdown and html only",
        ));
    }
    let timeout = args.num("timeout_ms", 5000);
    let mut cmd = command(program, args, format, timeout)?;
    let scratch = crate::external::isolate(&mut cmd, "brisk-page-")?;
    ws.permissions.web_sandbox.apply(&mut cmd, scratch.path())?;
    ws.backends.disconnect_if_exclusive();
    let deadline = Instant::now() + Duration::from_millis(timeout as u64 + 1000);
    match Managed::capture(cmd, None, MAX_OUTPUT, deadline, || {
        Error::new("timeout", "Blood Browser exceeded its process deadline.").uncertain()
    })? {
        Captured::Truncated(_) => Err(Error::limit(
            "Page exceeds the response budget. Narrow the selection",
        )),
        Captured::Complete(status, body) if status.success() => page(&body, format, args.bytes()),
        Captured::Complete(status, body) => Err(failed(status, &body)),
    }
}
