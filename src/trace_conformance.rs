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
