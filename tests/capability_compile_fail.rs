//! Compile-fail verification that serialized receipts (`authority: none`) can never
//! deserialize into or directly construct opaque in-memory kernel capabilities.

use std::path::PathBuf;
use std::process::Command;

fn collect_search_dirs() -> Vec<PathBuf> {
    let exe = std::env::current_exe().expect("current_exe");
    for ancestor in exe.ancestors() {
        let deps = ancestor.join("deps");
        if deps.is_dir() && ancestor.join("libik.rlib").is_file() {
            return vec![ancestor.to_path_buf(), deps];
        }
        if ancestor.file_name().and_then(|n| n.to_str()) == Some("build") {
            let mut dirs = Vec::new();
            if let Ok(pkgs) = std::fs::read_dir(ancestor) {
                for pkg in pkgs.flatten() {
                    if let Ok(hashes) = std::fs::read_dir(pkg.path()) {
                        for hash in hashes.flatten() {
                            let out = hash.path().join("out");
                            if out.is_dir() {
                                dirs.push(out);
                            }
                        }
                    }
                }
            }
            if !dirs.is_empty() {
                return dirs;
            }
        }
    }
    panic!("could not locate rlib search dirs above {}", exe.display());
}

fn find_rlib(dirs: &[PathBuf], prefix: &str) -> PathBuf {
    let mut candidates: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for dir in dirs {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(prefix) && n.ends_with(".rlib"))
                {
                    let mtime = entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                    candidates.push((mtime, p));
                }
            }
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    candidates
        .pop()
        .map(|(_, p)| p)
        .unwrap_or_else(|| panic!("could not locate {prefix}*.rlib"))
}

fn run_rustc_probe(name: &str, source: &str) -> std::process::Output {
    let dirs = collect_search_dirs();
    let ik_rlib = find_rlib(&dirs, "libik");
    let serde_json_rlib = find_rlib(&dirs, "libserde_json");

    let tmp_dir = tempfile::tempdir().expect("tempdir");
    let src_path = tmp_dir.path().join(format!("{name}.rs"));
    let out_path = tmp_dir.path().join(format!("{name}.rmeta"));
    std::fs::write(&src_path, source).expect("write probe source");

    let mut cmd = Command::new("rustc");
    cmd.arg("--edition=2021")
        .arg("--crate-type=lib")
        .arg("--emit=metadata");
    for dir in &dirs {
        cmd.arg("-L").arg(format!("dependency={}", dir.display()));
    }
    cmd.arg("--extern")
        .arg(format!("ik={}", ik_rlib.display()))
        .arg("--extern")
        .arg(format!("serde_json={}", serde_json_rlib.display()))
        .arg("-o")
        .arg(&out_path)
        .arg(&src_path)
        .output()
        .expect("invoke rustc")
}

fn assert_compile_fails(name: &str, source: &str, expected_err: &str) {
    let output = run_rustc_probe(name, source);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success(),
        "expected `{name}` to fail compilation, but rustc succeeded"
    );
    assert!(
        stderr.contains(expected_err),
        "expected `{name}` stderr to contain `{expected_err}`, got:\n{stderr}"
    );
}

#[test]
fn positive_control_probe_compiles_for_unsealed_types() {
    let output = run_rustc_probe(
        "positive_control",
        r#"
        pub fn parse_verdict(raw: &str) -> ik::quotient::QuotientVerdictV1 {
            serde_json::from_str::<ik::quotient::QuotientVerdictV1>(raw).unwrap()
        }
        "#,
    );
    assert!(
        output.status.success(),
        "positive control failed to compile:\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn serialized_receipt_cannot_deserialize_into_sealed_capability() {
    assert_compile_fails(
        "deserialize_sealed_capability",
        r#"
        pub fn forge(raw: &str) -> ik::identity::SealedCapability {
            serde_json::from_str::<ik::identity::SealedCapability>(raw).unwrap()
        }
        "#,
        "Deserialize",
    );
}

#[test]
fn serialized_quotient_verdict_cannot_deserialize_into_quotient_admission() {
    assert_compile_fails(
        "deserialize_quotient_admission",
        r#"
        pub fn forge(raw: &str) -> ik::quotient::QuotientAdmission {
            serde_json::from_str::<ik::quotient::QuotientAdmission>(raw).unwrap()
        }
        "#,
        "Deserialize",
    );
}

#[test]
fn sealed_capability_cannot_be_constructed_externally() {
    assert_compile_fails(
        "construct_sealed_capability",
        r#"
        pub fn forge(cap: ik::identity::Capability) -> ik::identity::SealedCapability {
            ik::identity::SealedCapability { _seal: (), inner: cap }
        }
        "#,
        "private",
    );
}
