use runner_isolation::{resolve_setup_command, Backend, StagedTree};
use runner_manifest::ManifestPlan;
use std::collections::BTreeMap;
use std::path::Path;

fn package(temp: &Path, name: &str, filesystem: &str, files: &str) -> ManifestPlan {
    std::fs::write(temp.join("dataset.json"), "{\"version\":1,\"cases\":[]}").unwrap();
    std::fs::create_dir_all(temp.join("implementation")).unwrap();
    std::fs::write(temp.join("implementation/source.txt"), "source").unwrap();
    std::fs::write(
            temp.join("contract.yaml"),
            format!("version: '1'\nname: {name}\ndatasets: [dataset.json]\nimplementation: {{sources: [implementation]}}\n{files}filesystem: {filesystem}\n"),
        ).unwrap();
    ManifestPlan::load(&temp.join("contract.yaml")).unwrap()
}

#[test]
fn isolation_contract_files_are_staged_under_fresh_root_but_dataset_is_not() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("dataset.json"),
        r#"{"version":1,"cases":[{"id":"one","input":{"value":7}}]}"#,
    )
    .unwrap();
    std::fs::create_dir(temp.path().join("implementation")).unwrap();
    std::fs::write(temp.path().join("implementation/source.txt"), "source").unwrap();
    std::fs::write(
            temp.path().join("contract.yaml"),
            "version: '1'\nname: isolation-fixture\ndatasets: [dataset.json]\nimplementation: {sources: [implementation]}\nfilesystem: {read: [dataset.json, implementation], write: [reports]}\n",
        )
        .unwrap();
    let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
    let first = StagedTree::create(&plan).unwrap();
    let second = StagedTree::create(&plan).unwrap();
    assert_ne!(first.root, second.root);
    assert!(!first.root.join("dataset.json").exists());
    assert_eq!(
        std::fs::read_to_string(first.root.join("implementation/source.txt")).unwrap(),
        "source"
    );
    assert_eq!(Backend::None.runtime_manifest_name(), None);
    assert_eq!(Backend::Bubblewrap.runtime_manifest_name(), Some("default"));
    assert_eq!(Backend::Landlock.runtime_manifest_name(), Some("default"));
}

#[test]
fn manifest_selected_language_adapter_runtime_is_available_without_filesystem_mounts() {
    let temp = tempfile::tempdir().unwrap();
    let adapter = temp.path().join("adapter");
    std::fs::create_dir_all(adapter.join("src")).unwrap();
    std::fs::write(adapter.join("src/adapter.py"), "adapter-runtime-ok").unwrap();
    let adapter_source = adapter.join("src").canonicalize().unwrap();
    let runtime_policy = format!(
        "version: 1\nfilesystem: {{read: [src]}}\nenvironment: {{assignments: [{{name: OPEN_CONTRACT_LANGUAGE_ENTRYPOINT, value: src/adapter.py}}, {{name: ADAPTER_RUNTIME_ROOT, value: {}}}]}}\n",
        adapter_source.display()
    );
    std::fs::write(
        adapter.join("runtime.yaml"),
        runtime_policy,
    )
    .unwrap();
    std::fs::create_dir(temp.path().join("implementation")).unwrap();
    std::fs::write(temp.path().join("implementation/source.txt"), "source").unwrap();
    std::fs::write(
        temp.path().join("dataset.json"),
        "{\"version\":1,\"cases\":[]}",
    )
    .unwrap();
    std::fs::write(
        temp.path().join("contract.yaml"),
        "version: '1'\nname: adapter-runtime-fixture\ndatasets: [dataset.json]\nimplementation: {sources: [implementation]}\nlanguage_adapter: adapter/runtime.yaml\nexecution: {command: [python3, -c, 'import os,pathlib; print(pathlib.Path(os.environ[\"ADAPTER_RUNTIME_ROOT\"], \"adapter.py\").read_text())']}\nfilesystem: {read: [dataset.json, implementation], write: []}\n",
    )
    .unwrap();
    let manifest = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
    let tree = StagedTree::create(&manifest).unwrap();
    let output = tree
        .run_command_at(
            Backend::None,
            &tree.root,
            &manifest.manifest.execution.as_ref().unwrap().command,
            b"",
        )
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "adapter-runtime-ok"
    );
    assert!(!tree.read.iter().any(|path| path.contains("adapter/src")));

    let variable = "OPEN_CONTRACT_TEST_UNLISTED_HOST_VALUE";
    let prior = std::env::var_os(variable);
    std::env::set_var(variable, "must-not-reach-child");
    let child_environment =
        tree.run_command_at(Backend::None, &tree.root, &["/usr/bin/env".into()], b"");
    match prior {
        Some(value) => std::env::set_var(variable, value),
        None => std::env::remove_var(variable),
    }
    let child_environment = child_environment.unwrap();
    assert!(child_environment.status.success());
    assert!(!String::from_utf8_lossy(&child_environment.stdout).contains(variable));
}

