use crate::{
    Args, Error, MAX_FRAME, Reply, Result, Workspace, browser,
    child::{Captured, Managed},
    document, encoded_len, external,
};
use serde::{Deserialize, Serialize, de::IgnoredAny};
use std::process::Command;
use std::time::{Duration, Instant};

const MAX_OUTPUT: usize = MAX_FRAME - 4096;

#[derive(Deserialize)]
struct Response {
    success: bool,
    error: Option<IgnoredAny>,
    warning: Option<String>,
    data: Page,
}

#[derive(Deserialize, Serialize)]
struct Page {
    source: String,
    markdown: String,
    #[serde(default)]
    links: Vec<String>,
    #[serde(default)]
    blocked: bool,
    metadata: Metadata,
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
    #[serde(skip_serializing)]
    error: Option<IgnoredAny>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Metadata {
    url: String,
    #[serde(rename = "sourceURL")]
    source_url: String,
    status_code: u16,
    title: Option<String>,
    content_type: Option<String>,
    engine: String,
    credits_used: u64,
}

fn page(body: &[u8], bytes: usize) -> Result<Reply> {
    let invalid = || {
        Error::new(
            "firecrawl",
            "Expected a successful local Firecrawl Blood response",
        )
    };
    document::check_complexity(body).map_err(|e| if e.code == "limit" { e } else { invalid() })?;
    let text = std::str::from_utf8(body).map_err(|_| invalid())?;
    let response: Response = serde_json::from_str(text).map_err(|_| invalid())?;
    let mut data = response.data;
    if !response.success
        || response.error.is_some()
        || data.error.is_some()
        || data.source != "local"
        || !matches!(
            data.metadata.engine.as_str(),
            "local-fetch" | "local-pdf" | "local-document"
        )
        || data.metadata.credits_used != 0
        || !(100..=599).contains(&data.metadata.status_code)
        || data.metadata.url.is_empty()
        || data.metadata.source_url.is_empty()
    {
        return Err(invalid());
    }
    data.warning = data.warning.or(response.warning);
    let truncated = data.markdown.len() > bytes;
    if truncated {
        data.markdown
            .truncate(data.markdown.floor_char_boundary(bytes));
    }
    let value = serde_json::to_value(data).map_err(|_| invalid())?;
    if encoded_len(&value) > MAX_OUTPUT {
        return Err(Error::limit("Scraped page exceeds the response budget"));
    }
    let mut reply = Reply::new(value);
    reply.truncated = truncated;
    Ok(reply)
}

fn failure(body: &[u8]) -> Error {
    let fallback = || Error::new("firecrawl", "Firecrawl Blood failed.");
    let Ok(reply) = document::parse(body) else {
        return fallback();
    };
    if reply["success"] != false {
        return fallback();
    }
    match reply["code"].as_str() {
        Some("BLOCKED_TARGET") => Error::denied("Firecrawl Blood refused a non-public destination"),
        Some("SCRAPE_TIMEOUT") => Error::new("timeout", "Firecrawl Blood timed out").uncertain(),
        Some("RESPONSE_TOO_LARGE" | "PAYLOAD_TOO_LARGE") => {
            Error::limit("Page exceeds Firecrawl Blood's size limit")
        }
        Some("UNSUPPORTED_CONTENT_TYPE") => {
            Error::new("firecrawl", "Unsupported page content type")
        }
        Some("DOCUMENT_PARSE_FAILED") => Error::new("firecrawl", "Could not read the document"),
        _ => fallback(),
    }
}

pub(crate) fn run(ws: &Workspace, args: &Args) -> Result<Reply> {
    let program = ws
        .firecrawl
        .as_deref()
        .ok_or_else(|| Error::denied("Use --firecrawl FILE at startup"))?;
    let url = args.text("url");
    browser::validate_url(url)?;
    let timeout = args.num("timeout_ms", 10000);
    let mut cmd = Command::new(program);
    cmd.args(["scrape", url, "--public-only", "--timeout"])
        .arg(timeout.to_string())
        .args(["--concurrency", "1", "--format", "markdown,links"]);
    let scratch = external::isolate(&mut cmd, "brisk-scrape-")?;
    ws.permissions.web_sandbox.apply(&mut cmd, scratch.path())?;
    cmd.env("FIRECRAWL_CLOUD", "off");
    ws.backends.disconnect_if_exclusive();
    let deadline = Instant::now() + Duration::from_millis(timeout as u64 + 1000);
    match Managed::capture(cmd, None, MAX_OUTPUT, deadline, || {
        Error::new("timeout", "Firecrawl Blood exceeded its process deadline.").uncertain()
    })? {
        Captured::Truncated(_) => Err(Error::limit("Scraped page exceeds the response budget")),
        Captured::Complete(status, body) if status.success() => page(&body, args.bytes()),
        Captured::Complete(_, body) => Err(failure(&body)),
    }
}

#[cfg(test)]
mod tests {
    use super::{failure, page};
    use serde_json::json;

