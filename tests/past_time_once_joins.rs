use std::collections::BTreeMap;

use ik::declarative::compile::parse_and_compile;
use ik::declarative::expr::{self, EvalCtx};
use ik::effect::EffectStatus;
use ik::machine::{Decision, Machine};
use serde_json::{json, Value};

#[test]
fn eval_past_time_supports_once_joins_across_trace_history() {
    let parsed = expr::parse("once(state == 'approved') && once(signed == true)")
        .expect("parse past-time once join");

    let empty_args = BTreeMap::new();
    let f0 = BTreeMap::from([("signed".to_string(), Value::Bool(false))]);
    let f1 = BTreeMap::from([("signed".to_string(), Value::Bool(true))]);
    let f2 = BTreeMap::from([("signed".to_string(), Value::Bool(false))]);

    fn mk<'a>(
        facts: &'a BTreeMap<String, Value>,
        args: &'a BTreeMap<String, Value>,
        state: &'a str,
    ) -> EvalCtx<'a> {
        EvalCtx {
            facts,
            args,
            state,
            effect: None,
        }
    }

    // Before `approved` is reached, join is false.
    assert!(!expr::eval_past_time(
        &parsed,
        &[mk(&f0, &empty_args, "draft"), mk(&f1, &empty_args, "draft")]
    )
    .expect("eval"));
    // At `published`, `signed == true` held at step 1 and `state == 'approved'` held at step 2!
    assert!(expr::eval_past_time(
        &parsed,
        &[
            mk(&f0, &empty_args, "draft"),
            mk(&f1, &empty_args, "draft"),
            mk(&f2, &empty_args, "approved"),
            mk(&f2, &empty_args, "published"),
        ]
    )
    .expect("eval"));
    // If `signed` was never true, join stays false even after `approved`.
    assert!(!expr::eval_past_time(
        &parsed,
        &[
            mk(&f0, &empty_args, "draft"),
            mk(&f0, &empty_args, "draft"),
            mk(&f2, &empty_args, "approved"),
            mk(&f2, &empty_args, "published"),
        ]
    )
    .expect("eval"));
}

fn step(machine: &ik::declarative::compile::CompiledMachine, state: &Value, cmd: &str) -> Result<Value, String> {
    let req = json!({ "name": cmd, "args": {} });
    match machine.decide(state, None, &EffectStatus::None, &req) {
        Ok(Decision::Emit { event, .. }) => machine
            .apply(state, &event)
            .map(|o| o.state)
            .map_err(|e| e.message),
        Ok(Decision::Noop { .. }) => Err("noop".into()),
        Err(e) => Err(e.message),
    }
}

#[test]
fn compiled_machine_enforces_past_time_once_join_invariant() {
    let toml = r#"
schema_version = 1
machine_id = "release_gate"
machine_version = 1
name = "ReleaseGate"

[facts]
signed = { type = "bool", policy = "replace", initial = false }

[states]
draft = { initial = true }
approved = {}
published = { terminal = true }

[commands.sign]
from = ["draft"]
to = "draft"
then = { signed = true }

[commands.approve]
from = ["draft"]
to = "approved"

[commands.publish]
from = ["draft", "approved"]
to = "published"

[invariants.must_have_been_approved_and_signed]
when = "state == 'published'"
assert = "once(state == 'approved') && once(signed == true)"
"#;
    let machine = parse_and_compile(toml).expect("compile release_gate");

    // 1. Direct publish from draft violates past-time once join invariant.
    let s0 = machine.initial_state();
    let bad = step(&machine, &s0, "publish");
    assert!(bad.is_err(), "direct publish without once(approved) && once(signed) must fail");

    // 2. Sign -> approve -> publish satisfies past-time once join invariant.
    let s1 = step(&machine, &s0, "sign").expect("sign");
    let s2 = step(&machine, &s1, "approve").expect("approve");
    let s3 = step(&machine, &s2, "publish").expect("publish");
    assert_eq!(s3["state"], "published");
}
