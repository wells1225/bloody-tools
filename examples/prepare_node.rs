#[path = "../src/backends/packed.rs"]
mod packed;

use serde_json::Value;
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn stage(folder: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let dest = folder.join(name);
    fs::create_dir_all(dest.parent().unwrap())?;
    if matches!(name, "package.json" | "tsconfig.json") {
        return fs::write(dest, bytes);
    }
    if !name.ends_with(".ts") {
        return Err(io::Error::other("Review non-TypeScript files under src/"));
    }
    let text = std::str::from_utf8(bytes).map_err(io::Error::other)?;
    if text.contains("__dirname")
        || text.contains("__filename")
        || text.contains("bloodyToolsModuleUrl")
    {
        return Err(io::Error::other("Review new module path dependencies"));
    }
    let module = if name == "src/cli.ts" {
        "bloodyToolsModuleUrl()".to_owned()
    } else {
        format!("bloodyToolsModuleUrl({})", serde_json::to_string(name)?)
    };
    let text = text.replace("import.meta.url", &module);
    if text.contains("import.meta") {
        return Err(io::Error::other("Unsupported module metadata"));
    }
    fs::write(dest, text)
}

fn build(bun: &Path, root: &Path, output: &Path, package: &str) -> Result<String> {
    let sandbox = tempfile::Builder::new()
        .prefix("bloody-tools-build-")
        .tempdir()?;
    let hash = packed::snapshot(root, |name, bytes| stage(sandbox.path(), name, bytes))?;
    let pkg: Value = serde_json::from_slice(&fs::read(sandbox.path().join("package.json"))?)?;
    if pkg["name"] != package {
        return Err("Server name does not match the source package".into());
    }
    if !pkg["dependencies"].is_null()
        && !pkg["dependencies"]
            .as_object()
            .is_some_and(|m| m.is_empty())
    {
        return Err("Review new runtime dependencies before bundling".into());
    }
    let mut cmd = Command::new(bun);
    cmd.current_dir(sandbox.path())
        .env_clear()
        .args(["build", "--no-install", "--no-env-file", "./src/cli.ts",
               "--target=node", "--format=cjs", "--env=disable",
               r#"--banner="use strict"; const bloodyToolsModuleUrl = (name = __filename) => require("node:url").pathToFileURL(name).href;"#])
        .arg("--outfile")
        .arg(output);
    for key in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TMP",
        "TEMP",
        "TMPDIR",
    ] {
        cmd.env(key, sandbox.path());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        for key in ["SystemRoot", "WINDIR"] {
            if let Some(v) = std::env::var_os(key) {
                cmd.env(key, v);
            }
        }
    }
    if !cmd.status()?.success() {
        return Err("Bun failed to build the Node entry point".into());
    }
    Ok(packed::fingerprint(hash, output)?)
}

fn prepare(source: &Path, bun: &Path, dest: &Path) -> Result<()> {
    if !bun.is_absolute() || !bun.is_file() || !dest.is_absolute() {
        return Err("Use absolute Bun and new profile paths".into());
    }
    let mut manifest: Value = serde_json::from_slice(&fs::read(source)?)?;
    let servers = manifest["servers"]
        .as_object_mut()
        .ok_or("Expected servers")?;
    fs::create_dir(dest)?;
    let mut count = 0;
    for entry in servers.values_mut() {
        let package = entry["server_name"].as_str().ok_or("Missing server_name")?;
        let name = match package {
            "t3-tool-gateway" => "gateway",
            "repo-warden" => "warden",
            _ => continue,
        };
        let root = Path::new(entry["cwd"].as_str().ok_or("Missing cwd")?);
        let args = entry["args"].as_array().ok_or("Missing args")?;
        let script = Path::new(
            args.first()
                .and_then(Value::as_str)
                .ok_or("Missing entry point")?,
        );
        if !root.is_absolute()
            || !script.is_absolute()
            || args.len() != 2
            || args[1] != "mcp"
            || !same_file::is_same_file(root.join("src/cli.ts"), script)?
            || entry.get("tools").is_some()
        {
            return Err("Use the original trusted CLI manifest with absolute cwd and [src/cli.ts, mcp] arguments".into());
        }
        let dir = dest.join(name);
        fs::create_dir(&dir)?;
        let file = dir.join("cli.cjs");
        let cache = dir.join("cache");
        fs::create_dir(&cache)?;
        let digest = build(bun, root, &file, package)?;
        entry["args"][0] = serde_json::to_value(file)?;
        entry["node_bundle_sha256"] = digest.into();
        entry["node_compile_cache"] = serde_json::to_value(cache)?;
        count += 1;
    }
    if count == 0 {
        return Err("Expected Gateway or Repo Warden in the source manifest".into());
    }
    let path = dest.join("servers.json");
    fs::write(&path, serde_json::to_vec_pretty(&manifest)?)?;
    println!("Review {} and run bloody-tools index", path.display());
    Ok(())
}

fn main() -> Result<()> {
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    let [source, bun, dest] = args.as_slice() else {
        return Err("Usage: prepare_node SERVERS.json ABSOLUTE_BUN NEW_ABSOLUTE_DIRECTORY".into());
    };
    prepare(Path::new(source), Path::new(bun), Path::new(dest))
}

#[test]
fn module_paths_are_kept_or_rejected_before_bundling() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    for (name, expected) in [
        ("src/cli.ts", "bloodyToolsModuleUrl()"),
        ("src/lib/a.ts", r#"bloodyToolsModuleUrl("src/lib/a.ts")"#),
    ] {
        stage(root, name, b"import.meta.url").unwrap();
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), expected);
    }
    for ext in ["js", "cjs", "mjs", "mts", "cts", "tsx", "jsx"] {
        let name = format!("src/unexpected.{ext}");
        assert!(stage(root, &name, b"import.meta.url").is_err());
        assert!(!root.join(name).exists());
    }
    for expr in [
        "__dirname",
        "__filename",
        "import.meta.resolve",
        "bloodyToolsModuleUrl",
    ] {
        assert!(stage(root, "src/changed.ts", expr.as_bytes()).is_err());
    }
}
