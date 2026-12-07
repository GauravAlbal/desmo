use ik::skill_cmd;

#[test]
fn skill_list_and_show_work_and_reject_unknown_topic() {
    assert_eq!(skill_cmd::run(&[]), 0);
    assert_eq!(skill_cmd::run(&["list".into(), "--json".into()]), 0);
    assert_eq!(skill_cmd::run(&["show".into(), "audit".into()]), 0);
    assert_eq!(
        skill_cmd::run(&["show".into(), "routing.json".into(), "--json".into()]),
        0
    );
    assert_eq!(skill_cmd::run(&["show".into(), "nonexistent".into()]), 2);
}

#[test]
fn skill_install_writes_all_files_and_refuses_overwrite_without_force() {
    let tmp = tempfile::tempdir().unwrap();
    let dir_str = tmp.path().to_str().unwrap().to_string();
    assert_eq!(
        skill_cmd::run(&["install".into(), "--dir".into(), dir_str.clone()]),
        0
    );

    let installed = tmp.path().join(".agents/skills/desmo");
    for file in [
        "SKILL.md",
        "audit.md",
        "build.md",
        "change.md",
        "diagnose.md",
        "readout.md",
        "routing.json",
    ] {
        assert!(installed.join(file).is_file(), "missing {file}");
    }

    // Without --force, second install must fail with exit 2.
    assert_eq!(
        skill_cmd::run(&["install".into(), "--dir".into(), dir_str.clone()]),
        2
    );
    // With --force, overwrite succeeds.
    assert_eq!(
        skill_cmd::run(&[
            "install".into(),
            "--dir".into(),
            dir_str,
            "--force".into(),
        ]),
        0
    );
}
