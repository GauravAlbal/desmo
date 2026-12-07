//! `ik skill`: version-pinned embedded Desmo syntax & workflow reference.

use crate::canonical::canonical_json;
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};

const USAGE: &str = "\
usage:
  ik skill [show <topic>] [--json]
  ik skill list [--json]
  ik skill install [--dir <project>] [--target <agent-skills-dir>] [--force]
";

const EMBEDDED_FILES: [(&str, &str, &str); 7] = [
    ("SKILL.md", "skill", include_str!("../skills/desmo/SKILL.md")),
    ("audit.md", "audit", include_str!("../skills/desmo/audit.md")),
    ("build.md", "build", include_str!("../skills/desmo/build.md")),
    ("change.md", "change", include_str!("../skills/desmo/change.md")),
    ("diagnose.md", "diagnose", include_str!("../skills/desmo/diagnose.md")),
    ("readout.md", "readout", include_str!("../skills/desmo/readout.md")),
    ("routing.json", "routing", include_str!("../skills/desmo/routing.json")),
];

/// CLI entry for `ik skill`. Exit 0 on success, 2 on usage/I/O error.
pub fn run(args: &[String]) -> i32 {
    match dispatch(args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("ik skill: {message}");
            eprintln!("{USAGE}");
            2
        }
    }
}

fn dispatch(args: &[String]) -> Result<i32, String> {
    if args.iter().any(|arg| arg == "-h" || arg == "--help") {
        println!("{USAGE}");
        return Ok(0);
    }
    match args.first().map(String::as_str) {
        None | Some("--json") => run_show(args),
        Some("show") => run_show(&args[1..]),
        Some("list") => run_list(&args[1..]),
        Some("install") => run_install(&args[1..]),
        Some(topic) if !topic.starts_with('-') => run_show(args),
        Some(flag) => Err(format!("unknown flag `{flag}`")),
    }
}

fn run_show(args: &[String]) -> Result<i32, String> {
    let mut topic: Option<&str> = None;
    let mut as_json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => as_json = true,
            flag if flag.starts_with('-') => return Err(format!("unknown flag `{flag}`")),
            val if topic.is_none() => topic = Some(val),
            extra => return Err(format!("unexpected argument `{extra}`")),
        }
    }
    let key = topic.unwrap_or("skill");
    let (filename, alias, content) = find_topic(key)?;
    if as_json {
        let doc = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "topic": alias,
            "file": filename,
            "content": content,
        });
        println!("{}", canonical_json(&doc));
    } else {
        print!("{content}");
    }
    Ok(0)
}

fn run_list(args: &[String]) -> Result<i32, String> {
    let mut as_json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => as_json = true,
            other => return Err(format!("unexpected argument `{other}`")),
        }
    }
    if as_json {
        let topics: Vec<_> = EMBEDDED_FILES
            .iter()
            .map(|(file, alias, content)| {
                json!({
                    "topic": alias,
                    "file": file,
                    "bytes": content.len(),
                })
            })
            .collect();
        let doc = json!({
            "version": env!("CARGO_PKG_VERSION"),
            "topics": topics,
        });
        println!("{}", canonical_json(&doc));
    } else {
        println!("desmo skill v{}", env!("CARGO_PKG_VERSION"));
        for (file, alias, content) in EMBEDDED_FILES {
            println!("  {alias:<10} {file:<14} ({} bytes)", content.len());
        }
    }
    Ok(0)
}

fn run_install(args: &[String]) -> Result<i32, String> {
    let mut project_dir = PathBuf::from(".");
    let mut target_dir: Option<PathBuf> = None;
    let mut force = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--dir" => {
                let val = args.get(i + 1).ok_or("--dir requires a path")?;
                project_dir = PathBuf::from(val);
                i += 2;
            }
            "--target" => {
                let val = args.get(i + 1).ok_or("--target requires a path")?;
                target_dir = Some(PathBuf::from(val));
                i += 2;
            }
            "--force" => {
                force = true;
                i += 1;
            }
            flag => return Err(format!("unknown flag `{flag}`")),
        }
    }

    let dest = target_dir.unwrap_or_else(|| project_dir.join(".agents").join("skills").join("desmo"));
    install_to_dir(&dest, force)?;
    println!("installed desmo skill v{} to {}", env!("CARGO_PKG_VERSION"), dest.display());
    Ok(0)
}

fn install_to_dir(dest: &Path, force: bool) -> Result<(), String> {
    if !force {
        for (file, _, _) in EMBEDDED_FILES {
            let p = dest.join(file);
            if p.exists() {
                return Err(format!(
                    "{} already exists (pass --force to overwrite)",
                    p.display()
                ));
            }
        }
    }
    fs::create_dir_all(dest).map_err(|e| format!("create {}: {e}", dest.display()))?;
    for (file, _, content) in EMBEDDED_FILES {
        let p = dest.join(file);
        fs::write(&p, content).map_err(|e| format!("write {}: {e}", p.display()))?;
    }
    Ok(())
}

fn find_topic(key: &str) -> Result<(&'static str, &'static str, &'static str), String> {
    let norm = key.trim().to_ascii_lowercase();
    for (file, alias, content) in EMBEDDED_FILES {
        if norm == alias || norm == file.to_ascii_lowercase() {
            return Ok((file, alias, content));
        }
    }
    Err(format!(
        "unknown skill topic `{key}`; run `ik skill list` to see available topics"
    ))
}