#[test]
fn runtime_environment_layers_resolve_manifest_adapter_and_external_values() {
    let temp = tempfile::tempdir().unwrap();
    let runtime = temp.path().join("isolation.yaml");
    std::fs::write(
        &runtime,
        "version: 1\nfilesystem: {read: []}\nenvironment: {inherit: [OPEN_CONTRACT_TEST_EXTERNAL_LAYER], assignments: [{name: ISOLATION_VALUE, value: isolated}]}\n",
    )
    .unwrap();
    let adapter = temp.path().join("adapter");
    std::fs::create_dir_all(&adapter).unwrap();
    std::fs::write(adapter.join("entry.py"), "pass\n").unwrap();
    let adapter_manifest = adapter.join("runtime.yaml");
    std::fs::write(
        &adapter_manifest,
        "version: 1\nfilesystem: {read: [entry.py]}\nenvironment: {assignments: [{name: OPEN_CONTRACT_LANGUAGE_ENTRYPOINT, value: entry.py}, {name: ADAPTER_VALUE, value: '${ISOLATION_VALUE}-adapter'}]}\n",
    )
    .unwrap();
    let prior = std::env::var_os("OPEN_CONTRACT_TEST_EXTERNAL_LAYER");
    std::env::set_var("OPEN_CONTRACT_TEST_EXTERNAL_LAYER", "external");
    let contract = BTreeMap::from([
        (
            "CONTRACT_VALUE".into(),
            "${ADAPTER_VALUE}-${OPEN_CONTRACT_TEST_EXTERNAL_LAYER}".into(),
        ),
        ("SECOND_VALUE".into(), "${CONTRACT_VALUE}/tail".into()),
    ]);
    let (command, environment) = resolve_setup_command(
        Backend::Landlock,
        &["/bin/echo".into(), "${SECOND_VALUE}".into()],
        Some(&runtime),
        Some(&adapter_manifest),
        &contract,
    )
    .unwrap();
    match prior {
        Some(value) => std::env::set_var("OPEN_CONTRACT_TEST_EXTERNAL_LAYER", value),
        None => std::env::remove_var("OPEN_CONTRACT_TEST_EXTERNAL_LAYER"),
    }
    assert_eq!(command, ["/bin/echo", "isolated-adapter-external/tail"]);
    assert_eq!(environment["CONTRACT_VALUE"], "isolated-adapter-external");
    assert_eq!(
        environment["SECOND_VALUE"],
        "isolated-adapter-external/tail"
    );
}

#[test]
fn runtime_environment_rejects_cycles_and_unset_references() {
    let cycle = BTreeMap::from([
        ("FIRST".into(), "${SECOND}".into()),
        ("SECOND".into(), "${FIRST}".into()),
    ]);
    let cycle_error =
        resolve_setup_command(Backend::None, &["true".into()], None, None, &cycle).unwrap_err();
    assert!(cycle_error.contains("environment variable reference cycle"));

    let unset = BTreeMap::from([("VALUE".into(), "${OPEN_CONTRACT_TEST_UNSET_LAYER}".into())]);
    let unset_error =
        resolve_setup_command(Backend::None, &["true".into()], None, None, &unset).unwrap_err();
    assert!(unset_error.contains("references unset environment variable"));
}

