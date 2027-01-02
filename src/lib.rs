mod backends;
mod blood;
mod browser;
mod catalog;
mod change;
mod child;
mod cli;
mod data;
mod discovery;
mod document;
mod external;
mod files;
mod firecrawl;
mod git;
mod health;
pub mod plan;
mod protocol;
mod search;
mod workspace;

use catalog::{Args, Tool};
use serde_json::{Value, json};
use std::io;
use workspace::Workspace;

pub use cli::main;

type Result<T> = std::result::Result<T, Error>;
type Run = fn(&Workspace, &Args) -> Result<Reply>;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_FRAME: usize = 1024 * 1024;
const MAX_TEXT: usize = 128 * 1024;
const DEFAULT_BYTES: usize = 32 * 1024;
const MAX_LINE: usize = 256 * 1024;

fn without_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)
}

#[derive(Debug)]
pub struct Error {
    pub code: &'static str,
    pub message: String,
    outcome_unknown: bool,
}

impl Error {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            outcome_unknown: false,
        }
    }
    fn invalid(message: impl Into<String>) -> Self {
        Self::new("invalid_argument", message)
    }
    fn limit(message: impl Into<String>) -> Self {
        Self::new("limit", message)
    }
    fn denied(message: impl Into<String>) -> Self {
        Self::new("denied", message)
    }
    fn mark_outcome_unknown(mut self) -> Self {
        self.outcome_unknown = true;
        self
    }
    fn uncertain(mut self) -> Self {
        self.message
            .push_str(" The outcome is unknown. Verify it before retrying.");
        self.mark_outcome_unknown()
    }
    fn wire(self) -> Value {
        let mut value = json!({"ok":false,"error":{"code":self.code,"message":self.message}});
        if self.outcome_unknown {
            value["error"]["outcome_unknown"] = true.into()
        }
        value
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
            if matches!(
                e.raw_os_error().map(|code| code as u32),
                Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
            ) {
                return Self::new("conflict", e.to_string());
            }
        }
        let code = match e.kind() {
            io::ErrorKind::NotFound => "not_found",
            io::ErrorKind::PermissionDenied => "denied",
            io::ErrorKind::AlreadyExists => "conflict",
            _ => "io",
        };
        Self::new(code, e.to_string())
    }
}

struct Reply {
    data: Value,
    truncated: bool,
    skipped: usize,
    next: Option<usize>,
}

impl Reply {
    fn new(data: impl Into<Value>) -> Self {
        Self {
            data: data.into(),
            truncated: false,
            skipped: 0,
            next: None,
        }
    }

    fn wire(self) -> Value {
        let mut v = json!({"ok":true,"truncated":self.truncated});
        v["data"] = self.data;
        if self.skipped > 0 {
            v["skipped"] = self.skipped.into()
        }
        if let Some(next) = self.next {
            v["next"] = next.into()
        }
        v
    }
}

struct Page {
    items: Vec<Value>,
    remaining: usize,
    limit: usize,
    skip: usize,
    offset: usize,
    full: bool,
}

impl Page {
    fn new(args: &Args) -> Self {
        let skip = args.num("skip", 0);
        Self {
            items: vec![],
            remaining: args.bytes(),
            limit: args.num("limit", 50),
            skip,
            offset: skip,
            full: false,
        }
    }
    fn add(&mut self, value: Value) -> Result<bool> {
        if self.skip > 0 {
            self.skip -= 1;
            return Ok(true);
        }
        if self.items.len() == self.limit {
            self.full = true;
            return Ok(false);
        }
        let size = encoded_len(&value) + 1;
        if size > self.remaining {
            if self.items.is_empty() {
                return Err(Error::limit(
                    "One result exceeds the byte budget. Increase bytes or narrow the selection.",
                ));
            }
            self.full = true;
            return Ok(false);
        }
        self.remaining -= size;
        self.items.push(value);
        Ok(true)
    }
    fn finish(self) -> Reply {
        let next = self.full.then_some(self.offset + self.items.len());
        Reply {
            data: Value::Array(self.items),
            truncated: self.full,
            skipped: 0,
            next,
        }
    }
}

fn encoded_len(v: &(impl serde::Serialize + ?Sized)) -> usize {
    struct Count(usize);
    impl io::Write for Count {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.0 += b.len();
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let mut c = Count(0);
    serde_json::to_writer(&mut c, v).expect("JSON values serialize");
    c.0
}

fn execute(ws: &Workspace, tool: &Tool, args: &Args) -> Result<Reply> {
    ws.check(tool)?;
    tool.validate(args)?;
    (tool.run)(ws, args)
}
