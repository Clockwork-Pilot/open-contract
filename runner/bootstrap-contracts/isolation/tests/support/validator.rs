use bootstrap_dataset_harness::{run_dataset as run_cases, DatasetCase};
use runner_isolation::{resolve_setup_command, Backend, StagedTree};
use runner_manifest::ManifestPlan;
use serde_json::Value;
use std::path::{Path, PathBuf};

const PUBLIC_INTERFACE: &str =
    r#"{"interface":{"functions":{"validate":{"parameters":{"value":"any"},"returns":"any"}}}}"#;

macro_rules! ensure {
    ($condition:expr, $($message:tt)*) => {
        if !$condition {
            return Err(format!($($message)*));
        }
    };
}

pub(crate) fn execute_dataset() -> Result<usize, String> {
    let source = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if std::env::var_os("OPEN_CONTRACT_BOOTSTRAP_DATASET_PATH").is_some() {
        return execute_selected_dataset(source);
    }
    let manifest_path = source
        .parent()
        .ok_or_else(|| "isolation package has no bootstrap-contracts parent".to_string())?
        .join("datasets.manifest.json");
    let manifest: serde_json::Value = serde_json::from_slice(
        &std::fs::read(&manifest_path)
            .map_err(|error| format!("cannot read {}: {error}", manifest_path.display()))?,
    )
    .map_err(|error| format!("invalid {}: {error}", manifest_path.display()))?;
    let contract = manifest["contracts"]
        .as_array()
        .and_then(|contracts| {
            contracts
                .iter()
                .find(|contract| contract["package"] == "isolation")
        })
        .ok_or_else(|| "isolation package is not declared in datasets.manifest.json".to_string())?;
    let datasets = contract["datasets"]
        .as_array()
        .ok_or_else(|| "isolation suites must be an array".to_string())?;
    let mut total = 0;
    for dataset in datasets {
        let id = dataset["id"]
            .as_str()
            .ok_or_else(|| "isolation suite ID must be a string".to_string())?;
        let path = dataset["path"]
            .as_str()
            .ok_or_else(|| format!("isolation suite {id} path must be a string"))?;
        std::env::set_var("OPEN_CONTRACT_BOOTSTRAP_DATASET_PATH", source.join(path));
        if let Some(schema) = dataset["schema"].as_str() {
            std::env::set_var(
                "OPEN_CONTRACT_BOOTSTRAP_DATASET_SCHEMA",
                source.join(schema),
            );
        } else {
            std::env::remove_var("OPEN_CONTRACT_BOOTSTRAP_DATASET_SCHEMA");
        }
        total += execute_selected_dataset(source.clone())?;
    }
    Ok(total)
}

fn execute_selected_dataset(source: PathBuf) -> Result<usize, String> {
    let selected_dataset = std::env::var_os("OPEN_CONTRACT_BOOTSTRAP_DATASET_PATH")
        .map(PathBuf::from)
        .ok_or_else(|| "isolation suite path was not selected".to_string())?;
    let coverage_root = source.join("../../../.coverage/bootstrap-contracts/isolation-fixtures");
    std::fs::create_dir_all(&coverage_root).map_err(|error| error.to_string())?;
    let workspace = tempfile::Builder::new()
        .prefix("dataset-")
        .tempdir_in(&coverage_root)
        .map_err(|error| error.to_string())?;
    let package = workspace
        .path()
        .join("runner/bootstrap-contracts/isolation");
    for relative in [
        "isolation-package.fixture.yaml",
        "public-interface.json",
        "Cargo.toml",
        "src/lib.rs",
        "src/backend.rs",
        "support/helper.py",
        "nested/contract.yaml",
        "nested/dataset.json",
        "nested/public-interface.json",
        "nested/src/validator.py",
        "private-source.txt",
    ] {
        let target = package.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::copy(source.join(relative), target).map_err(|error| error.to_string())?;
    }
    std::fs::copy(&selected_dataset, package.join("dataset.json"))
        .map_err(|error| error.to_string())?;
    // Exercise preservation of existing write files without depending on a prior run.
    for relative in [
        "reports/result.json",
        "reports/nested/result.json",
        "nested/reports/result.json",
    ] {
        let target = package.join(relative);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
        }
        std::fs::write(target, "").map_err(|error| error.to_string())?;
    }
    let plan = ManifestPlan::load(&package.join("isolation-package.fixture.yaml"))
        .map_err(|error| format!("cannot load isolation manifest: {error}"))?;
    let mut previous_root = None;
    #[cfg(coverage)]
    let capture_path = std::env::var_os("OPEN_CONTRACT_BOOTSTRAP_COVERAGE_SNAPSHOTS");
    #[cfg(coverage)]
    let mut snapshots = Vec::new();
    let result = run_cases(package.join("dataset.json"), |_, case| {
        #[cfg(coverage)]
        if capture_path.is_some() {
            unsafe { profile::reset_counters() };
        }
        let current = validate_case(&plan, &package, &previous_root, case)?;
        previous_root = Some(current);
        #[cfg(coverage)]
        if capture_path.is_some() {
            snapshots.push((case.id.clone(), profile::snapshot()?));
        }
        Ok(())
    });
    #[cfg(coverage)]
    if let Some(path) = capture_path {
        profile::restore_aggregate(&snapshots)?;
        profile::write_snapshots(Path::new(&path), &snapshots)
            .map_err(|error| format!("cannot write coverage snapshots: {error}"))?;
    }
    result
}

#[cfg(coverage)]
#[path = "profile.rs"]
mod profile;

#[path = "dataset_setup.rs"]
mod dataset_setup;

