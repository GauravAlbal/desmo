use ik::declarative::compile::compile;
use ik::declarative::explore::{explore_graph, Bounds, CaseCorpus};
use ik::declarative::region::parse_source;
use ik::quotient::{
    checker_sha256, contract_sha256, fts_from_definition, fts_from_runtime_graph, verify_quotient,
    FiniteTransitionSystem, ObstructionKind, OutcomeFilter, QuotientSpecV1, QuotientVerdictV1,
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const SCHEMA2_PARALLEL_COMPOUND: &str = r#"
schema_version = 2
machine_id = "coffee_parallel"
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
    let compiled = compile(concrete_src.definition).expect("compile concrete");
    let (_exp, graph) = explore_graph(
        &compiled,
        &CaseCorpus::new(),
        Bounds {
            max_nodes: 64,
            max_depth: 16,
        },
    );
    let concrete =
        fts_from_runtime_graph(&graph, OutcomeFilter::CommittedOnly).expect("concrete fts");

    let abstract_src = parse_source(SCHEMA1_ABSTRACT_POWER).expect("valid schema-1 source");
    let mut abstract_sys =
        fts_from_definition(&abstract_src.definition).expect("abstract fts");
    for q in ["grinding", "brewing", "off"] {
        abstract_sys
            .transitions
            .insert((q.to_string(), "sync_mode".to_string()), q.to_string());
    }

    let mut state_map = BTreeMap::new();
    for node in &graph.nodes {
        let q = if node.label.ends_with("__grinding") {
            "grinding"
        } else if node.label.ends_with("__brewing") {
            "brewing"
        } else if node.label.ends_with("__off") || node.label == "off" {
            "off"
        } else {
            panic!("unexpected product state `{}` ({})", node.label, node.id);
        };
        state_map.insert(node.id.clone(), q.to_string());
    }

    let spec = QuotientSpecV1::new(
        "schema2_coffee",
        concrete.graph_sha256(),
        "schema1_abstract_power",
        abstract_sys.graph_sha256(),
        state_map,
    );

    let admission =
        verify_quotient(&concrete, &abstract_sys, &spec).expect("quotient must be preserved");
    assert!(admission.verdict().preserved);
    assert_eq!(admission.verdict().authority, "none");
    assert_eq!(admission.verdict().checker_sha256, checker_sha256());
    assert_eq!(admission.verdict().contract_sha256, contract_sha256());
    assert_eq!(admission.verdict().quotient_states, 3);
}

#[test]
fn quotient_refutes_two_state_divergence_spurious_edge_terminal_and_digest_mismatch() {
    let concrete = FiniteTransitionSystem {
        initial: "a1".to_string(),
        states: ["a1", "a2", "b"].into_iter().map(str::to_string).collect(),
        terminals: BTreeSet::from(["b".to_string()]),
        transitions: BTreeMap::from([
            (("a1".to_string(), "go".to_string()), "b".to_string()),
            (("a2".to_string(), "go".to_string()), "a2".to_string()),
        ]),
    };
    let abstract_sys = FiniteTransitionSystem {
        initial: "qa".to_string(),
        states: ["qa", "qb"].into_iter().map(str::to_string).collect(),
        terminals: BTreeSet::from(["qb".to_string()]),
        transitions: BTreeMap::from([(("qa".to_string(), "go".to_string()), "qb".to_string())]),
    };
    let state_map = BTreeMap::from([
        ("a1".to_string(), "qa".to_string()),
        ("a2".to_string(), "qa".to_string()),
        ("b".to_string(), "qb".to_string()),
    ]);
    let spec = QuotientSpecV1::new(
        "c",
        concrete.graph_sha256(),
        "a",
        abstract_sys.graph_sha256(),
        state_map.clone(),
    );

    let err = verify_quotient(&concrete, &abstract_sys, &spec).expect_err("must refute");
    assert!(err
        .verdict
        .obstructions
        .iter()
        .any(|o| o.kind == ObstructionKind::TwoStateDivergence));

    // Spurious abstract edge must be refuted.
    let bisim_concrete = FiniteTransitionSystem {
        initial: "a1".to_string(),
        states: ["a1", "b"].into_iter().map(str::to_string).collect(),
        terminals: BTreeSet::from(["b".to_string()]),
        transitions: BTreeMap::from([(("a1".to_string(), "go".to_string()), "b".to_string())]),
    };
    let spurious_abs = FiniteTransitionSystem {
        initial: "qa".to_string(),
        states: ["qa", "qb"].into_iter().map(str::to_string).collect(),
        terminals: BTreeSet::from(["qb".to_string()]),
        transitions: BTreeMap::from([
            (("qa".to_string(), "go".to_string()), "qb".to_string()),
            (("qb".to_string(), "ghost".to_string()), "qa".to_string()),
        ]),
    };
    let sm2 = BTreeMap::from([
        ("a1".to_string(), "qa".to_string()),
        ("b".to_string(), "qb".to_string()),
    ]);
    let spec2 = QuotientSpecV1::new(
        "c",
        bisim_concrete.graph_sha256(),
        "a",
        spurious_abs.graph_sha256(),
        sm2.clone(),
    );
    let err_spurious = verify_quotient(&bisim_concrete, &spurious_abs, &spec2).expect_err("spurious");
    assert!(err_spurious
        .verdict
        .obstructions
        .iter()
        .any(|o| o.kind == ObstructionKind::SpuriousAbstractTransition));

    // Non-terminal -> terminal collapse must be refuted (two-way terminal preservation).
    let term_abs = FiniteTransitionSystem {
        initial: "qa".to_string(),
        states: ["qa", "qb"].into_iter().map(str::to_string).collect(),
        terminals: BTreeSet::from(["qa".to_string(), "qb".to_string()]),
        transitions: BTreeMap::from([(("qa".to_string(), "go".to_string()), "qb".to_string())]),
    };
    let spec_term = QuotientSpecV1::new(
        "c",
        bisim_concrete.graph_sha256(),
        "a",
        term_abs.graph_sha256(),
        sm2.clone(),
    );
    let err_term = verify_quotient(&bisim_concrete, &term_abs, &spec_term).expect_err("terminal");
    assert!(err_term
        .verdict
        .obstructions
        .iter()
        .any(|o| o.kind == ObstructionKind::TerminalMismatch));

    // Wrong graph_sha256 must be refuted.
    let bad_digest_spec = QuotientSpecV1::new("c", "wrong_hash", "a", abstract_sys.graph_sha256(), state_map);
    let err_digest = verify_quotient(&concrete, &abstract_sys, &bad_digest_spec).expect_err("digest");
    assert!(err_digest
        .verdict
        .obstructions
        .iter()
        .any(|o| o.kind == ObstructionKind::GraphDigestMismatch));
}

