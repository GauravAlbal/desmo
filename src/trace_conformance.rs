//! Runtime trace conformance verifier.
//!
//! Checks observed runtime or property-test execution traces directly against a
//! [`CompiledMachine`] and (optionally) a certified [`QuotientAdmission`], closing
//! the domain-encoder trust gap between model verification and runtime execution.
//! Pure, zero-filesystem, `wasm32`-ready.

use crate::declarative::compile::CompiledMachine;
use crate::effect::EffectStatus;
use crate::machine::{Decision, Machine};
use crate::quotient::{QuotientAdmission, AUTHORITY_NONE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// One observed runtime step to verify against the authoritative machine model.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ObservedStepV1 {
    pub command: String,
    #[serde(default)]
    pub args: Value,
    pub expected_state: String,
    pub expected_committed: bool,
}

/// Trace conformance report (`authority: "none"`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraceConformanceReportV1 {
    pub schema: String,
    pub authority: String,
    pub conformed: bool,
    pub checked_steps: usize,
    pub quotient_checked: bool,
    pub mismatch: Option<String>,
}

/// Replay `steps` against `machine` starting from its initial state, and optionally
/// verify that every committed step also commutes under `admission`.
pub fn check_trace_conformance(
    machine: &CompiledMachine,
    steps: &[ObservedStepV1],
    admission: Option<&QuotientAdmission>,
) -> TraceConformanceReportV1 {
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

        if let Some(adm) = admission.filter(|_| actual_committed) {
            if !adm.verdict().preserved {
                return mismatch_report(
                    checked,
                    true,
                    format!(
                        "step {idx} (`{}` -> `{actual_label}`): quotient admission not preserved",
                        state_label(&state)
                    ),
                );
            }
        }

        state = next_state;
        checked += 1;
    }

    TraceConformanceReportV1 {
        schema: "ik.trace_conformance.v1".to_string(),
        authority: AUTHORITY_NONE.to_string(),
        conformed: true,
        checked_steps: checked,
        quotient_checked,
        mismatch: None,
    }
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
        schema: "ik.trace_conformance.v1".to_string(),
        authority: AUTHORITY_NONE.to_string(),
        conformed: false,
        checked_steps,
        quotient_checked,
        mismatch: Some(msg),
    }
}