pub(crate) fn validate_case(
    plan: &ManifestPlan,
    package: &Path,
    previous_root: &Option<PathBuf>,
    case: &DatasetCase,
) -> Result<PathBuf, String> {
    let operation = case.input.get("operation").and_then(Value::as_str);
    if operation.is_none() {
        ensure!(
            case.expected_value()?["rejected"] == true,
            "case {:?} has no input.operation and is not expected to be rejected",
            case.id
        );
        return Ok(package.to_path_buf());
    }
    if operation == Some("stage-root-without-nested-contracts") {
        check_root_only_staging(case.expected_value()?)?;
        return Ok(package.to_path_buf());
    }
    if operation == Some("stage-contract-tree") {
        dataset_setup::run_staging_failure(
            case.id.as_str(),
            case.setup.as_deref(),
            plan,
            &case.input,
            case.expected.as_ref(),
            case.predicate.as_deref(),
        )?;
        return Ok(package.to_path_buf());
    }
    if operation == Some("stage-backend") {
        dataset_setup::run_staging_backend(
            case.id.as_str(),
            case.setup.as_deref(),
            plan,
            &case.input,
            case.expected.as_ref(),
            case.predicate.as_deref(),
        )?;
        return Ok(package.to_path_buf());
    }
    if operation == Some("auto-backend") {
        dataset_setup::run_with_case_setup(
            case.id.as_str(),
            case.setup.as_deref(),
            package,
            || {
                let runtime = case.input["isolation_runtime"].as_str().map(Path::new);
                let (backend, attempts) = runner_isolation::auto_backend(runtime);
                let observed_backend = match backend {
                    Backend::TempDir => "tempdir",
                    Backend::None => "none",
                    Backend::Bubblewrap => "bwrap",
                    Backend::Landlock => "landlock",
                };
                let expected = case.expected_value()?;
                ensure!(
                    expected["backend"].as_str() == Some(observed_backend),
                    "expected auto backend {:?}, observed {observed_backend:?}",
                    expected["backend"]
                );
                if let Some(expected_attempts) = expected["failed_probes"].as_u64() {
                    ensure!(
                        attempts.len() as u64 == expected_attempts,
                        "expected {expected_attempts} failed probes, observed {}",
                        attempts.len()
                    );
                }
                if let Some(expected_message) = expected["first_probe_message_contains"].as_str() {
                    let first_attempt = attempts
                        .first()
                        .ok_or_else(|| "expected a failed Bubblewrap probe".to_string())?;
                    ensure!(
                        first_attempt.contains(expected_message),
                        "expected first probe message to contain {expected_message:?}, observed {first_attempt:?}"
                    );
                }
                Ok(())
            },
        )?;
        return Ok(package.to_path_buf());
    }
    let tree =
        StagedTree::create(plan).map_err(|error| format!("cannot stage package: {error}"))?;
    let current_root = tree.root.clone();
    if let Some(previous) = previous_root {
        ensure!(previous != &tree.root, "root was not randomized");
    }
    let package_root = tree.root.clone();
    dataset_setup::run_with_case_setup(
        case.id.as_str(),
        case.setup.as_deref(),
        &package_root,
        || validate_case_with_tree(package, case, tree),
    )?;
    Ok(current_root)
}

fn check_root_only_staging(expected: &Value) -> Result<(), String> {
    let package = tempfile::tempdir().map_err(|error| error.to_string())?;
    write(package.path().join("dataset.json"), "{}")?;
    std::fs::create_dir_all(package.path().join("src")).map_err(|error| error.to_string())?;
    write(
        package.path().join("src/validator.py"),
        "def validate(value): return value\n",
    )?;
    write(
        package.path().join("public-interface.json"),
        PUBLIC_INTERFACE,
    )?;
    std::fs::create_dir_all(package.path().join("child")).map_err(|error| error.to_string())?;
    write(package.path().join("child/dataset.json"), "{}")?;
    std::fs::create_dir_all(package.path().join("child/src")).map_err(|error| error.to_string())?;
    write(
        package.path().join("child/src/validator.py"),
        "def validate(value): return value\n",
    )?;
    write(
        package.path().join("child/public-interface.json"),
        PUBLIC_INTERFACE,
    )?;
    write(
        package.path().join("child/contract.yaml"),
        "version: '1'\nname: child\ndatasets: [dataset.json]\nimplementation: {sources: [src], interface: [public-interface.json]}\nfilesystem: {read: [dataset.json, public-interface.json, src], write: []}\n",
    )?;
    write(
        package.path().join("contract.yaml"),
        "version: '1'\nname: root\ndatasets: [dataset.json]\nimplementation: {sources: [src], interface: [public-interface.json]}\nnested_contracts: [child/contract.yaml]\nfilesystem: {read: [dataset.json, public-interface.json, src, child/contract.yaml], write: []}\n",
    )?;
    let plan = ManifestPlan::load(&package.path().join("contract.yaml"))
        .map_err(|error| format!("root-only fixture {}: {error}", package.path().display()))?;
    let tree =
        StagedTree::create_for_backend_with_nested_contracts(&plan, Backend::TempDir, None, false)
            .map_err(|error| format!("root-only fixture staging: {error}"))?;
    let names = tree
        .manifests
        .iter()
        .map(|(manifest, _)| manifest.manifest.name.as_str())
        .collect::<Vec<_>>();
    ensure!(
        names == ["root"],
        "expected only root manifest, got {names:?}"
    );
    ensure!(
        !tree.root.join("child/dataset.json").exists(),
        "nested dataset was staged despite root-only mode"
    );
    ensure!(expected["root_only"] == true, "expected.root_only is false");

    let graph = tempfile::tempdir().map_err(|error| error.to_string())?;
    for (directory, name, nested) in [
        ("left", "left", Some("../shared/contract.yaml")),
        ("right", "right", Some("../shared/contract.yaml")),
        ("shared", "shared", None),
    ] {
        let package_root = graph.path().join(directory);
        std::fs::create_dir_all(&package_root).map_err(|error| error.to_string())?;
        write(package_root.join("dataset.json"), "{}")?;
        std::fs::create_dir_all(package_root.join("src")).map_err(|error| error.to_string())?;
        write(
            package_root.join("src/validator.py"),
            "def validate(value): return value\n",
        )?;
        write(package_root.join("public-interface.json"), PUBLIC_INTERFACE)?;
        let nested_section = nested.map_or(String::new(), |path| {
            format!("nested_contracts: [{path}]\n")
        });
        let read_nested = nested.map_or(String::new(), |path| format!(", {path}"));
        write(
            package_root.join("contract.yaml"),
            &format!(
                "version: '1'\nname: {name}\ndatasets: [dataset.json]\nimplementation: {{sources: [src], interface: [public-interface.json]}}\n{nested_section}filesystem: {{read: [dataset.json, public-interface.json, src{read_nested}], write: []}}\n"
            ),
        )?;
    }
    std::fs::create_dir_all(graph.path()).map_err(|error| error.to_string())?;
    write(graph.path().join("dataset.json"), "{}")?;
    std::fs::create_dir_all(graph.path().join("src")).map_err(|error| error.to_string())?;
    write(
        graph.path().join("src/validator.py"),
        "def validate(value): return value\n",
    )?;
    write(graph.path().join("public-interface.json"), PUBLIC_INTERFACE)?;
    write(
        graph.path().join("contract.yaml"),
        "version: '1'\nname: graph-root\ndatasets: [dataset.json]\nimplementation: {sources: [src], interface: [public-interface.json]}\nnested_contracts: [left/contract.yaml, right/contract.yaml]\nfilesystem: {read: [dataset.json, public-interface.json, src, left/contract.yaml, right/contract.yaml], write: []}\n",
    )?;
    let graph_plan = ManifestPlan::load(&graph.path().join("contract.yaml"))?;
    let graph_tree = StagedTree::create_for_backend_with_nested_contracts(
        &graph_plan,
        Backend::TempDir,
        None,
        true,
    )?;
    let shared_count = graph_tree
        .manifests
        .iter()
        .filter(|(manifest, _)| manifest.manifest.name == "shared")
        .count();
    ensure!(
        graph_tree.manifests.len() == 4 && shared_count == 1,
        "shared nested manifest should be planned once, got {} manifests and {shared_count} shared entries",
        graph_tree.manifests.len()
    );
    Ok(())
}

