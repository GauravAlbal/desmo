//! Runtime trace conformance verifier.
//!
//! Checks observed runtime or property-test execution traces directly against a
//! [`CompiledMachine`] and (optionally) a certified [`QuotientAdmission`], verifying
//! every committed step's concrete-to-quotient commuting square and binding the
//! admission's `concrete_graph_sha256` to the machine's explored graph.

use crate::declarative::compile::CompiledMachine;
use crate::declarative::explore::{explore_graph, Bounds, CaseCorpus, RuntimeGraph};
use crate::declarative::profile::{DEFAULT_MAX_DEPTH, DEFAULT_MAX_NODES};
use crate::effect::EffectStatus;
use crate::machine::{Decision, Machine};
use crate::quotient::fts_from_runtime_graph;
pub use desmo_verify::{ObservedStepV1, TraceConformanceReportV1};
use desmo_verify::{QuotientAdmission, AUTHORITY_NONE, TRACE_CONFORMANCE_SCHEMA};
use serde_json::{json, Value};

/// Replay `steps` against `machine` starting from its initial state, and when
/// `admission` is supplied:
/// 1. Verify `admission.spec().concrete_graph_sha256` matches `machine`'s explored graph.
/// 2. Verify every committed step `(prev_state, command, next_state)` commutes in
///    `admission.abstract_sys()` under `state_map` and `event_map`.
pub fn check_trace_conformance(
    machine: &CompiledMachine,
    steps: &[ObservedStepV1],
    admission: Option<&QuotientAdmission>,
) -> TraceConformanceReportV1 {
    let bound_graph = match admission {
        Some(adm) => match verify_admission_binding(machine, adm) {
            Ok(g) => Some(g),
            Err(msg) => return mismatch_report(0, true, msg),
        },
        None => None,
    };

    let mut state = machine.initial_state();
    let mut checked = 0usize;
    let quotient_checked = admission.is_some();

    for (idx, step) in steps.iter().enumerate() {
        let (actual_committed, next_state) = step_machine(machine, &state, step);
        let actual_label = state_label(&next_state);
        if actual_committed != step.expected_committed || actual_label != step.expected_state {
            return mismatch_report(
                checked,
                quotient_checked,
                format!(
                    "step {idx} (`{}`): expected committed={} state=`{}`, got committed={} state=`{actual_label}`",
                    step.command, step.expected_committed, step.expected_state, actual_committed
                ),
            );
        }

        if let (Some(adm), Some(graph)) = (admission.filter(|_| actual_committed), bound_graph.as_ref()) {
            if let Err(msg) =
                check_step_commutes(idx, graph, &state, &step.command, &next_state, adm)
            {
                return mismatch_report(checked, true, msg);
            }
        }

        state = next_state;
        checked += 1;
    }

    TraceConformanceReportV1 {
        schema: TRACE_CONFORMANCE_SCHEMA.to_string(),
        authority: AUTHORITY_NONE.to_string(),
        conformed: true,
        checked_steps: checked,
        quotient_checked,
        mismatch: None,
    }
}

fn verify_admission_binding(
    machine: &CompiledMachine,
    adm: &QuotientAdmission,
) -> Result<RuntimeGraph, String> {
    let bounds = Bounds {
        max_nodes: DEFAULT_MAX_NODES,
        max_depth: DEFAULT_MAX_DEPTH,
    };
    let (_exp, graph) = explore_graph(machine, &CaseCorpus::new(), bounds);
    let fts = fts_from_runtime_graph(&graph, adm.spec().outcome_filter)?;
    let actual_hash = fts.graph_sha256();
    if adm.spec().concrete_graph_sha256 != actual_hash {
        return Err(format!(
            "quotient admission concrete_graph_sha256 `{}` does not match machine graph `{actual_hash}`",
            adm.spec().concrete_graph_sha256
        ));
    }
    Ok(graph)
}