    #[test]
    fn reports_known_failures_without_echoing_upstream_diagnostics() {
        for (code, expected) in [
            ("BLOCKED_TARGET", "denied"),
            ("SCRAPE_TIMEOUT", "timeout"),
            ("RESPONSE_TOO_LARGE", "limit"),
            ("PAYLOAD_TOO_LARGE", "limit"),
            ("DOCUMENT_PARSE_FAILED", "firecrawl"),
            ("UNSUPPORTED_CONTENT_TYPE", "firecrawl"),
            ("UNRECOGNIZED", "firecrawl"),
        ] {
            let body = json!({"success":false,"code":code,"error":"private diagnostics"});
            let err = failure(body.to_string().as_bytes());
            assert_eq!(err.code, expected);
            assert_eq!(err.outcome_unknown, code == "SCRAPE_TIMEOUT");
            assert!(!err.message.contains("private diagnostics"));
        }
    }

    #[test]
    fn local_text_and_documents_can_omit_links() {
        let url = "https://example.org/document";
        for engine in ["local-fetch", "local-pdf", "local-document"] {
            let body = json!({"success":true,"data":{
                "source":"local","markdown":"Document text",
                "metadata":{"url":url,"sourceURL":url,"statusCode":200,
                    "engine":engine,"creditsUsed":0}
            }});
            let reply = page(body.to_string().as_bytes(), 1024).unwrap();
            assert_eq!(reply.data["markdown"], "Document text");
            assert_eq!(reply.data["links"], json!([]));
            assert_eq!(reply.data["metadata"]["engine"], engine);
        }
    }

    #[test]
    fn blocked_status_and_warnings_come_from_firecrawl_not_html_meta_tags() {
        let url = "https://example.org/";
        let body = json!({"success":true,"data":{
            "source":"local","markdown":"","links":[],"blocked":true,
            "warning":"This site did not serve the page.",
            "metadata":{"url":url,"sourceURL":url,"statusCode":403,
                "engine":"local-fetch","creditsUsed":0,"warning":["meta","tags"]}
        }});
        let reply = page(body.to_string().as_bytes(), 1024).unwrap();
        assert_eq!(reply.data["blocked"], true);
        assert_eq!(reply.data["warning"], "This site did not serve the page.");
        assert!(reply.data["metadata"].get("warning").is_none());
    }

    #[test]
    fn only_local_successes_with_complete_page_data_are_accepted() {
        let url = "https://example.org/";
        let good = json!({"success":true,"data":{
            "source":"local","markdown":"hello","links":[url],
            "metadata":{"url":url,"sourceURL":url,"statusCode":200,
                        "engine":"local-fetch","creditsUsed":0}
        }});
        assert!(page(good.to_string().as_bytes(), 5).is_ok());
        let mut malformed = good.to_string().into_bytes();
        malformed.splice(1..1, b"\"unused\":\"\xff\",".iter().copied());
        assert!(page(&malformed, 5).is_err());
        for (pointer, value) in [
            ("/success", json!(false)),
            ("/data/source", json!("cloud")),
            ("/data/links", json!(null)),
            ("/data/links", json!([false])),
            ("/data/markdown", json!(null)),
            ("/data/metadata/engine", json!("cloud")),
            ("/data/metadata/engine", json!("local-unknown")),
            ("/data/metadata/creditsUsed", json!(1)),
            ("/data/metadata/statusCode", json!("200")),
            ("/data/metadata", json!({})),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(pointer).unwrap() = value;
            assert!(page(bad.to_string().as_bytes(), 5).is_err(), "{pointer}");
        }
    }
}