#[test]
fn lowering_fails_closed_on_guarded_and_nondeterministic_inputs() {
    let guarded = parse_source(SCHEMA2_PARALLEL_COMPOUND).expect("schema2");
    assert!(fts_from_definition(&guarded.definition).is_err());

    let nondet_graph = json!({
        "schema": "ik.graph.v1",
        "initial": "a",
        "nodes": [{ "id": "a", "terminal": false }, { "id": "b", "terminal": true }],
        "edges": [
            { "from": "a", "command": "go", "to": "b", "outcome": "committed" },
            { "from": "a", "command": "go", "to": "a", "outcome": "committed" }
        ]
    });
    assert!(FiniteTransitionSystem::from_graph_json(&nondet_graph, OutcomeFilter::CommittedOnly).is_err());
}

#[test]
fn quotient_cli_check_and_synthesize_work_end_to_end() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let concrete_path = tmp.path().join("concrete.json");
    let abstract_path = tmp.path().join("abstract.json");
    let spec_path = tmp.path().join("spec.json");
    let out_path = tmp.path().join("verdict.json");
    let machine_path = tmp.path().join("machine.ik.toml");
    let synth_out = tmp.path().join("synth.json");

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
    let c_fts = FiniteTransitionSystem::from_graph_json(&concrete_json, OutcomeFilter::CommittedOnly).unwrap();
    let a_fts = FiniteTransitionSystem::from_graph_json(&abstract_json, OutcomeFilter::CommittedOnly).unwrap();
    let spec = QuotientSpecV1::new(
        "c",
        c_fts.graph_sha256(),
        "a",
        a_fts.graph_sha256(),
        BTreeMap::from([
            ("a1".to_string(), "qa".to_string()),
            ("a2".to_string(), "qa".to_string()),
            ("b".to_string(), "qb".to_string()),
        ]),
    );

    std::fs::write(&concrete_path, concrete_json.to_string()).unwrap();
    std::fs::write(&abstract_path, abstract_json.to_string()).unwrap();
    std::fs::write(&spec_path, serde_json::to_string(&spec).unwrap()).unwrap();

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
    let written: QuotientVerdictV1 =
        serde_json::from_str(&std::fs::read_to_string(&out_path).unwrap()).unwrap();
    assert!(written.preserved);

    std::fs::write(&machine_path, SCHEMA2_PARALLEL_COMPOUND).unwrap();
    let synth_args: Vec<String> = [
        "synthesize",
        machine_path.to_str().unwrap(),
        "--out",
        synth_out.to_str().unwrap(),
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    assert_eq!(ik::quotient_cli::run(&synth_args), 0);
    let synth_doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&synth_out).unwrap()).unwrap();
    assert_eq!(synth_doc["verdict"]["preserved"], true);
    assert_eq!(synth_doc["quotient_states"], 3);
}

#[test]
fn tcb_source_sha256_covers_every_rs_file_in_contract_and_verify() {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    for (crate_dir, fn_name) in [
        ("crates/desmo-contract/src", "contract_sha256"),
        ("crates/desmo-verify/src", "checker_sha256"),
    ] {
        let dir = manifest_dir.join(crate_dir);
        let lib_text = std::fs::read_to_string(dir.join("lib.rs")).expect("read lib.rs");
        for entry in std::fs::read_dir(&dir).expect("read src dir") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                let name = path.file_name().and_then(|n| n.to_str()).unwrap();
                assert!(
                    lib_text.contains(&format!("include_bytes!(\"{name}\")")),
                    "{fn_name} in {crate_dir}/lib.rs omitted `{name}`"
                );
            }
        }
    }
}