fn node_id_for<'a>(graph: &'a RuntimeGraph, state: &Value) -> Result<&'a str, String> {
    let label = state
        .get("state")
        .and_then(Value::as_str)
        .ok_or_else(|| "state missing `state` string".to_string())?;
    let obj = state
        .as_object()
        .ok_or_else(|| "state must be JSON object".to_string())?;
    for node in &graph.nodes {
        if node.label == label
            && node
                .facts
                .as_object()
                .is_some_and(|m| m.iter().all(|(k, v)| obj.get(k) == Some(v)))
        {
            return Ok(&node.id);
        }
    }
    Err(format!("state `{label}` not found in bound RuntimeGraph"))
}

fn check_step_commutes(
    idx: usize,
    graph: &RuntimeGraph,
    prev_state: &Value,
    command: &str,
    next_state: &Value,
    adm: &QuotientAdmission,
) -> Result<(), String> {
    let prev_id = node_id_for(graph, prev_state)?;
    let next_id = node_id_for(graph, next_state)?;
    let spec = adm.spec();
    let q_prev = spec
        .state_map
        .get(prev_id)
        .ok_or_else(|| format!("step {idx}: concrete node `{prev_id}` missing from state_map"))?;
    let q_next = spec
        .state_map
        .get(next_id)
        .ok_or_else(|| format!("step {idx}: concrete node `{next_id}` missing from state_map"))?;
    let abs_ev = spec.map_event(command);
    let abs_target = adm
        .abstract_sys()
        .transitions
        .get(&(q_prev.clone(), abs_ev.to_string()))
        .ok_or_else(|| {
            format!(
                "step {idx}: abstract transition H(`{q_prev}`, `{abs_ev}`) missing for concrete ({prev_id}, {command}) -> {next_id}"
            )
        })?;
    if abs_target != q_next {
        return Err(format!(
            "step {idx}: quotient commuting mismatch: G({next_id})=`{q_next}` != H(`{q_prev}`, `{abs_ev}`)=`{abs_target}`"
        ));
    }
    Ok(())
}

fn step_machine(
    machine: &CompiledMachine,
    state: &Value,
    step: &ObservedStepV1,
) -> (bool, Value) {
    let args = if step.args.is_null() {
        json!({})
    } else {
        step.args.clone()
    };
    let req = json!({ "name": step.command, "args": args });
    match machine.decide(state, None, &EffectStatus::None, &req) {
        Ok(Decision::Emit { event, .. }) => match machine.apply(state, &event) {
            Ok(applied) => (true, applied.state),
            Err(_) => (false, state.clone()),
        },
        Ok(Decision::Noop { .. }) | Err(_) => (false, state.clone()),
    }
}

fn state_label(state: &Value) -> String {
    state
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("<missing>")
        .to_string()
}

fn mismatch_report(
    checked_steps: usize,
    quotient_checked: bool,
    msg: String,
) -> TraceConformanceReportV1 {
    TraceConformanceReportV1 {
        schema: TRACE_CONFORMANCE_SCHEMA.to_string(),
        authority: AUTHORITY_NONE.to_string(),
        conformed: false,
        checked_steps,
        quotient_checked,
        mismatch: Some(msg),
    }
}

fn trace_value_to_json(val: &desmo_trace::TraceValue) -> Value {
    match val {
        desmo_trace::TraceValue::Null => Value::Null,
        desmo_trace::TraceValue::Bool(b) => Value::Bool(*b),
        desmo_trace::TraceValue::Int(n) => json!(n),
        desmo_trace::TraceValue::Number(raw) => {
            serde_json::from_str::<Value>(raw).unwrap_or(Value::Null)
        }
        desmo_trace::TraceValue::Str(s) => Value::String(s.clone()),
        desmo_trace::TraceValue::Array(items) => {
            Value::Array(items.iter().map(trace_value_to_json).collect())
        }
        desmo_trace::TraceValue::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                out.insert(k.clone(), trace_value_to_json(v));
            }
            Value::Object(out)
        }
    }
}

