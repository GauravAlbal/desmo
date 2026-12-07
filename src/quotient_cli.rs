//! `ik quotient`: CLI wrapper for the pure finite-lowering / quotient verifier
//! and integer-indexed Paige-Tarjan bisimulation synthesizer.

use crate::declarative::explore::{explore_graph, Bounds, CaseCorpus};
use crate::declarative::load_def;
use crate::declarative::profile::{DEFAULT_MAX_DEPTH, DEFAULT_MAX_NODES};
use crate::quotient::{
    canonical_json, fts_from_runtime_graph, synthesize_coarsest_bisimulation, verify_quotient,
    FiniteTransitionSystem, OutcomeFilter, QuotientSpecV1, AUTHORITY_NONE, QUOTIENT_SCHEMA,
};
use serde_json::{json, to_value, Value};
use std::fs;
use std::path::PathBuf;

const USAGE: &str = "\
usage:
  ik quotient check --concrete <graph.json> --abstract <graph.json> --spec <quotient.json> [--out <verdict.json>]
  ik quotient synthesize <machine.ik.toml> [--corpus <cases.json>] [--budget <N>] [--out <quotient.json>]
";

/// CLI entry for `ik quotient`. Exit 0 on success/preserved, 1 if refuted, 2 on usage/I/O error.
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
    match args.first().map(String::as_str) {
        Some("check") => run_check(&args[1..]),
        Some("synthesize") => run_synthesize(&args[1..]),
        _ => Err("subcommand `check` or `synthesize` is required".into()),
    }
}

fn run_check(args: &[String]) -> Result<i32, String> {
    let mut concrete = None;
    let mut abstract_graph = None;
    let mut spec = None;
    let mut out = None;
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let val = args.get(i + 1).ok_or_else(|| format!("{flag} requires a path"))?;
        match flag {
            "--concrete" => concrete = Some(PathBuf::from(val)),
            "--abstract" => abstract_graph = Some(PathBuf::from(val)),
            "--spec" => spec = Some(PathBuf::from(val)),
            "--out" => out = Some(PathBuf::from(val)),
            _ => return Err(format!("unknown flag `{flag}`")),
        }
        i += 2;
    }

    let concrete_val: Value =
        serde_json::from_str(&read_text(&concrete.ok_or("--concrete <graph.json> is required")?)?)
            .map_err(|e| format!("parse concrete: {e}"))?;
    let abstract_val: Value = serde_json::from_str(&read_text(
        &abstract_graph.ok_or("--abstract <graph.json> is required")?,
    )?)
    .map_err(|e| format!("parse abstract: {e}"))?;
    let spec: QuotientSpecV1 =
        serde_json::from_str(&read_text(&spec.ok_or("--spec <quotient.json> is required")?)?)
            .map_err(|e| format!("parse spec: {e}"))?;

    let concrete_fts =
        FiniteTransitionSystem::from_graph_json(&concrete_val, OutcomeFilter::CommittedOnly)?;
    let abstract_fts =
        FiniteTransitionSystem::from_graph_json(&abstract_val, OutcomeFilter::CommittedOnly)?;

    let (code, verdict) = match verify_quotient(&concrete_fts, &abstract_fts, &spec) {
        Ok(admission) => (0, admission.verdict().clone()),
        Err(rejection) => (1, rejection.verdict),
    };

    emit_json(out, &to_value(&verdict).map_err(|e| e.to_string())?)?;
    Ok(code)
}

fn run_synthesize(args: &[String]) -> Result<i32, String> {
    let mut machine_path = None;
    let mut corpus_path = None;
    let mut out = None;
    let mut budget = 100_000usize;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--corpus" => {
                corpus_path = Some(PathBuf::from(
                    args.get(i + 1).ok_or("--corpus requires a path")?,
                ));
                i += 2;
            }
            "--out" => {
                out = Some(PathBuf::from(
                    args.get(i + 1).ok_or("--out requires a path")?,
                ));
                i += 2;
            }
            "--budget" => {
                let raw = args.get(i + 1).ok_or("--budget requires a number")?;
                budget = raw.parse().map_err(|_| format!("invalid budget `{raw}`"))?;
                i += 2;
            }
            flag if flag.starts_with('-') => return Err(format!("unknown flag `{flag}`")),
            path if machine_path.is_none() => {
                machine_path = Some(PathBuf::from(path));
                i += 1;
            }
            extra => return Err(format!("unexpected argument `{extra}`")),
        }
    }

    let machine = load_def(&machine_path.ok_or("synthesize requires <machine.ik.toml>")?)
        .map_err(|errors| errors.join("; "))?;
    let corpus: CaseCorpus = match corpus_path {
        Some(p) => serde_json::from_str(&read_text(&p)?).map_err(|e| format!("parse corpus: {e}"))?,
        None => CaseCorpus::new(),
    };
    let bounds = Bounds {
        max_nodes: DEFAULT_MAX_NODES,
        max_depth: DEFAULT_MAX_DEPTH,
    };
    let (exploration, graph) = explore_graph(&machine, &corpus, bounds);
    let fts = fts_from_runtime_graph(&graph, OutcomeFilter::CommittedOnly)?;
    let synth = synthesize_coarsest_bisimulation(&fts, &exploration.spec_hash, budget)
        .map_err(|e| format!("synthesize failed: {e:?}"))?;

    let payload = json!({
        "schema": QUOTIENT_SCHEMA,
        "authority": AUTHORITY_NONE,
        "concrete_spec_hash": exploration.spec_hash,
        "concrete_states": fts.states.len(),
        "quotient_states": synth.abstract_sys.states.len(),
        "rounds": synth.rounds,
        "spec": synth.admission.spec(),
        "verdict": synth.admission.verdict(),
        "abstract_system": synth.abstract_sys,
    });
    emit_json(out, &payload)?;
    Ok(0)
}

fn read_text(path: &PathBuf) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))
}

fn emit_json(out: Option<PathBuf>, value: &Value) -> Result<(), String> {
    let body = canonical_json(value);
    match out {
        Some(path) => {
            fs::write(&path, &body).map_err(|e| format!("write {}: {e}", path.display()))
        }
        None => {
            println!("{body}");
            Ok(())
        }
    }
}
