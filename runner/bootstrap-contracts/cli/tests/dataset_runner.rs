pub use runner_cli::*;

#[path = "support/validator.rs"]
mod validator;

#[test]
fn dataset_entries_exercise_public_api() {
    let cases = validator::execute_dataset().expect("CLI dataset cases should pass");
    assert!(cases > 0, "CLI dataset must contain cases");
}

#[test]
fn coverage_html_comes_from_adapter_in_a_contract_scoped_directory() {
    check_coverage_html_fixture();
}

fn check_coverage_html_fixture() {
    let root = tempfile::tempdir().expect("temporary CLI fixture directory");
    write_html_fixture(root.path(), include_str!("../fixtures/adapter.py"));
    let result = run_html_fixture(root.path(), "html-output");
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    let report = root
        .path()
        .join("html-output/contract-cli~2esmoke-fixture/index.html");
    assert!(report.is_file(), "{}", result.stdout);
    let index = std::fs::read_to_string(&report).expect("adapter report index");
    assert!(index.contains("src/validator.py.html"));
    let source = report.parent().unwrap().join("src/validator.py.html");
    assert!(
        source.is_file(),
        "adapter should generate an annotated source page"
    );
    assert!(result
        .stdout
        .contains("Coverage HTML report for cli.smoke-fixture:"));
    assert!(
        !root.path().join("html-output/index.html").exists(),
        "runner must not render a coverage HTML index"
    );

    let blocked = tempfile::tempdir().expect("temporary CLI blocker fixture");
    write_html_fixture(blocked.path(), include_str!("../fixtures/adapter.py"));
    std::fs::write(blocked.path().join("html-blocked"), "not a directory").unwrap();
    let result = run_html_fixture(blocked.path(), "html-blocked");
    assert_eq!(result.exit_code, 2, "{}", result.stderr);
    assert!(result
        .stderr
        .contains("cannot create coverage HTML directory"));
}

fn write_html_fixture(root: &std::path::Path, adapter: &str) {
    use std::fs;
    for (path, contents) in [
        (
            "open-contract.yaml",
            include_str!("../fixtures/contract.yaml"),
        ),
        (
            "dataset.json",
            r#"{"version":1,"cases":[{"id":"echo","interface_id":"validate","input":{"value":7},"expected":{"value":7}}]}"#,
        ),
        ("adapter.py", adapter),
        ("src/validator.py", include_str!("../fixtures/validator.py")),
        (
            "public-interface.json",
            r#"{"interface":{"functions":{"validate":{"parameters":{"value":"any"},"returns":"any"}}}}"#,
        ),
        ("tests/check.py", include_str!("../fixtures/tests/check.py")),
    ] {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).expect("fixture parent directory");
        fs::write(path, contents).expect("fixture file");
    }
}

fn run_html_fixture(root: &std::path::Path, output: &str) -> runner_cli::CliOutput {
    let previous = std::env::current_dir().expect("current directory");
    std::env::set_current_dir(root).expect("enter fixture directory");
    let result = runner_cli::execute(&[
        "run-manifest".into(),
        "open-contract.yaml".into(),
        "--isolation".into(),
        "none".into(),
        "--disable-fingerprints".into(),
        "--coverage-report".into(),
        "coverage.json".into(),
        "--coverage-html".into(),
        output.into(),
    ]);
    std::env::set_current_dir(previous).expect("restore current directory");
    result
}
