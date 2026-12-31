use crate::{
    Args, Error, Reply, Result, Workspace,
    workspace::{regular, text},
};
use memchr::{memchr_iter, memrchr_iter};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{BufRead, Read, Seek, SeekFrom};

pub(crate) fn stat(ws: &Workspace, a: &Args) -> Result<Reply> {
    let path = ws.path(a.path(), false)?;
    let meta = path.symlink_metadata()?;
    let kind = if meta.is_file() {
        "file"
    } else if meta.is_dir() {
        "directory"
    } else {
        "special"
    };
    let modified = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    Ok(Reply::new(json!({"path":ws.relative(&path)?,"kind":kind,
        "bytes":meta.is_file().then_some(meta.len()),"modified_unix_ms":modified.map(|d|d.as_millis()),
        "readonly":meta.permissions().readonly()})))
}

pub(crate) fn count(ws: &Workspace, a: &Args) -> Result<Reply> {
    let mut reader = ws.open(a.path())?;
    let (mut bytes, mut lines, mut words) = (0u64, 0u64, 0u64);
    let (mut in_word, mut unterminated) = (false, false);
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            break;
        }
        bytes += chunk.len() as u64;
        lines += memchr_iter(b'\n', chunk).count() as u64;
        unterminated = chunk.last() != Some(&b'\n');
        for &b in chunk {
            let word = !b.is_ascii_whitespace();
            words += u64::from(word && !in_word);
            in_word = word;
        }
        let n = chunk.len();
        reader.consume(n);
    }
    Ok(Reply::new(
        json!({"lines":lines+u64::from(unterminated),"words":words,"bytes":bytes}),
    ))
}

pub(crate) fn hash(ws: &Workspace, a: &Args) -> Result<Reply> {
    let mut input = ws.open(a.path())?;
    let mut hash = Sha256::new();
    loop {
        let bytes = input.fill_buf()?;
        if bytes.is_empty() {
            break;
        }
        hash.update(bytes);
        let n = bytes.len();
        input.consume(n);
    }
    Ok(Reply::new(format!("{:x}", hash.finalize())))
}

fn skip_lines(reader: &mut impl BufRead, mut remaining: usize) -> Result<u64> {
    let mut offset = 0;
    while remaining > 0 {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        let lines = if remaining > 128 {
            memchr_iter(b'\n', buf).count()
        } else {
            usize::MAX
        };
        let used = if lines < remaining {
            remaining -= lines;
            buf.len()
        } else {
            let mut consumed = buf.len();
            for pos in memchr_iter(b'\n', buf) {
                remaining -= 1;
                if remaining == 0 {
                    consumed = pos + 1;
                    break;
                }
            }
            consumed
        };
        reader.consume(used);
        offset += used as u64;
    }
    Ok(offset)
}

fn tail(ws: &Workspace, a: &Args, n: usize) -> Result<Reply> {
    let mut file = regular(&ws.path(a.path(), false)?)?;
    let length = file.metadata()?.len();
    let maximum = length.min(a.bytes() as u64 + 1) as usize;
    let window = maximum.min(4096);
    let mut start = length - window as u64;
    let mut buf = vec![0; window];
    file.seek(SeekFrom::Start(start))?;
    file.read_exact(&mut buf)?;

    let first_line = |buf: &[u8]| {
        let search = buf.strip_suffix(b"\n").unwrap_or(buf);
        memrchr_iter(b'\n', search).nth(n - 1).map_or(0, |i| i + 1)
    };
    let mut from = first_line(&buf);
    let eof = if from == 0 && maximum > window {
        // Prepend the missing prefix without rereading or exceeding the byte budget.
        let prefix = maximum - window;
        start -= prefix as u64;
        buf.resize(maximum, 0);
        buf.copy_within(..window, prefix);
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut buf[..prefix])?;
        from = first_line(&buf);
        let end = file.metadata()?.len();
        if end < length {
            return Err(Error::new("conflict", "File shrank while reading its tail"));
        }
        end == length
    } else {
        file.read(&mut [0])? == 0
    };
    let cut = buf.len() - from > a.bytes();
    let mut begin = if cut { buf.len() - a.bytes() } else { from };
    if cut {
        while begin < buf.len() && (buf[begin] & 0xc0) == 0x80 {
            begin += 1
        }
        if begin == buf.len() {
            return Err(Error::limit("Increase bytes to fit one UTF-8 character"));
        }
    }
    let s = text(&buf[begin..])?;
    let offset = start + begin as u64;
    let mut reply = Reply::new(json!({"path":a.path(),"offset":offset,"text":s,
        "eof":eof,"complete":eof && offset == 0}));
    reply.truncated = cut;
    Ok(reply)
}

