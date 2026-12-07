use ik::declarative::compile::compile;
use ik::declarative::explore::{explore_graph, Bounds, CaseCorpus};
use ik::declarative::region::parse_source;
use ik::quotient::{
    checker_sha256, contract_sha256, verify_quotient, FiniteTransitionSystem, ObstructionKind,
    OutcomeFilter, QuotientSpecV1, ReductionKind, AUTHORITY_NONE, QUOTIENT_SCHEMA,
};
use serde_json::json;
use std::collections::BTreeMap;

const SCHEMA2_PARALLEL_COMPOUND: &str = r#"
schema_version = 2
machine_id = "parallel_compound"
machine_version = 1

[regions.power.states.grinding]
initial = true
[regions.power.states.brewing]
[regions.power.states.off]
terminal = true

[regions.power.commands.finish_grinding]
from = ["grinding"]
to = "brewing"

[regions.power.parent]
name = "on"
children = ["grinding", "brewing"]

[regions.power.parent.commands.power_off]
from = ["on"]
to = "off"

[regions.mode.states.normal]
initial = true
[regions.mode.states.eco]

[regions.mode.commands.sync_mode]
from = ["normal", "eco"]
to = "eco"

[commands.emergency_shutdown]
from = { power = ["grinding", "brewing"], mode = ["normal", "eco"] }
to = { power = "off", mode = "normal" }
"#;

const SCHEMA1_ABSTRACT_POWER: &str = r#"
schema_version = 1
machine_id = "abstract_power"
machine_version = 1

[states.grinding]
initial = true
[states.brewing]
[states.off]
terminal = true

[commands.finish_grinding]
from = ["grinding"]
to = "brewing"

[commands.power_off]
from = ["grinding", "brewing"]
to = "off"

[commands.emergency_shutdown]
from = ["grinding", "brewing"]
to = "off"
"#;

#[test]
fn quotient_preserves_lowered_schema2_compound_parallel_and_joint_transitions() {
    let concrete_src = parse_source(SCHEMA2_PARALLEL_COMPOUND).expect("valid schema-2 source");
    let abstract_src = parse_source(SCHEMA1_ABSTRACT_POWER).expect("valid schema-1 source");

    let concrete =
        FiniteTransitionSystem::from_definition(&concrete_src.definition).expect("concrete fts");
    let mut abstract_sys =
        FiniteTransitionSystem::from_definition(&abstract_src.definition).expect("abstract fts");
    // `sync_mode` is a silent self-loop at each abstract `power` state.
    for q in ["grinding", "brewing", "off"] {
        abstract_sys
            .transitions
            .insert((q.to_string(), "sync_mode".to_string()), q.to_string());
    }

    // Quotient out the `mode` region (`normal__*` / `eco__*` -> `grinding` | `brewing` | `off`).
    assert!(concrete_src.regions.is_some());
    let mut state_map = BTreeMap::new();
    for state_label in &concrete.states {
        let q = if state_label.ends_with("__grinding") {
            "grinding"
        } else if state_label.ends_with("__brewing") {
            "brewing"
        } else if state_label.ends_with("__off") || state_label == "off" {
            "off"
        } else {
            panic!("unexpected product state `{state_label}`");
        };
        state_map.insert(state_label.clone(), q.to_string());
    }

    // In schema-2, `off` in `power` is terminal, so `sync_mode` is not enabled at `*_off`.
    // Wait: `sync_mode` is enabled at `normal__grinding`, `eco__grinding`, `normal__brewing`, `eco__brewing`.
    // Map `sync_mode` -> `noop_mode` (self-loop on `grinding` and `brewing`? No, `noop_mode` has single `to`,
    // so use `sync_mode` outcomes in abstract_sys!).
    let mut event_map = BTreeMap::new();
    event_map.insert("sync_mode".to_string(), "sync_mode".to_string());

    let mut spec = QuotientSpecV1::new("c_spec", "c_graph", "a_spec", "a_graph", state_map);
    spec.event_map = Some(event_map);

    let admission = verify_quotient(&concrete, &abstract_sys, &spec)
        .expect("compound/parallel/joint quotient must be preserved");
    assert!(admission.verdict().preserved);
    assert_eq!(admission.verdict().schema, QUOTIENT_SCHEMA);
    assert_eq!(admission.verdict().authority, AUTHORITY_NONE);
    assert!(admission.verdict().obstructions.is_empty());
    assert_eq!(admission.verdict().quotient_states, 3);
    assert!(admission.verdict().checked_transitions >= 6);

    // Gate S1/S2/S3 recovery safety and R1 per-schedule reachability behind admission.
    let s1 = admission.admit_reduction(ReductionKind::S1RecoverySafety);
    let s2 = admission.admit_reduction(ReductionKind::S2RecoverySafety);
    let s3 = admission.admit_reduction(ReductionKind::S3RecoverySafety);
    let r1 = admission.admit_reduction(ReductionKind::R1PerScheduleReachability);
    assert_eq!(s1.kind(), ReductionKind::S1RecoverySafety);
    assert_eq!(s2.kind(), ReductionKind::S2RecoverySafety);
    assert_eq!(s3.kind(), ReductionKind::S3RecoverySafety);
    assert_eq!(r1.kind(), ReductionKind::R1PerScheduleReachability);
    assert_eq!(s1.checker_sha256(), checker_sha256());
    assert_eq!(r1.contract_sha256(), contract_sha256());
    assert_eq!(checker_sha256().len(), 64);
    assert_eq!(contract_sha256().len(), 64);
}

