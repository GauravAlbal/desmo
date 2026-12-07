use ik::crash_minplus::{shortest_failing_crash_trace, CrashEdge, RecoveryLaw};
use ik::declarative::compile::compile;
use ik::declarative::region::parse_source;
use ik::quotient::{
    synthesize_coarsest_bisimulation, verify_por_independence, FiniteTransitionSystem,
};
use ik::trace_conformance::{check_trace_conformance, ObservedStepV1};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const PARALLEL_MACHINE: &str = r#"
schema_version = 2
machine_id = "parallel_cegar"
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
"#;

#[test]
fn cegar_synthesizes_coarsest_bisimulation_and_catches_asymmetric_mutation() {
    let src = parse_source(PARALLEL_MACHINE).expect("valid schema-2");
    let mut concrete = FiniteTransitionSystem::from_definition(&src.definition).expect("fts");

    // 6 concrete states (`normal`/`eco` x `grinding`/`brewing`/`off`), but `mode` is
    // bisimilarly redundant -> CEGAR should collapse 6 concrete states into 3 quotient states.
    let synth = synthesize_coarsest_bisimulation(&concrete, "spec1", "graph1", None)
        .expect("CEGAR must converge");
    assert!(synth.admission.verdict().preserved);
    assert_eq!(synth.abstract_sys.states.len(), 3);
    assert!(synth.cegar_rounds >= 2);

    // Deliberate mutation: break symmetry on `eco__grinding` by adding an extra `abort` edge.
    concrete.states.insert("aborted".to_string());
    concrete
        .transitions
        .insert(("eco__grinding".to_string(), "abort".to_string()), "aborted".to_string());

    let mutated = synthesize_coarsest_bisimulation(&concrete, "spec2", "graph2", None)
        .expect("CEGAR must separate asymmetric state");
    assert!(mutated.admission.verdict().preserved);
    assert_ne!(
        mutated.state_map["eco__grinding"], mutated.state_map["normal__grinding"],
        "CEGAR must split eco__grinding from normal__grinding after asymmetric mutation"
    );
}

#[test]
fn por_certifies_orthogonal_diamond_and_refutes_conflicting_mutation() {
    // Orthogonal 2x2 grid: `inc_a` changes A, `inc_b` changes B.
    let states: BTreeSet<String> = ["00", "10", "01", "11"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let mut tx = BTreeMap::new();
    tx.insert(("00".to_string(), "inc_a".to_string()), "10".to_string());
    tx.insert(("01".to_string(), "inc_a".to_string()), "11".to_string());
    tx.insert(("00".to_string(), "inc_b".to_string()), "01".to_string());
    tx.insert(("10".to_string(), "inc_b".to_string()), "11".to_string());

    let mut fts = FiniteTransitionSystem {
        initial: "00".to_string(),
        states,
        terminals: BTreeSet::from(["11".to_string()]),
        transitions: tx,
    };

    let pairs = vec![("inc_a".to_string(), "inc_b".to_string())];
    let admission = verify_por_independence(&fts, &pairs).expect("diamond must hold");
    assert!(admission.certificate().independent);
    assert_eq!(admission.certificate().checked_diamonds, 1);
    assert_eq!(admission.ample_events(&fts, "00").len(), 1);

    // Deliberate mutation: `inc_b` from `10` goes to `01` instead of `11`, breaking diamond.
    fts.transitions
        .insert(("10".to_string(), "inc_b".to_string()), "01".to_string());
    let err = verify_por_independence(&fts, &pairs).expect_err("broken diamond must be refuted");
    assert!(!err.certificate.independent);
    assert_eq!(err.certificate.obstructions[0].state, "00");
}

#[test]
fn runtime_trace_conformance_verifies_valid_run_and_catches_tampered_step() {
    let src = parse_source(PARALLEL_MACHINE).expect("valid schema-2");
    let fts = FiniteTransitionSystem::from_definition(&src.definition).expect("fts");
    let synth = synthesize_coarsest_bisimulation(&fts, "spec1", "graph1", None).expect("cegar");
    let compiled = compile(src.definition).expect("compile");

    let valid_trace = vec![
        ObservedStepV1 {
            command: "finish_grinding".to_string(),
            args: json!({}),
            expected_state: "normal__brewing".to_string(),
            expected_committed: true,
        },
        ObservedStepV1 {
            command: "power_off".to_string(),
            args: json!({}),
            expected_state: "normal__off".to_string(),
            expected_committed: true,
        },
    ];
    let ok_report = check_trace_conformance(&compiled, &valid_trace, Some(&synth.admission));
    assert!(ok_report.conformed, "unexpected mismatch: {:?}", ok_report.mismatch);
    assert_eq!(ok_report.checked_steps, 2);

    // Deliberate mutation: claim `power_off` from terminal `normal__off` commits.
    let mut bad_trace = valid_trace;
    bad_trace.push(ObservedStepV1 {
        command: "power_off".to_string(),
        args: json!({}),
        expected_state: "normal__off".to_string(),
        expected_committed: true,
    });
    let fail_report = check_trace_conformance(&compiled, &bad_trace, Some(&synth.admission));
    assert!(!fail_report.conformed);
    assert!(fail_report
        .mismatch
        .as_deref()
        .unwrap_or("")
        .contains("step 2"));
}

#[test]
fn minplus_finds_shortest_crash_interleaving_and_returns_none_when_safe() {
    let safe_edges = vec![
        CrashEdge {
            from: "init".to_string(),
            action: "commit_gen1".to_string(),
            to: "gen1".to_string(),
            weight: 1,
            violates: None,
        },
        CrashEdge {
            from: "gen1".to_string(),
            action: "crash_restart".to_string(),
            to: "recovered_gen1".to_string(),
            weight: 1,
            violates: None,
        },
    ];
    assert_eq!(shortest_failing_crash_trace("init", &safe_edges), None);

    // Add two S1 violations: weight 10 via slow path, weight 3 via fast crash path.
    let mut buggy_edges = safe_edges;
    buggy_edges.push(CrashEdge {
        from: "init".to_string(),
        action: "slow_path".to_string(),
        to: "slow".to_string(),
        weight: 8,
        violates: None,
    });
    buggy_edges.push(CrashEdge {
        from: "slow".to_string(),
        action: "stale_commit_slow".to_string(),
        to: "corrupt".to_string(),
        weight: 2,
        violates: Some(RecoveryLaw::S1StaleCapabilityFenced),
    });
    buggy_edges.push(CrashEdge {
        from: "recovered_gen1".to_string(),
        action: "stale_cap_gen0_commit".to_string(),
        to: "corrupt".to_string(),
        weight: 1,
        violates: Some(RecoveryLaw::S1StaleCapabilityFenced),
    });

    let cex = shortest_failing_crash_trace("init", &buggy_edges).expect("must find S1 cex");
    assert_eq!(cex.violated_law, RecoveryLaw::S1StaleCapabilityFenced);
    assert_eq!(cex.total_weight, 3);
    assert_eq!(
        cex.steps,
        vec!["commit_gen1", "crash_restart", "stale_cap_gen0_commit"]
    );
}
