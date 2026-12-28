use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 512;
const MAX_BYTES: usize = 8 * 1024 * 1024;

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Expected a small, regular TypeScript source tree without links",
    )
}

fn sources(root: &Path) -> io::Result<Vec<String>> {
    let mut files = vec!["package.json".to_owned(), "tsconfig.json".to_owned()];
    let mut pending = vec![PathBuf::from("src")];
    let mut count = 0;
    while let Some(dir) = pending.pop() {
        if !fs::symlink_metadata(root.join(&dir))?.is_dir() {
            return Err(invalid());
        }
        for entry in fs::read_dir(root.join(&dir))? {
            count += 1;
            if count > MAX_ENTRIES {
                return Err(invalid());
            }
            let entry = entry?;
            let path = dir.join(entry.file_name());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                let name = path.to_str().ok_or_else(invalid)?;
                files.push(name.replace(std::path::MAIN_SEPARATOR, "/"));
            } else {
                return Err(invalid());
            }
        }
    }
    files.sort_unstable();
    Ok(files)
}

pub fn snapshot(
    root: &Path,
    mut visit: impl FnMut(&str, &[u8]) -> io::Result<()>,
) -> io::Result<Sha256> {
    let mut hash = Sha256::new();
    let mut remaining = MAX_BYTES;
    let mut data = Vec::new();
    for name in sources(root)? {
        let file = root.join(&name);
        if !fs::symlink_metadata(&file)?.is_file() {
            return Err(invalid());
        }
        data.clear();
        fs::File::open(file)?
            .take(remaining as u64 + 1)
            .read_to_end(&mut data)?;
        remaining = remaining.checked_sub(data.len()).ok_or_else(invalid)?;
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update((data.len() as u64).to_le_bytes());
        hash.update(&data);
        visit(&name, &data)?;
    }
    Ok(hash)
}

pub fn fingerprint(mut hash: Sha256, script: &Path) -> io::Result<String> {
    if !fs::symlink_metadata(script)?.is_file() {
        return Err(invalid());
    }
    hash.update(0u64.to_le_bytes());
    let mut file = fs::File::open(script)?.take(MAX_BYTES as u64 + 1);
    let bytes = io::copy(&mut file, &mut hash)?;
    if bytes == 0 || bytes > MAX_BYTES as u64 {
        return Err(invalid());
    }
    Ok(format!("{:x}", hash.finalize()))
}
