use ik::declarative::compile::{parse_and_compile, parse_definition};
use ik::smt::{discover_solvers, parse_target, run_smt_cli, triage_cti_reachability, CtiTriageVerdict};

const DEPTH2_BUG_MACHINE: &str = r#"
schema_version = 1
machine_id = "cti.depth2.bug"
machine_version = 1

[states.s0]
initial = true
[states.s1]
[states.bug]
terminal = true

[commands.step1]
from = ["s0"]
to = "s1"

[commands.step2]
from = ["s1"]
to = "bug"
"#;

const UNREACHABLE_COUNTER_MACHINE: &str = r#"
schema_version = 1
machine_id = "cti.counter.unreachable"
machine_version = 1

[facts]
n = { type = "int", policy = "counter", initial = 0 }

[states.zero]
initial = true
[states.pos]
[states.neg]

[commands.inc]
from = ["zero"]
to = "pos"
then = { n = "+1" }

[commands.dec]
from = ["zero"]
to = "neg"
when = "n < 0"
"#;

#[test]
fn cti_triage_distinguishes_reachable_bug_from_unreachable_prestate_cti() {
    let (z3, _) = discover_solvers();
    let Some(z3_bin) = z3.as_ref() else {
        // Without Z3, triage_cti_reachability must fail closed as Inconclusive.
        let def = parse_definition(DEPTH2_BUG_MACHINE).unwrap();
        let compiled = parse_and_compile(DEPTH2_BUG_MACHINE).unwrap();
        let target = parse_target("state/bug/executable").unwrap();
        assert!(matches!(
            triage_cti_reachability(&def, &compiled, &target, 3, None),
            CtiTriageVerdict::Inconclusive { .. }
        ));
        return;
    };

    // Depth-2 bug: depth 1 -> UnreachablePrestateCti, depth 2 -> ReachableBug.
    let bug_def = parse_definition(DEPTH2_BUG_MACHINE).unwrap();
    let bug_compiled = parse_and_compile(DEPTH2_BUG_MACHINE).unwrap();
    let bug_target = parse_target("terminal/bug/reachable").unwrap();

    assert_eq!(
        triage_cti_reachability(&bug_def, &bug_compiled, &bug_target, 1, Some(z3_bin)),
        CtiTriageVerdict::UnreachablePrestateCti { checked_depth: 1 }
    );
    let hit = triage_cti_reachability(&bug_def, &bug_compiled, &bug_target, 3, Some(z3_bin));
    assert!(
        matches!(hit, CtiTriageVerdict::ReachableBug { depth: 2, .. }),
        "expected ReachableBug at depth 2, got {hit:?}\nbmc2:\n{}",
        ik::smt::encode_bmc(&bug_def, &bug_target, 2).unwrap().text
    );

    // Unreachable counter guard (`n < 0` from `n = 0`): UnreachablePrestateCti at depth 3.
    let ctr_def = parse_definition(UNREACHABLE_COUNTER_MACHINE).unwrap();
    let ctr_compiled = parse_and_compile(UNREACHABLE_COUNTER_MACHINE).unwrap();
    let ctr_target = parse_target("state/neg/executable").unwrap();
    assert_eq!(
        triage_cti_reachability(&ctr_def, &ctr_compiled, &ctr_target, 3, Some(z3_bin)),
        CtiTriageVerdict::UnreachablePrestateCti { checked_depth: 3 }
    );
}

#[test]
fn smt_cli_accepts_triage_depth_flag() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("bug.ik.toml");
    std::fs::write(&path, DEPTH2_BUG_MACHINE).unwrap();

    let args: Vec<String> = [
        "--machine",
        path.to_str().unwrap(),
        "--target",
        "terminal/bug/reachable",
        "--triage-depth",
        "2",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    assert_eq!(run_smt_cli(&args), 0);
}