fn validate_case_with_tree(
    package: &Path,
    case: &DatasetCase,
    tree: StagedTree,
) -> Result<(), String> {
    let input = &case.input;
    let expected = case.expected_value()?;
    let operation = input["operation"]
        .as_str()
        .ok_or_else(|| "input.operation must be a string".to_string())?;
    match operation {
        "reject-cycle-and-package-escape" => check_cycle_and_escape(expected)?,
        "reject-invalid-staged-paths" => check_invalid_paths(tree, expected)?,
        "command" => check_command(&tree, input, expected)?,
        "command-at" => check_command_at(&tree, input, expected)?,
        "command-not-found" => check_missing_command(&tree, expected)?,
        "broken-stdin-pipe" => check_broken_pipe(&tree, expected)?,
        "missing-bubblewrap" => check_missing_bubblewrap(&tree, expected)?,
        "isolation-runtime-manifest" => check_isolation_runtime_manifest(&tree, expected)?,
        "command-runtime-resolution" => check_command_runtime_resolution(&tree, input, expected)?,
        "runtime-environment-resolution" => check_runtime_environment_resolution(input, expected)?,
        "bubblewrap-invalid-root" => check_bubblewrap_invalid_root(tree, expected)?,
        "additional-write-path" => check_additional_write_path(&tree, expected)?,
        "deny-private-read" => check_private_read(&tree, package, expected)?,
        "bwrap-command" => check_bubblewrap_command(&tree, expected)?,
        "empty-command" => check_empty_command(&tree, input, expected)?,
        other => return Err(format!("unsupported operation {other:?}")),
    }
    Ok(())
}

fn check_isolation_runtime_manifest(tree: &StagedTree, expected: &Value) -> Result<(), String> {
    let temporary = tempfile::tempdir().map_err(|error| error.to_string())?;
    let runtime_manifest = temporary.path().join("runtime.yaml");
    std::fs::create_dir(temporary.path().join("runtime-output"))
        .map_err(|error| error.to_string())?;
    std::fs::write(
        &runtime_manifest,
        "version: 1\nfilesystem: {read: [/usr], write: [runtime-output]}\nenvironment: {inherit: [PATH], assignments: [{name: PATH, value: '${PATH:-/usr/local/bin:/usr/bin:/bin}'}, {name: RUNTIME_MARKER, value: from-runtime-yaml}]}\n",
    )
    .map_err(|error| error.to_string())?;

    let fake_bin = tempfile::tempdir().map_err(|error| error.to_string())?;
    let launcher = fake_bin.path().join("bwrap");
    std::fs::write(&launcher, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n")
        .map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| error.to_string())?;
    }
    let previous_path = std::env::var_os("PATH");
    let fake_path = match &previous_path {
        Some(path) => format!("{}:{}", fake_bin.path().display(), path.to_string_lossy()),
        None => fake_bin.path().display().to_string(),
    };
    std::env::set_var("PATH", fake_path);
    let custom_tree =
        StagedTree::create_with_runtime(&tree.root_plan, Some(runtime_manifest.clone()))?;
    let invocation = custom_tree.run_command(
        Backend::Bubblewrap,
        &custom_tree.root,
        &["true".into()],
        b"",
    );
    if let Some(path) = previous_path {
        std::env::set_var("PATH", path);
    } else {
        std::env::remove_var("PATH");
    }
    let output = invocation?;
    let arguments = String::from_utf8_lossy(&output.stdout);
    ensure!(
        arguments.contains("RUNTIME_MARKER")
            && arguments.contains("from-runtime-yaml")
            && arguments.contains("/usr/bin")
            && arguments.contains("runtime-output"),
        "explicit isolation runtime was not applied to Bubblewrap"
    );

    let marker = temporary.path().join("runtime-output").join("landlock-marker");
    let landlock_output = custom_tree.run_command(
        Backend::Landlock,
        &custom_tree.root,
        &["/usr/bin/touch".into(), marker.to_string_lossy().into_owned()],
        b"",
    )?;
    ensure!(
        landlock_output.status.success() && marker.is_file(),
        "explicit runtime filesystem.write was not applied to Landlock"
    );

    let invalid_manifests = [
        (
            "missing.yaml",
            "version: 1\n".to_string(),
            "cannot read isolation runtime manifest",
        ),
        (
            "invalid.yaml",
            "version: [\n".to_string(),
            "invalid SandboxPolicy manifest",
        ),
        (
            "unsupported.yaml",
            "version: 2\n".to_string(),
            "unsupported SandboxPolicy manifest version",
        ),
        (
            "relative.yaml",
            "version: 1\nfilesystem: {read: [relative]}\n".to_string(),
            "SandboxPolicy filesystem path",
        ),
        (
            "unavailable.yaml",
            format!(
                "version: 1\nfilesystem: {{read: [{}]}}\n",
                temporary.path().join("not-present").display()
            ),
            "SandboxPolicy filesystem path",
        ),
    ];
    for (name, contents, message) in invalid_manifests {
        let path = temporary.path().join(name);
        if name != "missing.yaml" {
            std::fs::write(&path, contents).map_err(|error| error.to_string())?;
        }
        let custom_tree = StagedTree::create_with_runtime(&tree.root_plan, Some(path))?;
        let error = custom_tree
            .run_command(
                Backend::Bubblewrap,
                &custom_tree.root,
                &["true".into()],
                b"",
            )
            .err()
            .ok_or_else(|| format!("invalid isolation runtime {name} was accepted"))?;
        ensure!(
            error.contains(message),
            "unexpected isolation runtime error: {error}"
        );
    }
    let optional_runtime = temporary.path().join("optional.yaml");
    std::fs::write(
        &optional_runtime,
        format!(
            "version: 1\nstrict: false\nfilesystem: {{read: [{}]}}\n",
            temporary.path().join("optional-host-root").display()
        ),
    )
    .map_err(|error| error.to_string())?;
    let optional_tree = StagedTree::create_with_runtime(&tree.root_plan, Some(optional_runtime))?;
    optional_tree
        .plan_command_at(
            Backend::Landlock,
            &optional_tree.root,
            &["/bin/true".into()],
        )
        .map_err(|error| format!("non-strict backend policy rejected a missing path: {error}"))?;
    ensure!(
        expected["override_applied"] == true,
        "expected.override_applied is false"
    );
    ensure!(
        expected["invalid_manifests_rejected"] == true,
        "expected.invalid_manifests_rejected is false"
    );
    exercise_language_adapter_runtime_manifest(expected)?;
    Ok(())
}

