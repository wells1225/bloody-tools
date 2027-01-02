use super::{Effect, Plan, Step};
use crate::{
    Error, MAX_TEXT, Result, catalog,
    child::{Captured, Managed},
    external,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    path::Path,
    process::Command,
    time::{Duration, Instant},
};

fn calls(steps: &[Step], out: &mut Vec<Effect>) {
    for step in steps {
        match step {
            Step::Call { tool, .. } => {
                let effect = match catalog::lookup(tool) {
                    Ok(t) => Effect::from(t.access),
                    Err(_) => {
                        Effect::Backend(tool.split_once("__").map_or(tool.as_str(), |p| p.0).into())
                    }
                };
                out.push(effect)
            }
            Step::If {
                then, otherwise, ..
            } => {
                calls(then, out);
                calls(otherwise, out)
            }
            Step::Parallel { steps, .. } | Step::ForEach { steps, .. } => calls(steps, out),
            Step::Let { .. } | Step::ExitIf { .. } => {}
        }
    }
}

// Effects are a union. Emit one call per site, including both arms and loop
// bodies, without copying any argument strings into the compiler input.
pub fn emit_blood_module(plan: &Plan, allowed_effects: &BTreeSet<Effect>) -> String {
    let mut sites = Vec::new();
    calls(&plan.steps, &mut sites);
    let mut services = BTreeMap::from([
        (Effect::Read, "FsRead".to_owned()),
        (Effect::Blood, "BloodData".into()),
        (Effect::Write, "FsWrite".into()),
        (Effect::Git, "Git".into()),
        (Effect::System, "System".into()),
        (Effect::Net, "Net".into()),
    ]);
    let aliases: BTreeSet<_> = allowed_effects
        .iter()
        .chain(&sites)
        .filter_map(|e| match e {
            Effect::Backend(alias) => Some(alias),
            _ => None,
        })
        .collect();
    for (i, a) in aliases.into_iter().enumerate() {
        let safe = a.replace(|c: char| !c.is_ascii_alphanumeric(), "_");
        services.insert(Effect::Backend(a.clone()), format!("Backend_{i}_{safe}"));
    }
    let mut module = "namespace plan_witness\n\n".to_string();
    for service in services.values() {
        writeln!(
            module,
            "pub service {service} {{ fn invoke(tool: str) -> str }}"
        )
        .unwrap();
    }
    let row = allowed_effects
        .iter()
        .map(|e| services[e].as_str())
        .collect::<Vec<_>>()
        .join(", ");
    module.push_str("\npub fn plan_main(branch_flag: bool) -> str");
    if !row.is_empty() {
        write!(module, " needs {{ {row} }}").unwrap();
    }
    module.push_str(" {\n");
    for (i, e) in sites.iter().enumerate() {
        writeln!(module, "    let _s{i} = {}.invoke(\"call\")", services[e]).unwrap();
    }
    module.push_str("    \"ok\"\n}\n");
    module
}

fn diagnostic(bytes: &[u8]) -> String {
    let raw = String::from_utf8_lossy(bytes);
    let parsed = serde_json::from_str::<serde_json::Value>(&raw);
    let detail = match &parsed {
        Ok(report) => report["diagnostics"]
            .as_str()
            .or_else(|| report["diagnostics"][0].as_str())
            .or_else(|| report["diagnostics"][0]["message"].as_str()),
        Err(_) => Some(raw.as_ref()),
    };
    let message = detail
        .and_then(|s| s.lines().find(|line| !line.trim().is_empty()))
        .unwrap_or(
            "Blood rejected the effect witness without a diagnostic. Check --plan-blood-check FILE",
        );
    super::excerpt(message, 480)
}

pub fn verify_with_blood(
    exe: &Path,
    plan: &Plan,
    allowed_effects: &BTreeSet<Effect>,
) -> Result<()> {
    let mut cmd = Command::new(exe);
    let scratch = external::isolate(&mut cmd, "bloody-plan-")?;
    let dir = scratch.path().join("package");
    fs::create_dir(&dir)?;
    cmd.current_dir(&dir);
    fs::write(
        dir.join("package.blood"),
        "Package { name: \"plan_witness\" }\n",
    )?;
    fs::write(
        dir.join("plan.blood"),
        emit_blood_module(plan, allowed_effects),
    )?;
    cmd.env("BLOOD_JOBS", "1")
        .env("BLOOD_THREADS", "1")
        .args(["--json", "check", "--db"])
        .arg(scratch.path().join("db"));
    match Managed::capture(
        cmd,
        None,
        MAX_TEXT,
        Instant::now() + Duration::from_secs(5),
        || Error::new("timeout", "Blood check timed out"),
    )? {
        Captured::Complete(status, _) if status.success() => Ok(()),
        Captured::Complete(_, out) => Err(Error::new("blood_check", diagnostic(&out))),
        Captured::Truncated(_) => Err(Error::limit("Blood diagnostic exceeds 128 KiB")),
    }
}