#[test]
fn isolation_stages_write_files_and_executes_a_command() {
    let temp = tempfile::tempdir().unwrap();
    let plan = package(
        temp.path(),
        "write-fixture",
        "{read: [dataset.json, implementation], write: [reports/result.json]}",
        "",
    );
    let tree = StagedTree::create(&plan).unwrap();
    assert!(tree.root.join("reports/result.json").is_file());
    let output = tree
        .run_command(
            Backend::None,
            &tree.root,
            &[
                "python3".into(),
                "-c".into(),
                "import sys; print(sys.stdin.read())".into(),
            ],
            b"input-check",
        )
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "input-check"
    );
    assert!(tree
        .run_command(Backend::None, &tree.root, &[], b"")
        .is_err());
}

#[test]
fn isolation_rejects_nested_cycles_and_package_escape_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    let cycle = package(
        temp.path(),
        "cycle",
        "{read: [dataset.json, implementation, contract.yaml], write: []}",
        "nested_contracts: [contract.yaml]\n",
    );
    assert!(StagedTree::create(&cycle)
        .err()
        .unwrap()
        .contains("cycle detected"));

    #[cfg(unix)]
    {
        let temp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret"), "secret").unwrap();
        std::fs::create_dir(temp.path().join("escape")).unwrap();
        std::fs::write(temp.path().join("escape/child"), "inside").unwrap();
        std::fs::write(temp.path().join("dataset.json"), "{}").unwrap();
        std::fs::create_dir(temp.path().join("implementation")).unwrap();
        std::fs::write(temp.path().join("implementation/source.txt"), "source").unwrap();
        std::fs::write(
                temp.path().join("contract.yaml"),
                "version: '1'\nname: symlink-escape\ndatasets: [dataset.json]\nimplementation: {sources: [implementation]}\nfilesystem: {read: [dataset.json, implementation, escape], write: []}\n",
            ).unwrap();
        let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        std::fs::remove_dir_all(temp.path().join("escape")).unwrap();
        std::os::unix::fs::symlink(outside.path(), temp.path().join("escape")).unwrap();
        assert!(StagedTree::create(&plan).err().unwrap().contains("symlink"));
    }
}

#[test]
#[cfg(target_os = "linux")]
fn sandbox_symlinks_cannot_read_targets_outside_effective_grants() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(
        temp.path().join("dataset.json"),
        "{\"version\":1,\"cases\":[]}",
    )
    .unwrap();
    std::fs::create_dir(temp.path().join("implementation")).unwrap();
    std::fs::write(temp.path().join("implementation/source.txt"), "source").unwrap();
    std::fs::create_dir(temp.path().join("sandbox-data")).unwrap();
    std::fs::write(temp.path().join("private.txt"), "inside-grant").unwrap();
    std::os::unix::fs::symlink("../private.txt", temp.path().join("sandbox-data/link.txt"))
        .unwrap();
    std::fs::write(
        temp.path().join("contract.yaml"),
        "version: '1'\nname: generic-sandbox-symlink\ndatasets: [dataset.json]\nimplementation: {sources: [implementation]}\nfilesystem: {read: [implementation, sandbox-data], write: []}\n",
    )
    .unwrap();

    let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
    let backend = Backend::Landlock;

    let denied_tree = StagedTree::create_for_backend(&plan, backend, None).unwrap();
    let denied = denied_tree
        .run_command_at(
            backend,
            &denied_tree.root,
            &["/usr/bin/cat".into(), "sandbox-data/link.txt".into()],
            b"",
        )
        .unwrap();
    assert!(!denied.status.success());

    let mut granted_plan = plan;
    granted_plan
        .manifest
        .filesystem
        .read
        .push("private.txt".into());
    let granted_tree = StagedTree::create_for_backend(&granted_plan, backend, None).unwrap();
    let granted = granted_tree
        .run_command_at(
            backend,
            &granted_tree.root,
            &["/usr/bin/cat".into(), "sandbox-data/link.txt".into()],
            b"",
        )
        .unwrap();
    assert!(
        granted.status.success(),
        "{}",
        String::from_utf8_lossy(&granted.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&granted.stdout), "inside-grant");
}