fn exercise_language_adapter_runtime_manifest(expected: &Value) -> Result<(), String> {
    let package = tempfile::tempdir().map_err(|error| error.to_string())?;
    let adapter = package.path().join("adapter");
    std::fs::create_dir_all(&adapter).map_err(|error| error.to_string())?;
    std::fs::create_dir_all(package.path().join("src")).map_err(|error| error.to_string())?;
    write(package.path().join("dataset.yaml"), "cases: []\n")?;
    write(package.path().join("src/api.rs"), "pub fn api() {}\n")?;
    write(
        package.path().join("public-interface.json"),
        PUBLIC_INTERFACE,
    )?;
    write(adapter.join("helper.py"), "# adapter fixture\n")?;
    write(adapter.join("other.py"), "# undeclared adapter fixture\n")?;
    let manifest = package.path().join("contract.yaml");
    write(
        &manifest,
        "version: '1'\nname: language-adapter-fixture\ndatasets: [dataset.yaml]\nimplementation: {sources: [src], interface: [public-interface.json]}\nlanguage_adapter: adapter/runtime.yaml\nfilesystem: {read: [dataset.yaml, public-interface.json, src, adapter], write: []}\n",
    )?;
    let runtime_manifest = adapter.join("runtime.yaml");
    let adapter_root = adapter.canonicalize().map_err(|error| error.to_string())?;
    let valid_runtime = format!(
        "version: 1\nfilesystem: {{read: [{}, helper.py]}}\nenvironment: {{assignments: [{{name: OPEN_CONTRACT_LANGUAGE_ENTRYPOINT, value: helper.py}}, {{name: OPEN_CONTRACT_LANGUAGE_RUNTIME_MARKER, value: loaded}}, {{name: OPEN_CONTRACT_LANGUAGE_RUNTIME_FILE, value: helper.py}}]}}\n",
        adapter_root.display()
    );
    write(&runtime_manifest, &valid_runtime)?;
    crate::backend::resolve_runtime_environment(
        Backend::None,
        None,
        Some(&runtime_manifest),
        &std::collections::BTreeMap::new(),
    )
    .map_err(|error| format!("adapter host path policy did not resolve: {error}"))?;
    let plan = ManifestPlan::load(&manifest)
        .map_err(|error| format!("cannot load language adapter fixture contract: {error}"))?;
    let tree = StagedTree::create_for_backend(&plan, Backend::None, None)?;
    let output = tree.run_command_at(Backend::None, &tree.root, &["/usr/bin/env".into()], b"")?;
    ensure!(output.status.success(), "language adapter command failed");
    let stdout = String::from_utf8_lossy(&output.stdout);
    ensure!(
        stdout.contains("OPEN_CONTRACT_LANGUAGE_RUNTIME_MARKER=loaded")
            && stdout.contains(&format!(
                "OPEN_CONTRACT_LANGUAGE_ENTRYPOINT={}",
                adapter.join("helper.py").display()
            ))
            && stdout.contains("OPEN_CONTRACT_LANGUAGE_RUNTIME_FILE=helper.py"),
        "language adapter entrypoint, files, or environment were not applied"
    );

    write(
        &runtime_manifest,
        "version: 1\nstrict: false\nfilesystem: {read: [helper.py, optional.py]}\nenvironment: {assignments: [{name: OPEN_CONTRACT_LANGUAGE_ENTRYPOINT, value: helper.py}]}\n",
    )?;
    tree.plan_command_at(Backend::None, &tree.root, &["true".into()])
        .map_err(|error| format!("non-strict adapter policy rejected a missing path: {error}"))?;

    let expect_error = |contents: &str, needle: &str| -> Result<(), String> {
        write(&runtime_manifest, contents)?;
        let error = tree
            .plan_command_at(Backend::None, &tree.root, &["true".into()])
            .err()
            .ok_or_else(|| format!("language adapter runtime was accepted: {contents:?}"))?;
        ensure!(
            error.contains(needle),
            "unexpected language adapter error: {error}"
        );
        Ok(())
    };

    let checks = (|| {
        std::fs::remove_file(&runtime_manifest).map_err(|error| error.to_string())?;
        let missing_error = tree
            .plan_command_at(Backend::None, &tree.root, &["true".into()])
            .err()
            .ok_or_else(|| "missing language adapter runtime manifest was accepted".to_string())?;
        ensure!(
            missing_error.contains("cannot resolve language adapter runtime manifest"),
            "unexpected missing runtime manifest error: {missing_error}"
        );
        write(&runtime_manifest, &valid_runtime)?;

        std::fs::remove_file(&runtime_manifest).map_err(|error| error.to_string())?;
        std::fs::create_dir(&runtime_manifest).map_err(|error| error.to_string())?;
        let read_error = tree
            .plan_command_at(Backend::None, &tree.root, &["true".into()])
            .err()
            .ok_or_else(|| {
                "directory language adapter runtime manifest was accepted".to_string()
            })?;
        ensure!(
            read_error.contains("cannot read language adapter runtime manifest"),
            "unexpected unreadable runtime manifest error: {read_error}"
        );
        std::fs::remove_dir(&runtime_manifest).map_err(|error| error.to_string())?;

        expect_error("version: [\n", "invalid SandboxPolicy manifest")?;
        expect_error(
            "version: 2\nfilesystem: {read: [helper.py]}\n",
            "unsupported SandboxPolicy manifest version",
        )?;
        expect_error(
            "version: 1\nfilesystem: {read: []}\n",
            "declares no filesystem.read paths",
        )?;
        expect_error(
            "version: 1\nfilesystem: {read: [../helper.py]}\n",
            "relative filesystem paths cannot traverse above their package",
        )?;
        expect_error(
            "version: 1\nfilesystem: {read: [missing.py]}\n",
            "is unavailable",
        )?;
        expect_error(
            "version: 1\nfilesystem: {read: [helper.py]}\n",
            "requires environment variable OPEN_CONTRACT_LANGUAGE_ENTRYPOINT",
        )?;
        expect_error("version: 1\nfilesystem: {read: [helper.py]}\nenvironment: {assignments: [{name: OPEN_CONTRACT_LANGUAGE_ENTRYPOINT, value: missing.py}]}\n", "is unavailable")?;
        expect_error("version: 1\nfilesystem: {read: [helper.py]}\nenvironment: {assignments: [{name: OPEN_CONTRACT_LANGUAGE_ENTRYPOINT, value: other.py}]}\n", "outside SandboxPolicy filesystem.read")?;
        expect_error("version: 1\nfilesystem: {read: [helper.py]}\nenvironment: {assignments: [{name: INVALID}] }\n", "missing field `value`")?;

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().map_err(|error| error.to_string())?;
            write(outside.path().join("outside.py"), "# outside\n")?;
            std::os::unix::fs::symlink(
                outside.path().join("outside.py"),
                adapter.join("escape.py"),
            )
            .map_err(|error| error.to_string())?;
            expect_error(
                "version: 1\nfilesystem: {read: [.] }\nenvironment: {assignments: [{name: OPEN_CONTRACT_LANGUAGE_ENTRYPOINT, value: escape.py}]}\n",
                "escapes its package",
            )?;
            expect_error(
                "version: 1\nfilesystem: {read: [helper.py, escape.py]}\n",
                "relative filesystem path escapes its package",
            )?;
        }
        Ok(())
    })();
    let restore = write(&runtime_manifest, &valid_runtime);
    checks?;
    restore?;
    ensure!(
        expected["language_adapter_runtime_applied"] == true,
        "expected.language_adapter_runtime_applied is false"
    );
    ensure!(
        expected["invalid_language_adapter_manifests_rejected"] == true,
        "expected.invalid_language_adapter_manifests_rejected is false"
    );
    Ok(())
}

