//! `ik quotient`: CLI wrapper for the pure finite-lowering / quotient verifier.
//!
//! Keeps all filesystem I/O outside `src/quotient.rs` so the core verifier
//! remains pure, zero-FS, and `wasm32`-ready.

use crate::canonical::canonical_json;
use crate::quotient::{verify_quotient, FiniteTransitionSystem, OutcomeFilter, QuotientSpecV1};
use serde_json::{to_value, Value};
use std::fs;
use std::path::PathBuf;

const USAGE: &str = "\
usage: ik quotient check --concrete <graph.json> --abstract <graph.json> --spec <quotient.json> [--out <verdict.json>]
";

struct CheckArgs {
    concrete: PathBuf,
    abstract_graph: PathBuf,
    spec: PathBuf,
    out: Option<PathBuf>,
}

/// CLI entry for `ik quotient`. Exit 0 if preserved, 1 if refuted, 2 on usage/I/O error.
pub fn run(args: &[String]) -> i32 {
    match dispatch(args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("ik quotient: {message}");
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
    let parsed = parse_check_args(args)?;
    let concrete_json = read_text(&parsed.concrete)?;
    let abstract_json = read_text(&parsed.abstract_graph)?;
    let spec_json = read_text(&parsed.spec)?;

    let concrete_val: Value =
        serde_json::from_str(&concrete_json).map_err(|e| format!("parse concrete: {e}"))?;
    let abstract_val: Value =
        serde_json::from_str(&abstract_json).map_err(|e| format!("parse abstract: {e}"))?;
    let concrete =
        FiniteTransitionSystem::from_graph_json(&concrete_val, OutcomeFilter::CommittedOnly)?;
    let abstract_sys =
        FiniteTransitionSystem::from_graph_json(&abstract_val, OutcomeFilter::CommittedOnly)?;
    let spec: QuotientSpecV1 =
        serde_json::from_str(&spec_json).map_err(|e| format!("parse spec: {e}"))?;

    let (code, verdict) = match verify_quotient(&concrete, &abstract_sys, &spec) {
        Ok(admission) => (0, admission.verdict().clone()),
        Err(rejection) => (1, rejection.verdict),
    };

    let val = to_value(&verdict).map_err(|e| e.to_string())?;
    let body = canonical_json(&val);
    match parsed.out {
        Some(path) => fs::write(&path, &body)
            .map_err(|e| format!("write {}: {e}", path.display()))?,
        None => println!("{body}"),
    }
    Ok(code)
}

fn read_text(path: &PathBuf) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))
}

fn parse_check_args(args: &[String]) -> Result<CheckArgs, String> {
    if args.first().map(String::as_str) != Some("check") {
        return Err("quotient subcommand `check` is required".into());
    }
    let mut concrete = None;
    let mut abstract_graph = None;
    let mut spec = None;
    let mut out = None;
    let mut i = 1;
    while i < args.len() {
        let flag = args[i].as_str();
        let val = args
            .get(i + 1)
            .ok_or_else(|| format!("{flag} requires a path"))?;
        match flag {
            "--concrete" => concrete = Some(PathBuf::from(val)),
            "--abstract" => abstract_graph = Some(PathBuf::from(val)),
            "--spec" => spec = Some(PathBuf::from(val)),
            "--out" => out = Some(PathBuf::from(val)),
            _ => return Err(format!("unknown flag `{flag}`")),
        }
        i += 2;
    }
    Ok(CheckArgs {
        concrete: concrete.ok_or("--concrete <graph.json> is required")?,
        abstract_graph: abstract_graph.ok_or("--abstract <graph.json> is required")?,
        spec: spec.ok_or("--spec <quotient.json> is required")?,
        out,
    })
}
