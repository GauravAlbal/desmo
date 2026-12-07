use ik::crash_minplus::{
    shortest_failing_crash_trace, shortest_path_on_runtime_graph, verify_minplus_cert, CrashEdge,
    RecoveryLaw,
};
use ik::declarative::compile::compile;
use ik::declarative::explore::{explore_graph, Bounds, CaseCorpus};
use ik::declarative::region::parse_source;
use ik::quotient::{
    certify_exploration, explore_with_certified_quotient, fts_from_runtime_graph,
    synthesize_coarsest_bisimulation, verify_reachability_cert, OutcomeFilter, PaigeTarjanError,
    ReductionKind,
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

const OTHER_MACHINE: &str = r#"
schema_version = 1
machine_id = "other"
machine_version = 1
[states.idle]
initial = true
[states.done]
terminal = true
[commands.finish]
from = ["idle"]
to = "done"
"#;

#[test]
fn paige_tarjan_synthesizes_quotient_enforces_budget_and_separates_mutations() {
    let src = parse_source(PARALLEL_MACHINE).expect("valid schema-2");
    let compiled = compile(src.definition).expect("compile");
    let (_exp, graph) = explore_graph(
        &compiled,
        &CaseCorpus::new(),
        Bounds {
            max_nodes: 64,
            max_depth: 16,
        },
    );
    let mut concrete =
        fts_from_runtime_graph(&graph, OutcomeFilter::CommittedOnly).expect("concrete fts");

    let synth = synthesize_coarsest_bisimulation(&concrete, "spec1", 10_000)
        .expect("Paige-Tarjan must converge");
    assert!(synth.admission.verdict().preserved);
    assert_eq!(synth.abstract_sys.states.len(), 3);

    // BudgetExceeded must fail closed with typed refusal.
    let err = synthesize_coarsest_bisimulation(&concrete, "spec1", 1)
        .expect_err("tiny budget must fail");
    assert!(matches!(err, PaigeTarjanError::BudgetExceeded { .. }));

    // Differential check: reduced exploration gated by QuotientAdmission matches full BFS terminals.
    let (full_exp, _full_graph, admitted) = explore_with_certified_quotient(
        &compiled,
        &CaseCorpus::new(),
        Bounds {
            max_nodes: 64,
            max_depth: 16,
        },
        &synth.admission,
        ReductionKind::R1PerScheduleReachability,
    )
    .expect("certified reduced exploration");
    assert_eq!(admitted.quotient_states, 3);
    assert_eq!(
        full_exp.coverage.reached_terminal_states.len(),
        synth.abstract_sys.terminals.len()
    );

    // Deliberate mutation: break symmetry on `eco__grinding` -> must separate blocks.
    let eco_grinding_id = graph
        .nodes
        .iter()
        .find(|n| n.label == "eco__grinding")
        .map(|n| n.id.clone())
        .unwrap();
    let normal_grinding_id = graph
        .nodes
        .iter()
        .find(|n| n.label == "normal__grinding")
        .map(|n| n.id.clone())
        .unwrap();
    concrete.states.insert("aborted".to_string());
    concrete
        .transitions
        .insert((eco_grinding_id.clone(), "abort".to_string()), "aborted".to_string());
    let mutated = synthesize_coarsest_bisimulation(&concrete, "spec2", 10_000)
        .expect("Paige-Tarjan separates asymmetric mutation");
    assert_ne!(
        mutated.state_map[&eco_grinding_id],
        mutated.state_map[&normal_grinding_id]
    );
}

#[test]
fn runtime_trace_conformance_verifies_commuting_run_and_rejects_wrong_admission_or_step() {
    let src = parse_source(PARALLEL_MACHINE).expect("valid schema-2");
    let compiled = compile(src.definition).expect("compile");
    let (_exp, graph) = explore_graph(
        &compiled,
        &CaseCorpus::new(),
        Bounds {
            max_nodes: 64,
            max_depth: 16,
        },
    );
    let fts = fts_from_runtime_graph(&graph, OutcomeFilter::CommittedOnly).expect("fts");
    let synth = synthesize_coarsest_bisimulation(&fts, "spec1", 10_000).expect("synth");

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

    // Negative test (a): cross-machine QuotientAdmission must be rejected!
    let other_src = parse_source(OTHER_MACHINE).expect("other");
    let other_compiled = compile(other_src.definition).expect("compile other");
    let (_oexp, ograph) = explore_graph(
        &other_compiled,
        &CaseCorpus::new(),
        Bounds {
            max_nodes: 32,
            max_depth: 8,
        },
    );
    let ofts = fts_from_runtime_graph(&ograph, OutcomeFilter::CommittedOnly).expect("ofts");
    let other_synth = synthesize_coarsest_bisimulation(&ofts, "other", 10_000).expect("osynth");
    let cross_report = check_trace_conformance(&compiled, &valid_trace, Some(&other_synth.admission));
    assert!(!cross_report.conformed);
    assert!(cross_report
        .mismatch
        .as_deref()
        .unwrap_or("")
        .contains("does not match machine graph"));

    // Negative test (b): tampered step must be rejected.
    let mut bad_trace = valid_trace;
    bad_trace.push(ObservedStepV1 {
        command: "power_off".to_string(),
        args: json!({}),
        expected_state: "normal__off".to_string(),
        expected_committed: true,
    });
    let fail_report = check_trace_conformance(&compiled, &bad_trace, Some(&synth.admission));
    assert!(!fail_report.conformed);
    assert!(fail_report.mismatch.as_deref().unwrap_or("").contains("step 2"));
}

#[test]
fn explorer_completeness_cert_and_minplus_cert_reject_tampering() {
    let src = parse_source(PARALLEL_MACHINE).expect("valid schema-2");
    let compiled = compile(src.definition).expect("compile");
    let (_exp, graph) = explore_graph(
        &compiled,
        &CaseCorpus::new(),
        Bounds {
            max_nodes: 64,
            max_depth: 16,
        },
    );
    let fts = fts_from_runtime_graph(&graph, OutcomeFilter::CommittedOnly).expect("fts");

    let mut cert = certify_exploration(&graph, &fts.states).expect("valid reachability cert");
    assert!(verify_reachability_cert(&fts, &cert).is_ok());

    // Tamper: drop 1 state from certified_states -> must be rejected.
    let dropped = cert.certified_states.iter().next().cloned().unwrap();
    cert.certified_states.remove(&dropped);
    assert!(verify_reachability_cert(&fts, &cert).is_err());

    // Certified min-plus shortest path on real RuntimeGraph.
    let weights = BTreeMap::from([
        ("finish_grinding".to_string(), 2u64),
        ("power_off".to_string(), 5u64),
        ("sync_mode".to_string(), 1u64),
    ]);
    let targets: BTreeSet<String> = graph
        .nodes
        .iter()
        .filter(|n| n.label.ends_with("__off"))
        .map(|n| n.id.clone())
        .collect();
    let mut mp_cert = shortest_path_on_runtime_graph(&graph, &weights, &targets).expect("minplus");
    assert_eq!(mp_cert.shortest_weight, Some(5));
    assert!(verify_minplus_cert(&fts, &weights, &mp_cert).is_ok());

    // Tamper: suboptimal witness (weight 7 via finish_grinding + power_off) -> must be rejected.
    mp_cert.shortest_path = vec!["finish_grinding".to_string(), "power_off".to_string()];
    mp_cert.shortest_weight = Some(7);
    assert!(verify_minplus_cert(&fts, &weights, &mp_cert).is_err());

    // Tamper: multi-target suboptimality (valid path to target `t2` at cost 10 when `t1` costs 2).
    let mt_fts = ik::quotient::FiniteTransitionSystem {
        initial: "s0".to_string(),
        states: ["s0", "t1", "t2"].into_iter().map(str::to_string).collect(),
        terminals: ["t1", "t2"].into_iter().map(str::to_string).collect(),
        transitions: BTreeMap::from([
            (("s0".to_string(), "cheap".to_string()), "t1".to_string()),
            (("s0".to_string(), "costly".to_string()), "t2".to_string()),
        ]),
    };
    let mt_weights = BTreeMap::from([("cheap".to_string(), 2u64), ("costly".to_string(), 10u64)]);
    let mt_targets = BTreeSet::from(["t1".to_string(), "t2".to_string()]);
    let mut mt_cert =
        ik::crash_minplus::shortest_path_with_cert(&mt_fts, &mt_weights, &mt_targets).unwrap();
    assert_eq!(mt_cert.shortest_weight, Some(2));
    mt_cert.shortest_path = vec!["costly".to_string()];
    mt_cert.shortest_weight = Some(10);
    assert!(verify_minplus_cert(&mt_fts, &mt_weights, &mt_cert).is_err());
}

#[test]
fn minplus_finds_shortest_crash_interleaving_and_fails_closed_on_overflow() {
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
    assert_eq!(shortest_failing_crash_trace("init", &safe_edges).unwrap(), None);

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

    let cex = shortest_failing_crash_trace("init", &buggy_edges)
        .unwrap()
        .expect("must find S1 cex");
    assert_eq!(cex.violated_law, RecoveryLaw::S1StaleCapabilityFenced);
    assert_eq!(cex.total_weight, 3);
    assert_eq!(
        cex.steps,
        vec!["commit_gen1", "crash_restart", "stale_cap_gen0_commit"]
    );

    // Overflow must fail closed instead of saturating.
    let overflow_edges = vec![
        CrashEdge {
            from: "init".to_string(),
            action: "huge".to_string(),
            to: "mid".to_string(),
            weight: u64::MAX,
            violates: None,
        },
        CrashEdge {
            from: "mid".to_string(),
            action: "step".to_string(),
            to: "corrupt".to_string(),
            weight: 1,
            violates: Some(RecoveryLaw::S1StaleCapabilityFenced),
        },
    ];
    assert!(shortest_failing_crash_trace("init", &overflow_edges).is_err());
}