fn check_command_runtime_resolution(
    tree: &StagedTree,
    input: &Value,
    expected: &Value,
) -> Result<(), String> {
    let runtime_manifest = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
    let contents = input["runtime_yaml"]
        .as_str()
        .ok_or_else(|| "input.runtime_yaml must be a string".to_string())?;
    std::fs::write(runtime_manifest.path(), contents).map_err(|error| error.to_string())?;
    let custom_tree = StagedTree::create_with_runtime(
        &tree.root_plan,
        Some(runtime_manifest.path().to_path_buf()),
    )?;
    let command = input["command"]
        .as_array()
        .ok_or_else(|| "input.command must be an array".to_string())?
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "input.command entries must be strings".to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let error = custom_tree
        .run_command(Backend::Bubblewrap, &custom_tree.root, &command, b"")
        .err()
        .ok_or_else(|| "runtime accepted an unresolved command executable".to_string())?;
    let needle = expected["error_contains"]
        .as_str()
        .ok_or_else(|| "expected.error_contains must be a string".to_string())?;
    ensure!(error.contains(needle), "unexpected command error: {error}");
    Ok(())
}

fn check_runtime_environment_resolution(input: &Value, expected: &Value) -> Result<(), String> {
    let runtime = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
    let runtime_yaml = input["runtime_yaml"]
        .as_str()
        .ok_or("input.runtime_yaml must be a string")?;
    std::fs::write(runtime.path(), runtime_yaml).map_err(|error| error.to_string())?;
    let adapter_directory = tempfile::tempdir().map_err(|error| error.to_string())?;
    let adapter_entrypoint = adapter_directory.path().join("entry.py");
    std::fs::write(&adapter_entrypoint, "pass\n").map_err(|error| error.to_string())?;
    std::fs::create_dir_all(adapter_directory.path().join("subdir"))
        .map_err(|error| error.to_string())?;
    std::fs::write(
        adapter_directory.path().join("subdir/entry.py"),
        "# environment path fixture\n",
    )
    .map_err(|error| error.to_string())?;
    let adapter_manifest = adapter_directory.path().join("runtime.yaml");
    let adapter_yaml = input["adapter_yaml"]
        .as_str()
        .ok_or("input.adapter_yaml must be a string")?;
    std::fs::write(&adapter_manifest, adapter_yaml).map_err(|error| error.to_string())?;
    let external_name = input["external_name"]
        .as_str()
        .ok_or("input.external_name must be a string")?;
    let prior = std::env::var_os(external_name);
    if input["external_non_utf8"] == true {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            std::env::set_var(external_name, std::ffi::OsString::from_vec(vec![0xff]));
        }
        #[cfg(not(unix))]
        return Err("non-UTF-8 environment test requires a Unix host".into());
    } else if let Some(value) = input["external_value"].as_str() {
        std::env::set_var(external_name, value);
    } else {
        std::env::remove_var(external_name);
    }
    let environment: std::collections::BTreeMap<String, String> =
        serde_json::from_value(input["environment"].clone())
            .map_err(|error| format!("invalid input.environment: {error}"))?;
    let command = input["command"]
        .as_array()
        .ok_or("input.command must be an array")?
        .iter()
        .map(|value| {
            value
                .as_str()
                .map(str::to_owned)
                .ok_or("command values must be strings")
        })
        .collect::<Result<Vec<_>, _>>()?;
    let result = resolve_setup_command(
        Backend::Landlock,
        &command,
        Some(runtime.path()),
        Some(&adapter_manifest),
        &environment,
    );
    let manifest_value = if expected["resolved_manifest_value"].as_str().is_some() {
        let resolved_environment = runner_isolation::resolve_manifest_environment(
            Backend::Landlock,
            Some(runtime.path()),
            Some(&adapter_manifest),
            &environment,
        )?;
        Some(runner_isolation::expand_manifest_value(
            "${ADAPTER_ENTRY}",
            &resolved_environment,
            "fixture environment value",
        )?)
    } else {
        None
    };
    let overridden_environment = if let Some(name) = expected["overridden_environment_value"].as_str() {
        let mut overridden = environment.clone();
        overridden.insert(name.to_owned(), "contract-path-override".to_owned());
        Some(runner_isolation::resolve_manifest_environment(
            Backend::Landlock,
            Some(runtime.path()),
            Some(&adapter_manifest),
            &overridden,
        )?)
    } else {
        None
    };
    let manifest_resolution_error = if expected["resolve_manifest_error_contains"].as_str().is_some() {
        Some(
            runner_isolation::resolve_manifest_environment(
                Backend::Landlock,
                Some(runtime.path()),
                Some(&adapter_manifest),
                &environment,
            )
            .err()
            .ok_or_else(|| "expected manifest environment resolution to fail".to_owned())?,
        )
    } else {
        None
    };
    match prior {
        Some(value) => std::env::set_var(external_name, value),
        None => std::env::remove_var(external_name),
    }
    if let Some(needle) = expected["error_contains"].as_str() {
        let error = result
            .err()
            .ok_or_else(|| "expected runtime environment resolution to fail".to_string())?;
        ensure!(
            error.contains(needle),
            "unexpected runtime environment error: {error}"
        );
        if let Some(manifest_needle) = expected["resolve_manifest_error_contains"].as_str() {
            let manifest_error = manifest_resolution_error
                .as_deref()
                .ok_or("manifest environment error was not captured")?;
            ensure!(
                manifest_error.contains(manifest_needle),
                "unexpected manifest environment error: {manifest_error}"
            );
        }
        return Ok(());
    }
    let (command, resolved) = result?;
    if let Some(value) = expected["expanded_argument"].as_str() {
        ensure!(
            command.get(1).is_some_and(|argument| argument == value),
            "command environment reference was not expanded"
        );
    }
    for (name, value) in expected["resolved_environment"]
        .as_object()
        .into_iter()
        .flatten()
    {
        ensure!(
            resolved.get(name).map(String::as_str) == value.as_str(),
            "resolved environment value for {name} did not match"
        );
    }
    for name in expected["resolved_environment_paths"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        let value = resolved
            .get(name)
            .ok_or_else(|| format!("resolved environment path {name} is missing"))?;
        ensure!(
            Path::new(value).is_absolute() && Path::new(value).is_file(),
            "resolved environment path {name} is not an existing absolute file"
        );
    }
    if let Some(value) = expected["resolved_manifest_value"].as_str() {
        ensure!(
            manifest_value.as_deref() == Some(value),
            "generic assignment value was unexpectedly treated as a package path"
        );
    }
    if let Some(name) = expected["overridden_environment_value"].as_str() {
        let resolved = overridden_environment
            .as_ref()
            .ok_or("overridden environment value was not resolved")?;
        ensure!(
            resolved.get(name).is_some_and(|value| value == "contract-path-override"),
            "contract environment did not override the adapter environment value"
        );
    }
    Ok(())
}