#[test]
fn quotient_refutes_two_state_divergence_with_concrete_obstruction() {
    // Concrete states `a1` and `a2` both map to quotient `q_a`, but on `step`
    // `a1 -> q_b` while `a2 -> q_c`: must emit TwoStateDivergence.
    let concrete_states = ["a1", "a2", "b", "c"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let mut concrete_tx = BTreeMap::new();
    concrete_tx.insert(("a1".to_string(), "step".to_string()), "b".to_string());
    concrete_tx.insert(("a2".to_string(), "step".to_string()), "c".to_string());
    let concrete = FiniteTransitionSystem {
        initial: "a1".to_string(),
        states: concrete_states,
        terminals: Default::default(),
        transitions: concrete_tx,
    };

    let abstract_sys = FiniteTransitionSystem {
        initial: "q_a".to_string(),
        states: ["q_a", "q_b", "q_c"].into_iter().map(str::to_string).collect(),
        terminals: Default::default(),
        transitions: BTreeMap::from([(
            ("q_a".to_string(), "step".to_string()),
            "q_b".to_string(),
        )]),
    };

    let state_map = BTreeMap::from([
        ("a1".to_string(), "q_a".to_string()),
        ("a2".to_string(), "q_a".to_string()),
        ("b".to_string(), "q_b".to_string()),
        ("c".to_string(), "q_c".to_string()),
    ]);
    let spec = QuotientSpecV1::new("c", "cg", "a", "ag", state_map);

    let err = verify_quotient(&concrete, &abstract_sys, &spec)
        .expect_err("diverging quotient fiber must be refuted");
    assert!(!err.verdict.preserved);
    assert!(err
        .verdict
        .obstructions
        .iter()
        .any(|o| o.kind == ObstructionKind::TwoStateDivergence
            && o.quotient_state == "q_a"
            && o.event == "step"
            && o.state_a == "a1"
            && o.state_b.as_deref() == Some("a2")));
    assert!(err
        .verdict
        .obstructions
        .iter()
        .any(|o| o.kind == ObstructionKind::CommutingSquareMismatch));
}

#[test]
fn quotient_checks_ik_graph_v1_json_and_rejects_non_none_authority() {
    let concrete_src = parse_source(SCHEMA1_ABSTRACT_POWER).expect("valid schema-1");
    let compiled = compile(concrete_src.definition).expect("compile");
    let (_exp, graph) = explore_graph(
        &compiled,
        &CaseCorpus::new(),
        Bounds {
            max_nodes: 32,
            max_depth: 8,
        },
    );

    let fts_from_rt =
        FiniteTransitionSystem::from_runtime_graph(&graph, OutcomeFilter::CommittedOnly);
    let graph_json = json!({
        "schema": "ik.graph.v1",
        "initial": graph.initial,
        "nodes": graph.nodes,
        "edges": graph.edges,
    });
    let fts_from_json =
        FiniteTransitionSystem::from_graph_json(&graph_json, OutcomeFilter::CommittedOnly)
            .expect("parse ik.graph.v1");
    assert_eq!(fts_from_rt, fts_from_json);

    // Identity quotient over ik.graph.v1 must pass, unless authority != "none".
    let id_map: BTreeMap<String, String> = fts_from_json
        .states
        .iter()
        .map(|s| (s.clone(), s.clone()))
        .collect();
    let mut spec = QuotientSpecV1::new("c", "cg", "c", "cg", id_map);
    assert!(verify_quotient(&fts_from_json, &fts_from_json, &spec).is_ok());

    spec.authority = "forged".to_string();
    let err = verify_quotient(&fts_from_json, &fts_from_json, &spec)
        .expect_err("non-none authority on serialized envelope must be rejected");
    assert!(err.reason.contains("authority=\"none\""));
}

#[test]
fn quotient_cli_returns_zero_on_preserved_and_one_on_refuted() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let concrete_path = tmp.path().join("concrete.json");
    let abstract_path = tmp.path().join("abstract.json");
    let spec_path = tmp.path().join("spec.json");
    let out_path = tmp.path().join("verdict.json");

    let concrete_json = json!({
        "schema": "ik.graph.v1",
        "initial": "a1",
        "nodes": [
            { "id": "a1", "terminal": false },
            { "id": "a2", "terminal": false },
            { "id": "b", "terminal": true }
        ],
        "edges": [
            { "from": "a1", "command": "go", "to": "b", "outcome": "committed" },
            { "from": "a2", "command": "go", "to": "b", "outcome": "committed" }
        ]
    });
    let abstract_json = json!({
        "schema": "ik.graph.v1",
        "initial": "qa",
        "nodes": [
            { "id": "qa", "terminal": false },
            { "id": "qb", "terminal": true }
        ],
        "edges": [
            { "from": "qa", "command": "go", "to": "qb", "outcome": "committed" }
        ]
    });
    let spec = QuotientSpecV1::new(
        "c",
        "cg",
        "a",
        "ag",
        BTreeMap::from([
            ("a1".to_string(), "qa".to_string()),
            ("a2".to_string(), "qa".to_string()),
            ("b".to_string(), "qb".to_string()),
        ]),
    );

    std::fs::write(&concrete_path, concrete_json.to_string()).expect("write concrete");
    std::fs::write(&abstract_path, abstract_json.to_string()).expect("write abstract");
    std::fs::write(&spec_path, serde_json::to_string(&spec).unwrap()).expect("write spec");

    let args: Vec<String> = [
        "check",
        "--concrete",
        concrete_path.to_str().unwrap(),
        "--abstract",
        abstract_path.to_str().unwrap(),
        "--spec",
        spec_path.to_str().unwrap(),
        "--out",
        out_path.to_str().unwrap(),
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    assert_eq!(ik::quotient_cli::run(&args), 0);
    let written: ik::quotient::QuotientVerdictV1 =
        serde_json::from_str(&std::fs::read_to_string(&out_path).unwrap()).unwrap();
    assert!(written.preserved);

    // Mutate concrete edge to break bisimulation -> CLI must exit 1 with obstruction.
    let bad_concrete = json!({
        "schema": "ik.graph.v1",
        "initial": "a1",
        "nodes": [
            { "id": "a1", "terminal": false },
            { "id": "a2", "terminal": false },
            { "id": "b", "terminal": true }
        ],
        "edges": [
            { "from": "a1", "command": "go", "to": "b", "outcome": "committed" },
            { "from": "a2", "command": "go", "to": "a2", "outcome": "committed" }
        ]
    });
    std::fs::write(&concrete_path, bad_concrete.to_string()).expect("write bad concrete");
    assert_eq!(ik::quotient_cli::run(&args), 1);
    let refuted: ik::quotient::QuotientVerdictV1 =
        serde_json::from_str(&std::fs::read_to_string(&out_path).unwrap()).unwrap();
    assert!(!refuted.preserved);
    assert!(!refuted.obstructions.is_empty());
}
