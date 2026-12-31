use super::*;
use crate::Reply;

const HELP: &str = "Usage: bloody-tools [--root DIR] [--json] replay COMMAND STORE [ARGS]
Record with --record STORE [--record-max-bytes N] outside the workspace.

  list     STORE [--branch B]             List calls in sequence order
  show     STORE SEQ [--branch B]         Inspect arguments, result and file changes
  branches STORE                          List forks, workspace position and store usage
  diff     STORE BRANCH_A BRANCH_B        Compare calls and final files
  ui       STORE [--out FILE]             Export an offline timeline (default STORE/timeline.html)
  delete   STORE BRANCH                   Delete an inactive leaf branch
  gc       STORE [--max-bytes N]          Remove unreferenced blobs and set the byte limit

Workspace changes require --allow-write and the tool's own capabilities.
  rewind   STORE SEQ [--branch B]         Restore the state before SEQ
  checkout STORE BRANCH                   Restore the branch tip
  retry    STORE SEQ [--branch B] [--name NEW] [--replay-downstream]
           [--args JSON | --set K=V | --set-json K=JSON | --unset K]
           [--rebind-expect] [--externals stub|skip]

SEQ starts at 1. Use --force with rewind, checkout or retry to checkpoint local changes.
External calls are stubbed by default and never sent again.";

pub(crate) fn help(json: bool, w: &mut impl Write) -> Result<u8> {
    if json {
        writeln!(
            w,
            "{}",
            Reply::new(json!({"name":"replay","usage":HELP})).wire()
        )?;
    } else {
        writeln!(w, "{HELP}")?;
    }
    Ok(0)
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

fn status(v: &Value) -> String {
    if v.is_null() {
        return "absent".into();
    }
    if v["recording_gap"] == true {
        return "recording gap".into();
    }
    let outcome = if v["ok"] == true {
        "ok"
    } else {
        v["error_code"].as_str().unwrap_or("failed")
    };
    format!("{}  {outcome}  {}", text(&v["tool"]), text(&v["effect"]))
}

fn files(w: &mut impl Write, items: &Value) -> Result<()> {
    for file in items.as_array().unwrap() {
        let diff = text(&file["diff"]);
        writeln!(w, "{}", diff.trim_end_matches('\n'))?;
        if file["truncated"] == true {
            writeln!(w, "[diff truncated]")?;
        }
    }
    Ok(())
}

pub(crate) fn render(command: &str, v: &Value, w: &mut impl Write) -> Result<()> {
    let pos = &v["materialized"];
    match command {
        "list" => {
            let rows = v.as_array().unwrap();
            if rows.is_empty() {
                writeln!(w, "No recorded calls.")?;
            }
            for c in rows {
                let paths = c["files"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(text)
                    .collect::<Vec<_>>();
                write!(
                    w,
                    "#{}  {}  {}  {} us",
                    c["seq"],
                    text(&c["branch"]),
                    status(c),
                    c["duration_us"]
                )?;
                if !paths.is_empty() {
                    write!(w, "  {}", paths.join(", "))?;
                }
                writeln!(w)?;
            }
        }
        "branches" => {
            writeln!(
                w,
                "Store: {} / {} bytes",
                v["store_bytes"], v["max_store_bytes"]
            )?;
            for (name, b) in v["branches"].as_object().unwrap() {
                write!(w, "{name}  tip #{}", b["tip_seq"])?;
                if let Some(parent) = b["parent"].as_str() {
                    write!(w, "  from {parent} before #{}", b["fork_before_seq"])?;
                }
                if b["has_gap"] == true {
                    write!(w, "  incomplete")?;
                }
                writeln!(w)?;
            }
        }
        "show" => {
            writeln!(
                w,
                "{} #{}  {}  {} us",
                text(&v["branch"]),
                v["seq"],
                status(v),
                v["duration_us"]
            )?;
            writeln!(w, "Arguments\n{:#}\nResult\n{:#}", v["args"], v["result"])?;
            files(w, &v["file_effects"])?;
        }
        "diff" => {
            writeln!(
                w,
                "{} -> {}  shared calls: {}",
                text(&v["branch_a"]),
                text(&v["branch_b"]),
                v["shared_prefix"]
            )?;
            if let Some(seq) = v["first_divergence_seq"].as_u64() {
                writeln!(w, "First divergence at #{seq}")?;
                for c in v["calls"].as_array().unwrap().iter().skip(seq as usize - 1) {
                    write!(
                        w,
                        "#{}  {} -> {}",
                        c["seq"],
                        status(&c["a"]),
                        status(&c["b"])
                    )?;
                    for field in ["args", "result"] {
                        if c[format!("{field}_changed")] == true {
                            write!(w, "  {field} changed")?;
                        }
                    }
                    writeln!(w)?;
                }
            }
            files(w, &v["files"])?;
        }
        "retry" => writeln!(
            w,
            "Replayed {} call(s) on {}",
            v["replayed"],
            text(&v["branch"])
        )?,
        "delete" => writeln!(
            w,
            "Deleted {} and removed {} bytes. Store uses {} of {} bytes.",
            text(&v["deleted_branch"]),
            v["removed_bytes"],
            v["remaining_bytes"],
            v["max_store_bytes"]
        )?,
        "gc" => writeln!(
            w,
            "Removed {} blob(s), reclaimed {} bytes. Store uses {} of {} bytes.",
            v["removed_blobs"], v["reclaimed_bytes"], v["remaining_bytes"], v["max_store_bytes"]
        )?,
        "ui" => writeln!(w, "Wrote {}", text(&v["path"]))?,
        "checkout" | "rewind" => {}
        _ => unreachable!(),
    }
    if !pos.is_null() {
        writeln!(
            w,
            "Workspace at {} #{}",
            text(&pos["branch"]),
            pos["applied_through_seq"]
        )?;
    }
    Ok(())
}