fn check_cycle_and_escape(expected: &Value) -> Result<(), String> {
    let cycle_root = tempfile::tempdir().map_err(|error| error.to_string())?;
    write(cycle_root.path().join("dataset.json"), "{}")?;
    std::fs::create_dir_all(cycle_root.path().join("src")).map_err(|error| error.to_string())?;
    write(
        cycle_root.path().join("src/validator.py"),
        "def validate(x): return x\n",
    )?;
    write(
        cycle_root.path().join("public-interface.json"),
        PUBLIC_INTERFACE,
    )?;
    write(
        cycle_root.path().join("contract.yaml"),
        "version: '1'\nname: cycle\ndatasets: [dataset.json]\nimplementation: {sources: [src], interface: [public-interface.json]}\nnested_contracts: [contract.yaml]\nfilesystem: {read: [dataset.json, public-interface.json, src, contract.yaml], write: []}\n",
    )?;
    let cycle = ManifestPlan::load(&cycle_root.path().join("contract.yaml"))
        .map_err(|error| format!("cycle fixture manifest: {error}"))?;
    let cycle_error = StagedTree::create(&cycle)
        .err()
        .ok_or_else(|| "nested cycle was unexpectedly accepted".to_string())?;
    ensure!(
        cycle_error.contains("cycle detected"),
        "unexpected cycle error: {cycle_error}"
    );

    #[cfg(unix)]
    {
        let package = tempfile::tempdir().map_err(|error| error.to_string())?;
        let outside = tempfile::tempdir().map_err(|error| error.to_string())?;
        write(package.path().join("dataset.json"), "{}")?;
        std::fs::create_dir_all(package.path().join("src")).map_err(|error| error.to_string())?;
        write(
            package.path().join("src/validator.py"),
            "def validate(x): return x\n",
        )?;
        write(
            package.path().join("public-interface.json"),
            PUBLIC_INTERFACE,
        )?;
        std::fs::create_dir(package.path().join("escape")).map_err(|error| error.to_string())?;
        write(package.path().join("escape/child"), "inside")?;
        write(outside.path().join("secret"), "secret")?;
        write(
            package.path().join("contract.yaml"),
            "version: '1'\nname: symlink-escape\ndatasets: [dataset.json]\nimplementation: {sources: [src], interface: [public-interface.json]}\nfilesystem: {read: [dataset.json, public-interface.json, src, escape], write: []}\n",
        )?;
        let plan = ManifestPlan::load(&package.path().join("contract.yaml"))
            .map_err(|error| format!("symlink fixture manifest: {error}"))?;
        std::fs::remove_dir_all(package.path().join("escape"))
            .map_err(|error| error.to_string())?;
        std::os::unix::fs::symlink(outside.path(), package.path().join("escape"))
            .map_err(|error| error.to_string())?;
        let error = StagedTree::create(&plan)
            .err()
            .ok_or_else(|| "package escape symlink was unexpectedly accepted".to_string())?;
        ensure!(
            error.contains("escapes its package"),
            "unexpected package escape error: {error}"
        );
    }
    ensure!(
        expected["cycle_rejected"] == true,
        "cycle expectation is invalid"
    );
    ensure!(
        expected["package_escape_rejected"] == true,
        "escape expectation is invalid"
    );
    Ok(())
}

fn check_invalid_paths(mut tree: StagedTree, expected: &Value) -> Result<(), String> {
    tree.read.push("..".into());
    let invalid = tree
        .run_command(Backend::Landlock, &tree.root, &["true".into()], b"")
        .err()
        .ok_or_else(|| "relative parent path was unexpectedly accepted".to_string())?;
    ensure!(
        invalid.contains("staged path escapes package root"),
        "unexpected path error: {invalid}"
    );
    tree.read.pop();
    ensure!(
        expected["relative_parent_rejected"] == true,
        "relative parent path expectation is invalid"
    );
    Ok(())
}

