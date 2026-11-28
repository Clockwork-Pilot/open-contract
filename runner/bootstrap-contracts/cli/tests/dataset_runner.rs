pub use runner_cli::*;

#[path = "support/validator.rs"]
mod validator;

#[test]
fn dataset_entries_exercise_public_api() {
    let cases = validator::execute_dataset().expect("CLI dataset cases should pass");
    assert!(cases > 0, "CLI dataset must contain cases");
    html_report_write_errors_remain_actionable();
}

fn html_report_write_errors_remain_actionable() {
    use std::fs;

    for (directory, blocker, expected_error) in [
        (
            "html-blocked",
            "file",
            "cannot create HTML coverage directory",
        ),
        ("html-page", "page", "cannot write HTML coverage report"),
        ("html-index", "index", "cannot write HTML coverage index"),
    ] {
        let root = tempfile::tempdir().expect("temporary CLI fixture directory");
        write_html_fixture(root.path(), include_str!("../fixtures/adapter.py"));
        let html = root.path().join(directory);
        match blocker {
            "file" => fs::write(&html, "not a directory").expect("blocker file"),
            "page" => fs::create_dir_all(html.join("contract-000.html")).expect("page blocker"),
            "index" => fs::create_dir_all(html.join("index.html")).expect("index blocker"),
            _ => unreachable!(),
        }

        let result = run_html_fixture(root.path(), directory);
        assert_eq!(result.exit_code, 2, "{}", result.stderr);
        assert!(result.stderr.contains(expected_error), "{}", result.stderr);
    }

    let root = tempfile::tempdir().expect("temporary CLI fixture directory");
    let no_coverage = "import json, sys\nrequest = json.load(sys.stdin)\nprint(json.dumps({\"results\": [{\"key\": item[\"key\"], \"output\": item[\"input\"]} for item in request[\"requests\"]], \"coverage\": {\"sources\": []}, \"coverage_lines\": []}))\n";
    write_html_fixture(root.path(), no_coverage);
    let result = run_html_fixture(root.path(), "html-empty");
    assert!(
        root.path().join("html-empty/index.html").is_file(),
        "{}",
        result.stderr
    );
    let index = std::fs::read_to_string(root.path().join("html-empty/index.html"))
        .expect("HTML coverage index");
    assert!(index.contains("validator.py"));
    assert!(index.contains("contract-000-file-000.html"));
    let page = std::fs::read_to_string(root.path().join("html-empty/contract-000-file-000.html"))
        .expect("annotated source page");
    assert!(page.contains("Coverage unavailable"));
    assert!(page.contains("def validate"));

    let generic_native = r#"import json, sys
request = json.load(sys.stdin)
results = [{"key": item["key"], "output": item["input"]} for item in request["requests"]]
scopes = [{"key": item["key"], "files": [{"path": "validator.py", "lines": [1, 2]}]} for item in request["requests"]]
response = {
    "results": results,
    "coverage": {"format": "new-language-native-v1", "sources": ["validator.py"], "report": {"functions": [{"name": "validate", "hits": 7}]}},
    "coverage_scopes": scopes,
    "coverage_lines": [{"path": "validator.py", "executable_lines": [1, 2], "covered_lines": [1, 2]}],
    "coverage_entities": [
        {"path": "validator.py", "metric": "line", "name": "line 1", "location": {"precision": "line", "start_line": 1, "start_column": 0, "end_line": 1, "end_column": None}, "status": "covered", "count": 7},
        {"path": "validator.py", "metric": "function", "name": "validate", "location": {"precision": "unavailable", "start_line": None, "start_column": None, "end_line": None, "end_column": None}, "status": "unavailable", "count": None},
    ],
    "coverage_metrics": {"line": {"covered": 2, "total": 2, "files": [{"path": "validator.py", "covered": 2, "total": 2}]}},
    "additional_test_coverage": {"executed": True, "passed": True, "native_report": {"format": "fixture"}},
    "additional_coverage_lines": [{"path": "validator.py", "executable_lines": [1, 2], "covered_lines": [1, 2]}]
}
print(json.dumps(response))
"#;
    write_html_fixture(root.path(), generic_native);
    let result = run_html_fixture(root.path(), "html-generic");
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    let page = std::fs::read_to_string(root.path().join("html-generic/contract-000-file-000.html"))
        .expect("generic adapter source page");
    assert!(page.contains("Coverage adapter: new-language-native-v1"));
    assert!(page.contains("Native adapter payload (unfiltered; no file selector for this format)"));
    assert!(page.contains("&quot;hits&quot;"));
    assert!(page.contains("1:1"));
    assert!(page.contains("Location unavailable"));

    for (output, native_payload) in [
        (
            "html-llvm-no-files",
            r#""coverage": {"format": "llvm-cov-export", "sources": ["validator.py"], "report": {"data": [{}]}}"#,
        ),
        (
            "html-llvm-no-data",
            r#""coverage": {"format": "llvm-cov-export", "sources": ["validator.py"], "report": {}}"#,
        ),
    ] {
        let adapter = generic_native.replace(
            r#""coverage": {"format": "new-language-native-v1", "sources": ["validator.py"], "report": {"functions": [{"name": "validate", "hits": 7}]}}"#,
            native_payload,
        );
        write_html_fixture(root.path(), &adapter);
        let result = run_html_fixture(root.path(), output);
        assert_eq!(result.exit_code, 0, "{}", result.stderr);
        let page =
            std::fs::read_to_string(root.path().join(output).join("contract-000-file-000.html"))
                .expect("LLVM native payload source page");
        assert!(page.contains("Coverage adapter: llvm-cov-export"));
    }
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
            r#"{"version":1,"cases":[{"id":"echo","input":{"value":7},"expected":{"value":7}}]}"#,
        ),
        ("adapter.py", adapter),
        ("validator.py", include_str!("../fixtures/validator.py")),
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