fn trace_usage() -> &'static str {
    "usage: ik trace check <machine.ik.toml> --trace <file.json|jsonl> [--require-all-actions] [--require-all-fields] [--json]"
}

pub fn run_trace_cli(args: &[String]) -> i32 {
    if args.is_empty() || args[0] != "check" {
        eprintln!("{}", trace_usage());
        return 2;
    }

    let mut machine_path: Option<String> = None;
    let mut trace_path: Option<String> = None;
    let mut require_all_actions = false;
    let mut require_all_fields = false;
    let mut json_out = false;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--trace" => {
                i += 1;
                if i >= args.len() {
                    eprintln!("--trace requires a file path\n{}", trace_usage());
                    return 2;
                }
                trace_path = Some(args[i].clone());
            }
            "--require-all-actions" => require_all_actions = true,
            "--require-all-fields" => require_all_fields = true,
            "--json" => json_out = true,
            "--help" | "-h" => {
                println!("{}", trace_usage());
                return 0;
            }
            flag if flag.starts_with('-') => {
                eprintln!("unknown flag: {flag}\n{}", trace_usage());
                return 2;
            }
            pos if machine_path.is_none() => machine_path = Some(pos.to_string()),
            extra => {
                eprintln!("unexpected argument: {extra}\n{}", trace_usage());
                return 2;
            }
        }
        i += 1;
    }

    let (Some(machine_path), Some(trace_path)) = (machine_path, trace_path) else {
        eprintln!("machine path and --trace are required\n{}", trace_usage());
        return 2;
    };

    let machine = match crate::declarative::compile::load_def(std::path::Path::new(&machine_path)) {
        Ok(m) => m,
        Err(errs) => {
            eprintln!("failed to load machine `{machine_path}`: {}", errs.join("; "));
            return 2;
        }
    };

    let raw_trace = match std::fs::read_to_string(&trace_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to read trace `{trace_path}`: {e}");
            return 2;
        }
    };

    let steps = match desmo_trace::parse_trace(&raw_trace) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed to parse trace `{trace_path}`: {e}");
            return 2;
        }
    };

    let v1_steps: Vec<ObservedStepV1> = steps
        .iter()
        .map(|s| {
            let mut args_map = serde_json::Map::new();
            for (k, v) in &s.args {
                args_map.insert(k.clone(), trace_value_to_json(v));
            }
            ObservedStepV1 {
                command: s.command.clone(),
                args: Value::Object(args_map),
                expected_state: s.expected_state.clone(),
                expected_committed: s.expected_committed,
            }
        })
        .collect();

    let conformance = check_trace_conformance(&machine, &v1_steps, None);
    let coverage = desmo_trace::check_coverage(
        &steps,
        &desmo_trace::CoverageSpec {
            required_actions: machine.command_names(),
            required_fields: machine.field_names(),
            require_all_actions,
            require_all_fields,
        },
    );

    let ok = conformance.conformed && coverage.ok;
    if json_out {
        let coverage_val: Value =
            serde_json::from_str(&coverage.to_json_string()).unwrap_or(Value::Null);
        println!(
            "{}",
            json!({
                "ok": ok,
                "conformance": conformance,
                "coverage": coverage_val,
            })
        );
    } else if ok {
        println!(
            "ok: {} steps conformed ({} actions seen)",
            conformance.checked_steps,
            coverage.seen_actions.len()
        );
    } else {
        if let Some(msg) = &conformance.mismatch {
            eprintln!("conformance mismatch: {msg}");
        }
        if !coverage.missing_actions.is_empty() {
            eprintln!("missing actions: {}", coverage.missing_actions.join(", "));
        }
        for (idx, missing) in &coverage.missing_fields_by_step {
            eprintln!("step {idx} missing fields: {}", missing.join(", "));
        }
    }

    if ok {
        0
    } else {
        1
    }
}