pub(crate) fn validate_read(a: &Args, stdin: bool) -> Result<()> {
    if a.has("offset") || a.has("tail") {
        if a.has("start") || a.has("end") || a.flag("numbers") || (a.has("offset") && a.has("tail"))
        {
            return Err(Error::invalid(
                "Use a line range, tail, or offset separately. Numbers require a line range.",
            ));
        }
        if stdin {
            return Err(Error::invalid("Tail and offset need a seekable file"));
        }
    }
    if a.num("end", usize::MAX) < a.num("start", 1) {
        return Err(Error::invalid("end must be at least start"));
    }
    Ok(())
}

pub(crate) fn read(ws: &Workspace, a: &Args) -> Result<Reply> {
    let stdin = a.path() == "-" && ws.permissions.direct;
    validate_read(a, stdin)?;
    if a.has("tail") {
        return tail(ws, a, a.num("tail", 1));
    }
    let start = a.num("start", 1);
    let end = a.num("end", usize::MAX);
    let (input, offset) = if a.has("offset") {
        let mut file = regular(&ws.path(a.path(), false)?)?;
        let pos = a.num("offset", 0) as u64;
        if pos > file.metadata()?.len() {
            return Err(Error::invalid("offset exceeds file size"));
        }
        file.seek(SeekFrom::Start(pos))?;
        (
            std::io::BufReader::new(Box::new(file) as Box<dyn Read>),
            pos,
        )
    } else {
        let mut input = ws.open(a.path())?;
        let pos = skip_lines(&mut input, start - 1)?;
        (input, pos)
    };
    let mut buf = Vec::new();
    let mut selected = input.take(a.bytes() as u64 + 1);
    if a.has("end") {
        for _ in start..=end {
            if selected.read_until(b'\n', &mut buf)? == 0 {
                break;
            }
        }
    } else {
        selected.read_to_end(&mut buf)?;
    }
    let clipped = buf.len() > a.bytes();
    if clipped {
        buf.truncate(a.bytes());
        if let Err(e) = std::str::from_utf8(&buf)
            && e.error_len().is_none()
        {
            buf.truncate(e.valid_up_to());
            if buf.is_empty() {
                return Err(Error::limit("Increase bytes to fit one UTF-8 character"));
            }
        }
    }
    let s = text(&buf)?;
    let more = if !stdin && !clipped && a.has("end") && buf.ends_with(b"\n") {
        let reader = selected.into_inner();
        !reader.buffer().is_empty() || reader.into_inner().read(&mut [0])? != 0
    } else {
        clipped
    };
    let mut data = json!({"path":a.path(),"offset":offset,"text":s});
    if !stdin {
        data["eof"] = (!more).into();
        data["complete"] = (!more && offset == 0).into();
    }
    if !a.has("offset") {
        data["start"] = start.into();
        data["lines"] = s.lines().count().into();
    }
    if more {
        data["next_offset"] = (offset + buf.len() as u64).into()
    }
    let mut r = Reply::new(data);
    r.truncated = clipped;
    Ok(r)
}
