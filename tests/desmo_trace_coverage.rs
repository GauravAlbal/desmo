use std::collections::BTreeMap;
use std::process::Command;

use desmo_trace::{TraceRecorder, TraceValue};

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "ik-desmo-trace-test-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("time")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn desmo_trace_and_ik_trace_check_enforce_actions_and_per_step_fields() {
    let dir = temp_dir("coverage");
    let machine_path = dir.join("counter.ik.toml");
    let machine_toml = r#"
schema_version = 1
machine_id = "counter_cov"
machine_version = 1
name = "CounterCov"

[facts]
count = { type = "int", policy = "replace" }
note = { type = "string", policy = "replace" }

[states]
idle = { initial = true }
active = {}
closed = { terminal = true }

[commands.start]
from = ["idle"]
to = "active"
then = { count = 1, note = '"started"' }

[commands.close]
from = ["active"]
to = "closed"
then = { count = 0, note = '"done"' }
"#;
    std::fs::write(&machine_path, machine_toml).expect("write machine");

    // 1. Trace missing action (`close`) and missing field (`note`) on step 0.
    let mut bad_rec = TraceRecorder::new();
    let mut bad_fields = BTreeMap::new();
    bad_fields.insert("count".to_string(), TraceValue::Int(1));
    bad_rec.record_step("start", BTreeMap::new(), "active", true, bad_fields);
    let bad_trace_path = dir.join("bad.jsonl");
    std::fs::write(&bad_trace_path, bad_rec.to_jsonl()).expect("write bad trace");

    let out_bad = Command::new(env!("CARGO_BIN_EXE_ik"))
        .args([
            "trace",
            "check",
            machine_path.to_str().unwrap(),
            "--trace",
            bad_trace_path.to_str().unwrap(),
            "--require-all-actions",
            "--require-all-fields",
            "--json",
        ])
        .output()
        .expect("run ik trace check (bad)");
    assert_eq!(
        out_bad.status.code(),
        Some(1),
        "expected exit code 1 for incomplete coverage, stderr: {}",
        String::from_utf8_lossy(&out_bad.stderr)
    );
    let bad_json: serde_json::Value =
        serde_json::from_slice(&out_bad.stdout).expect("parse bad json");
    assert_eq!(bad_json["ok"], false);
    assert_eq!(bad_json["coverage"]["missing_actions"], serde_json::json!(["close"]));
    assert_eq!(
        bad_json["coverage"]["missing_fields_by_step"],
        serde_json::json!([{ "step": 0, "missing_fields": ["note"] }])
    );

    // 2. Complete trace covering all actions and all fields on every step.
    let mut good_rec = TraceRecorder::new();
    let mut f1 = BTreeMap::new();
    f1.insert("count".to_string(), TraceValue::Int(1));
    f1.insert("note".to_string(), TraceValue::Str("started".into()));
    good_rec.record_step("start", BTreeMap::new(), "active", true, f1);

    let mut f2 = BTreeMap::new();
    f2.insert("count".to_string(), TraceValue::Int(0));
    f2.insert("note".to_string(), TraceValue::Str("done".into()));
    good_rec.record_step("close", BTreeMap::new(), "closed", true, f2);

    let good_trace_path = dir.join("good.jsonl");
    std::fs::write(&good_trace_path, good_rec.to_jsonl()).expect("write good trace");

    let out_good = Command::new(env!("CARGO_BIN_EXE_ik"))
        .args([
            "trace",
            "check",
            machine_path.to_str().unwrap(),
            "--trace",
            good_trace_path.to_str().unwrap(),
            "--require-all-actions",
            "--require-all-fields",
            "--json",
        ])
        .output()
        .expect("run ik trace check (good)");
    assert!(
        out_good.status.success(),
        "expected success, stderr: {}",
        String::from_utf8_lossy(&out_good.stderr)
    );
    let good_json: serde_json::Value =
        serde_json::from_slice(&out_good.stdout).expect("parse good json");
    assert_eq!(good_json["ok"], true);
    assert_eq!(good_json["conformance"]["conformed"], true);
    assert_eq!(good_json["coverage"]["ok"], true);

    let _ = std::fs::remove_dir_all(&dir);
}