fn check_command(tree: &StagedTree, input: &Value, expected: &Value) -> Result<(), String> {
    let backend_name = input["backend"]
        .as_str()
        .ok_or_else(|| "input.backend must select an isolation backend".to_string())?;
    let backend = match backend_name {
        "none" => Backend::None,
        "landlock" => Backend::Landlock,
        "bwrap" => Backend::Bubblewrap,
        other => return Err(format!("unknown isolation backend {other:?}")),
    };
    let command = input
        .get("command")
        .ok_or_else(|| "input.command is required".to_string())?
        .as_array()
        .ok_or_else(|| "command input command must be an array".to_string())?
        .iter()
        .map(|argument| {
            argument
                .as_str()
                .map(str::to_owned)
                .ok_or_else(|| "command input arguments must be strings".to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    let stdin = input["stdin"].as_str().unwrap_or_default();
    let mut runtime_root_name = None;
    let result = if let Some(runtime_yaml) = input["runtime_yaml"].as_str() {
        let runtime_manifest = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
        std::fs::write(runtime_manifest.path(), runtime_yaml).map_err(|error| error.to_string())?;
        let custom_tree = StagedTree::create_with_runtime(
            &tree.root_plan,
            Some(runtime_manifest.path().to_path_buf()),
        )?;
        runtime_root_name = custom_tree
            .root
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned);
        let package_root_input = input["runtime_package_root_input"].as_str();
        let prior_package_root = package_root_input.and_then(|name| std::env::var_os(name));
        if let Some(name) = package_root_input {
            std::env::set_var(name, &custom_tree.root);
        }
        let result =
            custom_tree.run_command(backend, &custom_tree.root, &command, stdin.as_bytes());
        if let Some(name) = package_root_input {
            match prior_package_root {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
        result
    } else {
        tree.run_command(backend, &tree.root, &command, stdin.as_bytes())
    };
    if let Some(needle) = expected["error_contains"].as_str() {
        let error = result
            .err()
            .ok_or_else(|| format!("expected command error containing {needle:?}"))?;
        ensure!(error.contains(needle), "unexpected command error: {error}");
        return Ok(());
    }
    let output = result?;
    if expected["success"] == false {
        ensure!(
            !output.status.success(),
            "expected command failure, got successful exit"
        );
        if let Some(code) = expected["exit_code"].as_i64() {
            ensure!(
                output.status.code() == Some(code as i32),
                "expected command exit code {code}, got {:?}",
                output.status.code()
            );
        }
        return Ok(());
    }
    ensure!(
        output.status.success(),
        "command failed: {}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    if let Some(expected_stdout) = expected["stdout"].as_str() {
        ensure!(stdout == expected_stdout, "stdout mismatch");
    }
    if let Some(expected_contains) = expected["stdout_contains"].as_str() {
        ensure!(
            stdout.contains(expected_contains),
            "stdout did not contain {expected_contains:?}"
        );
    }
    if expected["stdout_contains_staged_subpath"] == true {
        let root_name = runtime_root_name
            .as_deref()
            .or_else(|| tree.root.file_name().and_then(|name| name.to_str()))
            .ok_or_else(|| "staged root has no usable directory name".to_string())?;
        ensure!(
            stdout.contains(&format!("/contract/{root_name}/support")),
            "package-relative command argument was not mapped into the Bubblewrap root"
        );
    }
    ensure!(expected["success"] == true, "expected.success is false");
    Ok(())
}

fn check_command_at(tree: &StagedTree, input: &Value, expected: &Value) -> Result<(), String> {
    let working_directory = input["working_directory"]
        .as_str()
        .ok_or_else(|| "input.working_directory must be a string".to_string())?;
    let working_directory = tree.root.join(working_directory);
    if let Some(needle) = expected["error_contains"].as_str() {
        let error = tree
            .run_command_at(Backend::None, &working_directory, &["/bin/pwd".into()], b"")
            .err()
            .ok_or_else(|| format!("expected working-directory error containing {needle:?}"))?;
        ensure!(
            error.contains(needle),
            "unexpected working-directory error: {error}"
        );
        return Ok(());
    }
    let backend = match input["backend"].as_str().unwrap_or("none") {
        "none" => Backend::None,
        "landlock" => Backend::Landlock,
        "bwrap" => Backend::Bubblewrap,
        other => return Err(format!("unknown isolation backend {other:?}")),
    };
    let command = input["command"]
        .as_array()
        .map(|arguments| {
            arguments
                .iter()
                .map(|argument| {
                    argument
                        .as_str()
                        .map(str::to_owned)
                        .ok_or_else(|| "command input arguments must be strings".to_string())
                })
                .collect::<Result<Vec<_>, _>>()
        })
        .transpose()?
        .unwrap_or_else(|| vec!["/bin/pwd".into()]);
    let output = tree.run_command_at(backend, &working_directory, &command, b"")?;
    ensure!(output.status.success(), "command failed: {}", output.status);
    if expected["success"] == true {
        return Ok(());
    }
    let expected_name = expected["working_directory"]
        .as_str()
        .ok_or_else(|| "expected.working_directory must be a string".to_string())?;
    ensure!(
        Path::new(String::from_utf8_lossy(&output.stdout).trim())
            .file_name()
            .and_then(|name| name.to_str())
            == Some(expected_name),
        "contract command ran from the wrong package directory"
    );
    let outside = tree
        .root
        .parent()
        .ok_or_else(|| "staged root has no parent".to_string())?;
    let error = tree
        .run_command_at(Backend::None, outside, &["true".into()], b"")
        .err()
        .ok_or_else(|| "outside working directory was accepted".to_string())?;
    ensure!(
        error.contains("inside the staged contract tree"),
        "unexpected outside working directory error: {error}"
    );
    ensure!(
        expected["outside_rejected"] == true,
        "outside rejection expectation is false"
    );
    Ok(())
}

fn check_missing_command(tree: &StagedTree, expected: &Value) -> Result<(), String> {
    let error = tree
        .run_command(
            Backend::Landlock,
            &tree.root,
            &["open-contract-command-that-does-not-exist".into()],
            b"",
        )
        .err()
        .ok_or_else(|| "missing executable was unexpectedly accepted".to_string())?;
    ensure!(!error.is_empty(), "missing executable error was empty");
    ensure!(expected["rejected"] == true, "expected.rejected is false");
    Ok(())
}

fn check_broken_pipe(tree: &StagedTree, expected: &Value) -> Result<(), String> {
    let error = tree
        .run_command(
            Backend::None,
            &tree.root,
            &["/bin/true".into()],
            &vec![b'x'; 4 * 1024 * 1024],
        )
        .err()
        .ok_or_else(|| "closed command stdin pipe was unexpectedly accepted".to_string())?;
    ensure!(
        error.contains("failed writing command input"),
        "unexpected stdin error: {error}"
    );
    ensure!(expected["rejected"] == true, "expected.rejected is false");
    Ok(())
}

fn check_missing_bubblewrap(tree: &StagedTree, expected: &Value) -> Result<(), String> {
    let previous = std::env::var_os("PATH");
    std::env::set_var("PATH", "");
    let result = tree.run_command(Backend::Bubblewrap, &tree.root, &["true".into()], b"");
    if let Some(path) = previous {
        std::env::set_var("PATH", path);
    } else {
        std::env::remove_var("PATH");
    }
    let error = result
        .err()
        .ok_or_else(|| "missing bwrap was unexpectedly accepted".to_string())?;
    ensure!(
        error.contains("bwrap is not installed"),
        "unexpected bwrap error: {error}"
    );
    ensure!(expected["rejected"] == true, "expected.rejected is false");
    Ok(())
}

fn check_bubblewrap_invalid_root(mut tree: StagedTree, expected: &Value) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    tree.read.clear();
    tree.write.clear();
    let fake_bin = tempfile::tempdir().map_err(|error| error.to_string())?;
    let launcher = fake_bin.path().join("bwrap");
    write(&launcher, "#!/bin/sh\ncat\n")?;
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))
        .map_err(|error| error.to_string())?;
    let previous = std::env::var_os("PATH");
    let path = match &previous {
        Some(old) => format!("{}:{}", fake_bin.path().display(), old.to_string_lossy()),
        None => fake_bin.path().display().to_string(),
    };
    std::env::set_var("PATH", path);
    let result = tree.run_command(Backend::Bubblewrap, Path::new("/"), &["true".into()], b"");
    if let Some(path) = previous {
        std::env::set_var("PATH", path);
    } else {
        std::env::remove_var("PATH");
    }
    let error = result
        .err()
        .ok_or_else(|| "path without package name was unexpectedly accepted".to_string())?;
    ensure!(
        error.contains("randomized root name"),
        "unexpected guest-root error: {error}"
    );
    ensure!(expected["rejected"] == true, "expected.rejected is false");
    Ok(())
}

fn check_private_read(tree: &StagedTree, package: &Path, expected: &Value) -> Result<(), String> {
    let private_source = package.join("private-source.txt");
    let output = tree.run_command(
        Backend::Landlock,
        &tree.root,
        &[
            "/bin/cat".into(),
            private_source.to_string_lossy().into_owned(),
        ],
        b"",
    )?;
    ensure!(
        output.status.code() == Some(1),
        "private file read unexpectedly succeeded: {}",
        output.status
    );
    ensure!(expected["denied"] == true, "expected.denied is false");
    Ok(())
}

fn check_bubblewrap_command(tree: &StagedTree, expected: &Value) -> Result<(), String> {
    let output = tree.run_command(
        Backend::Bubblewrap,
        &tree.root,
        &["/bin/echo".into(), "bubblewrap command".into()],
        b"",
    )?;
    if output.status.success() {
        ensure!(
            String::from_utf8_lossy(&output.stdout) == "bubblewrap command",
            "Bubblewrap stdout mismatch"
        );
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        ensure!(
            stderr.contains("No permissions to create new namespace"),
            "unexpected Bubblewrap failure: {stderr}"
        );
        ensure!(
            expected["namespace_unavailable"] == true,
            "expected namespace-unavailable outcome"
        );
    }
    ensure!(expected["attempted"] == true, "expected.attempted is false");
    Ok(())
}

fn check_additional_write_path(tree: &StagedTree, expected: &Value) -> Result<(), String> {
    let relative_error = tree
        .run_command_at_with_writable_paths(
            Backend::Bubblewrap,
            &tree.root,
            &["/bin/true".into()],
            b"",
            &[PathBuf::from("relative-output")],
        )
        .err()
        .ok_or_else(|| "relative additional writable path was accepted".to_string())?;
    ensure!(
        relative_error.contains("additional writable path must be absolute"),
        "unexpected relative writable path error: {relative_error}"
    );
    let landlock_relative_error = tree
        .run_command_at_with_writable_paths(
            Backend::Landlock,
            &tree.root,
            &["/bin/true".into()],
            b"",
            &[PathBuf::from("relative-output")],
        )
        .err()
        .ok_or_else(|| "relative Landlock writable path was accepted".to_string())?;
    ensure!(
        landlock_relative_error.contains("additional writable path must be absolute"),
        "unexpected Landlock writable path error: {landlock_relative_error}"
    );

    let missing = tree.root.join("missing-external-output");
    let missing_error = tree
        .run_command_at_with_writable_paths(
            Backend::Bubblewrap,
            &tree.root,
            &["/bin/true".into()],
            b"",
            &[missing],
        )
        .err()
        .ok_or_else(|| "missing additional writable path was accepted".to_string())?;
    ensure!(
        missing_error.contains("additional writable path")
            && missing_error.contains("is unavailable"),
        "unexpected missing writable path error: {missing_error}"
    );

    let file = tempfile::NamedTempFile::new().map_err(|error| error.to_string())?;
    let file_error = tree
        .run_command_at_with_writable_paths(
            Backend::Bubblewrap,
            &tree.root,
            &["/bin/true".into()],
            b"",
            &[file.path().to_path_buf()],
        )
        .err()
        .ok_or_else(|| "file additional writable path was accepted".to_string())?;
    ensure!(
        file_error.contains("additional writable path is not a directory"),
        "unexpected file writable path error: {file_error}"
    );

    let external = tempfile::tempdir().map_err(|error| error.to_string())?;
    let _landlock_result = tree.run_command_at_with_writable_paths(
        Backend::Landlock,
        &tree.root,
        &["/bin/true".into()],
        b"",
        &[external.path().to_path_buf()],
    );
    let fake_bin = tempfile::tempdir().map_err(|error| error.to_string())?;
    let launcher = fake_bin.path().join("bwrap");
    std::fs::write(&launcher, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n")
        .map_err(|error| error.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| error.to_string())?;
    }
    let old_path = std::env::var_os("PATH");
    let path = match &old_path {
        Some(path) => format!("{}:{}", fake_bin.path().display(), path.to_string_lossy()),
        None => fake_bin.path().display().to_string(),
    };
    std::env::set_var("PATH", path);
    let output = tree.run_command_at_with_writable_paths(
        Backend::Bubblewrap,
        &tree.root,
        &["/bin/true".into()],
        b"",
        &[external.path().to_path_buf()],
    );
    if let Some(path) = old_path {
        std::env::set_var("PATH", path);
    } else {
        std::env::remove_var("PATH");
    }
    let output = output?;
    ensure!(output.status.success(), "fake Bubblewrap launcher failed");
    ensure!(
        String::from_utf8_lossy(&output.stdout).contains(&external.path().display().to_string()),
        "external writable directory was not bound into Bubblewrap"
    );
    ensure!(
        expected["all_path_kinds_checked"] == true,
        "invalid expectation"
    );
    Ok(())
}

fn check_empty_command(tree: &StagedTree, input: &Value, expected: &Value) -> Result<(), String> {
    let error = tree
        .run_command(Backend::None, &tree.root, &[], b"")
        .err()
        .ok_or_else(|| "empty command was unexpectedly accepted".to_string())?;
    ensure!(
        error.contains("cannot be empty"),
        "unexpected empty-command error: {error}"
    );
    let working_directory = input["working_directory"]
        .as_str()
        .ok_or_else(|| "input.working_directory must be a string".to_string())?;
    let package_command_error = tree
        .run_command_at(Backend::None, &tree.root.join(working_directory), &[], b"")
        .err()
        .ok_or_else(|| "empty package command was unexpectedly accepted".to_string())?;
    ensure!(
        package_command_error.contains("cannot be empty"),
        "unexpected package-command error: {package_command_error}"
    );
    ensure!(expected["rejected"] == true, "expected.rejected is false");
    ensure!(
        expected["package_command_rejected"] == true,
        "expected.package_command_rejected is false"
    );
    Ok(())
}

fn write(path: impl AsRef<Path>, content: &str) -> Result<(), String> {
    std::fs::write(path.as_ref(), content)
        .map_err(|error| format!("cannot write {}: {error}", path.as_ref().display()))
}
