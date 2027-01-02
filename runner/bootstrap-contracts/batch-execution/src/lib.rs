use runner_isolation::{Backend, StagedTree};
use runner_manifest::{
    is_allowed, resolve_filesystem_path, validate_package_path, Manifest, ManifestPlan,
};
use runner_verification::{match_output, MatchKind};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

#[jsonschema::validator(path = "../../../schemas/dataset.v1.schema.json")] // dataset-coverage-exclude: generated schema reference error collectors have no dataset-reachable executable body
struct DatasetSchema;

#[jsonschema::validator(path = "../../../schemas/adapter-coverage.v1.schema.json")]
struct AdapterCoverageSchema;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Dataset {
    pub version: u32,
    pub cases: Vec<CaseSpec>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum CaseSpec {
    Call(CallSpec),
    Sequence(SequenceSpec),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CallSpec {
    pub id: String,
    #[serde(default)]
    pub interface_id: String,
    pub input: Value,
    pub expected: Option<Value>,
    pub predicate: Option<String>,
    pub coverage_fingerprint: Option<String>,
    #[serde(skip, default = "empty_coverage_profiles")]
    pub coverage_profiles: Value,
    pub fixture: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SequenceSpec {
    pub id: String,
    pub fixture: Option<String>,
    pub steps: Vec<StepSpec>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StepSpec {
    pub id: String,
    #[serde(default)]
    pub interface_id: String,
    pub input: Value,
    pub expected: Option<Value>,
    pub predicate: Option<String>,
    pub coverage_fingerprint: Option<String>,
    #[serde(skip, default = "empty_coverage_profiles")]
    pub coverage_profiles: Value,
    pub fixture: Option<String>,
    #[serde(default)]
    pub parallel: bool,
}

fn empty_coverage_profiles() -> Value {
    Value::Object(serde_json::Map::new())
}

pub const COVERAGE_PROFILE_STORE_FORMAT: &str = "open-contract.coverage-profiles.v1";

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CoverageProfileStore {
    pub format: String,
    pub profile: String,
    #[serde(default)]
    pub contracts: BTreeMap<String, CoverageContractBaseline>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CoverageContractBaseline {
    #[serde(default)]
    pub datasets: BTreeMap<String, CoverageDatasetBaseline>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CoverageDatasetBaseline {
    #[serde(default)]
    pub cases: Vec<CoverageCaseBaseline>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CoverageCaseBaseline {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub files: Option<Vec<CoverageFile>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<CoverageStepBaseline>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CoverageStepBaseline {
    pub id: String,
    pub files: Vec<CoverageFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq, Hash)]
pub struct ExecutionKey {
    pub case_id: String,
    pub step_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExecutionRequest {
    pub key: ExecutionKey,
    pub interface_id: String,
    pub input: Value,
    pub fixture: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub case_fixture: Option<String>,
    pub parallel: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdapterResult {
    pub key: ExecutionKey,
    #[serde(default)]
    pub output: Option<Value>,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct AdapterBatch {
    pub results: Vec<AdapterResult>,
    #[serde(default)]
    pub coverage: Option<Value>,
    #[serde(default)]
    pub coverage_profile: Option<String>,
    #[serde(default)]
    pub coverage_scopes: Vec<CoverageScope>,
    /// Language-neutral line accounting for the declared contract sources.
    /// Native reports remain adapter-owned; this normalized form is for the
    /// Rust runner's uncovered-line report.
    #[serde(default)]
    pub coverage_lines: Vec<CoverageLineFile>,
    /// Per-metric counts and file totals reported by the language coverage tool.
    #[serde(default)]
    pub coverage_metrics: std::collections::BTreeMap<String, CoverageMetricCounts>,
    /// Per-entity coverage locations supplied by the language adapter.
    #[serde(default)]
    pub coverage_entities: Vec<Value>,
    /// Adapter-owned summary for explicitly declared supplemental tests.
    #[serde(default)]
    pub additional_test_coverage: Option<Value>,
    /// Normalized source-line data from supplemental tests only.
    #[serde(default)]
    pub additional_coverage_lines: Vec<CoverageLineFile>,
    /// Adapter-reported wall time spent rendering native HTML, excluding tests
    /// and normalized coverage collection.
    #[serde(default)]
    pub coverage_html_seconds: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CoverageLineFile {
    pub path: String,
    pub executable_lines: Vec<u32>,
    pub covered_lines: Vec<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct CoverageMetricCounts {
    pub covered: u64,
    pub total: u64,
    #[serde(default)]
    pub files: Vec<CoverageMetricFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoverageMetricFile {
    pub path: String,
    pub covered: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoverageMetricOutcome {
    pub status: String,
    pub covered: Option<u64>,
    pub total: Option<u64>,
    pub percent: Option<f64>,
    pub minimum_percent: Option<f64>,
    pub threshold_met: Option<bool>,
    #[serde(default)]
    pub files: Vec<CoverageMetricFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Eq, PartialEq)]
pub struct CoverageFile {
    pub path: String,
    pub lines: Vec<u32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CoverageScope {
    pub key: ExecutionKey,
    pub files: Vec<CoverageFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CoverageFingerprint {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage_profile: Option<String>,
    pub files: Vec<CoverageFile>,
    pub fingerprint: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_matches: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_files: Option<Vec<CoverageFile>>,
}

#[derive(Clone, Debug)]
pub struct ContractBatch {
    pub manifest: ManifestPlan,
    pub package_prefix: PathBuf,
    pub dataset_path: PathBuf,
    pub requests: Vec<ExecutionRequest>,
    pub coverage_fingerprints: bool,
    pub coverage_html_directory: Option<PathBuf>,
}

/// Whether a manifest filename contains the marker required for runner
/// execution. The marker must be a complete dot-delimited stem segment.
pub fn has_open_contract_filename(path: &Path) -> bool {
    let Some(filename) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let Some(stem) = filename
        .strip_suffix(".yaml")
        .or_else(|| filename.strip_suffix(".yml"))
    else {
        return false;
    };
    stem.split('.').any(|segment| segment == "open-contract")
}

/// Resolve the filesystem and command plan for a contract tree without
/// executing its declared commands.
pub fn show_isolation_plan(
    manifest_path: impl AsRef<Path>,
    backend: Backend,
    isolation_runtime: Option<PathBuf>,
) -> Result<String, String> {
    show_isolation_plan_with_path_options(
        manifest_path,
        backend,
        isolation_runtime,
        IsolationPathOptions::default(),
    )
}

pub fn show_isolation_plan_with_path_options(
    manifest_path: impl AsRef<Path>,
    backend: Backend,
    isolation_runtime: Option<PathBuf>,
    path_options: IsolationPathOptions,
) -> Result<String, String> {
    let mut root = load_contract_manifest_plan(
        manifest_path.as_ref(),
        backend,
        isolation_runtime.as_deref(),
    )?;
    let additional_paths = apply_isolation_path_options(&mut root, &path_options)?;
    let mut output = String::new();
    let tree_result = StagedTree::create_for_backend_with_additional_paths(
        &root,
        backend,
        isolation_runtime,
        true,
        &additional_paths,
    );

    let backend_name = match backend {
        Backend::TempDir => "tempdir",
        Backend::None => "none",
        Backend::Bubblewrap => "bubblewrap",
        Backend::Landlock => "landlock",
    };
    output.push_str(&format!("Isolation: {backend_name}\n"));
    if backend == Backend::None {
        output.push_str("Filesystem enforcement: none (host access is unrestricted)\n");
    } else if backend == Backend::TempDir {
        output.push_str(
            "Filesystem enforcement: none (contract files are copied to a temporary tree)\n",
        );
    }
    write_backend_mounts(&mut output, backend);
    let (plans, traversal_diagnostics) = preview_contract_plans(&root);
    let mut diagnostics = traversal_diagnostics;
    let (read_paths, write_paths, display_root) = match &tree_result {
        Ok(tree) => (
            tree.read.clone(),
            tree.write.clone(),
            Some(tree.root.as_path()),
        ),
        Err(error) => {
            diagnostics.push(format!("filesystem staging is incomplete: {error}"));
            let (read, write) = declared_plan_paths(&plans);
            (read, write, None)
        }
    };
    output.push_str("Contract read-only paths:\n");
    write_plan_paths(&mut output, &read_paths, display_root);
    output.push_str("Contract writable paths:\n");
    write_plan_paths(&mut output, &write_paths, display_root);

    for (manifest, prefix) in &plans {
        output.push_str(&format!("Contract {}:\n", manifest.manifest.name));
        let execution = manifest.manifest.execution.as_ref();
        match (&tree_result, execution) {
            (Ok(tree), Some(execution)) => {
                let working_directory = tree.root.join(prefix);
                match tree.plan_command_at(backend, &working_directory, &execution.command) {
                    Ok(command) => {
                        write_command_plan(&mut output, &command);
                    }
                    Err(error) => {
                        output.push_str(&format!(
                            "  Working directory: {}\n",
                            working_directory.display()
                        ));
                        output.push_str(&format!("  Command argv: {:?}\n", execution.command));
                        output.push_str("  Runtime plan: unavailable\n");
                        diagnostics.push(format!(
                            "contract {} runtime plan is incomplete: {error}",
                            manifest.manifest.name
                        ));
                    }
                }
            }
            (Err(_), Some(execution)) => {
                output.push_str(&format!(
                    "  Working directory: {}\n",
                    manifest.package_root.join(prefix).display()
                ));
                output.push_str(&format!("  Command argv: {:?}\n", execution.command));
                output.push_str("  Runtime plan: unavailable (filesystem staging failed)\n");
            }
            (_, None) => {
                output.push_str(&format!(
                    "  Working directory: {}\n",
                    manifest.package_root.join(prefix).display()
                ));
                output.push_str("  Command: unavailable (execution.command is missing)\n");
                diagnostics.push(format!(
                    "contract {} is missing execution.command",
                    manifest.manifest.name
                ));
            }
        }
    }
    if !diagnostics.is_empty() {
        output.push_str("Plan diagnostics (some details may be unavailable):\n");
        for diagnostic in diagnostics {
            output.push_str(&format!("  Warning: {diagnostic}\n"));
        }
    }
    Ok(output)
}

fn write_command_plan(output: &mut String, command: &runner_isolation::StagedCommandPlan) {
    output.push_str(&format!(
        "  Working directory: {}\n",
        command.working_directory.display()
    ));
    output.push_str(&format!("  Command argv: {:?}\n", command.command));
    if let Some(executable) = &command.resolved_executable {
        output.push_str(&format!(
            "  Resolved executable: {}\n",
            executable.display()
        ));
    }
    output.push_str("  Runtime read-only paths:\n");
    for path in &command.runtime_roots {
        let kind = if path.is_dir() { "recursive" } else { "file" };
        output.push_str(&format!("    {} ({kind})\n", path.display()));
    }
}

fn write_backend_mounts(output: &mut String, backend: Backend) {
    if backend == Backend::Bubblewrap {
        output.push_str("Bubblewrap fixed mounts: /proc, /dev, /tmp, /contract\n");
        output.push_str("Bubblewrap contract root: /contract/<randomized-root>\n");
    }
}

fn preview_contract_plans(root: &ManifestPlan) -> (Vec<(ManifestPlan, PathBuf)>, Vec<String>) {
    let mut plans = vec![(root.clone(), PathBuf::new())];
    let mut diagnostics = Vec::new();
    let mut index = 0;
    while index < plans.len() {
        let (parent, _) = plans[index].clone();
        for nested in &parent.manifest.nested_contracts {
            match runner_manifest::resolve_nested_manifest_path(&parent.package_root, nested)
                .and_then(|path| ManifestPlan::load(&path))
            {
                Ok(child) => {
                    let child_prefix = child
                        .package_root
                        .strip_prefix(&root.package_root)
                        .unwrap_or(child.package_root.as_path())
                        .to_path_buf();
                    if !plans
                        .iter()
                        .any(|(existing, _)| existing.manifest_path == child.manifest_path)
                    {
                        plans.push((child, child_prefix));
                    }
                }
                Err(error) => diagnostics.push(format!(
                    "nested contract {nested:?} declared by {} could not be loaded: {error}",
                    parent.manifest.name
                )),
            }
        }
        index += 1;
    }
    (plans, diagnostics)
}

fn declared_plan_paths(plans: &[(ManifestPlan, PathBuf)]) -> (Vec<String>, Vec<String>) {
    let mut read = Vec::new();
    let mut write = Vec::new();
    for (manifest, prefix) in plans {
        for (entries, destination) in [
            (&manifest.manifest.filesystem.read, &mut read),
            (&manifest.manifest.filesystem.write, &mut write),
        ] {
            for raw in entries {
                let path = Path::new(raw);
                let display = if path.is_absolute() {
                    path.display().to_string()
                } else {
                    prefix.join(path).display().to_string()
                };
                if !destination.contains(&display) {
                    destination.push(display);
                }
            }
        }
    }
    (read, write)
}

fn write_plan_paths(output: &mut String, paths: &[String], display_root: Option<&Path>) {
    for path in paths {
        let candidate = display_root.map_or_else(|| PathBuf::from(path), |root| root.join(path));
        let kind = if candidate.is_dir() {
            "recursive"
        } else if candidate.is_file() {
            "file"
        } else if candidate.extension().is_some() {
            "file"
        } else {
            "recursive"
        };
        output.push_str(&format!("  {path} ({kind})\n"));
    }
}

/// Contract command contract: each command receives one complete flattened
/// request batch for all datasets declared by one contract and returns raw
/// outputs/errors and their union coverage. Dataset identity stays on each key
/// so Rust can verify each dataset's cases and fingerprints independently.
pub trait BatchAdapter {
    /// Called synchronously before setup or isolation staging for one contract.
    /// Adapters may use this hook to report progress to their caller.
    fn contract_started(&self, _contract: &str) {}

    fn execute_tree(
        &self,
        tree: &StagedTree,
        backend: Backend,
        batches: &[ContractBatch],
    ) -> Result<Vec<AdapterBatch>, String>;
}

/// Executes each contract's declared command once inside that contract's
/// isolation boundary. Nested contracts receive independent staged trees.
pub struct ManifestBatchAdapter;

impl BatchAdapter for ManifestBatchAdapter {
    fn execute_tree(
        &self,
        tree: &StagedTree,
        backend: Backend,
        batches: &[ContractBatch],
    ) -> Result<Vec<AdapterBatch>, String> {
        batches
            .iter()
            .map(|batch| {
                let manifest = &batch.manifest.manifest;
                let execution = manifest.execution.as_ref().ok_or_else(|| {
                    format!("contract {} is missing execution.command", manifest.name)
                })?;
                let package_prefix = tree
                    .manifests
                    .iter()
                    .find(|(plan, _)| plan.manifest_path == batch.manifest.manifest_path)
                    .map(|(_, prefix)| prefix)
                    .ok_or_else(|| { // dataset-coverage-exclude-line: execution batches are built from the same parsed manifest plans staged into invocation_tree; missing association is an internal invariant failure
                        format!( // dataset-coverage-exclude-line
                            "contract {} is missing from its staged tree", // dataset-coverage-exclude-line
                            manifest.name // dataset-coverage-exclude-line
                        ) // dataset-coverage-exclude-line
                    })?; // dataset-coverage-exclude-line
                let package_root = tree.root.join(package_prefix);
                let mut request = if batch.coverage_fingerprints {
                    batch_input(&batch.manifest, &batch.requests)
                } else {
                    batch_input_with_fingerprints(&batch.manifest, &batch.requests, false)
                };
                let mut writable_paths = Vec::new();
                if let Some(directory) = &batch.coverage_html_directory {
                    request["coverage_html_directory"] = json!(directory);
                    writable_paths.push(directory.clone());
                }
                let input = request.to_string()
                .into_bytes();
                let output = tree.run_command_at_with_writable_paths(
                    backend,
                    &package_root,
                    &execution.command,
                    &input,
                    &writable_paths,
                )?;
                if !output.status.success() {
                    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
                    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
                    let diagnostic = if stderr.is_empty() {
                        if stdout.is_empty() {
                            "command produced no stdout or stderr"
                        } else {
                            &stdout
                        }
                    } else {
                        &stderr
                    };
                    return Err(format!(
                        "contract {} execution.command failed ({}): {diagnostic}",
                        manifest.name, output.status
                    ));
                }
                let response = decode_batch_output(&output.stdout, &manifest.name)?;
                if let Some(directory) = &batch.coverage_html_directory {
                    let index = directory.join("index.html");
                    if !index.is_file() {
                        return Err(format!(
                            "contract {} adapter did not create its requested HTML coverage index: {}",
                            manifest.name,
                            index.display()
                        ));
                    }
                }
                Ok(response)
            })
            .collect()
    }
}

/// A parent may import a nested contract's public implementation, but it does
/// not inherit the child's manifest, dataset, tests, or setup inputs.
pub fn apply_isolation_path_options(
    root: &mut ManifestPlan,
    options: &IsolationPathOptions,
) -> Result<Vec<PathBuf>, String> {
    let mut additional_paths = Vec::new();
    for (permission, requested) in [("read", &options.read), ("write", &options.write)] {
        for raw in requested {
            let path = resolve_filesystem_path(&root.package_root, raw, false)?;
            match fs::metadata(&path) {
                Ok(_) => {}
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound && options.ignore_missing =>
                {
                    continue;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    return Err(format!(
                        "--isolation-{permission}-path does not exist: {raw}"
                    ));
                }
                Err(error) => return Err(format!("cannot inspect {raw:?}: {error}")), // dataset-coverage-exclude-line
            }
            let dataset_paths = root
                .manifest
                .datasets
                .iter()
                .flat_map(|dataset| {
                    [Some(dataset.path()), dataset.schema()]
                        .into_iter()
                        .flatten()
                })
                .map(|dataset| resolve_filesystem_path(&root.package_root, dataset, true))
                .collect::<Result<Vec<_>, _>>()?; // dataset-coverage-exclude-line: ManifestPlan validation guarantees declared dataset paths resolve before CLI grants are applied
            if dataset_paths
                .iter()
                .any(|dataset| path.starts_with(dataset) || dataset.starts_with(&path))
            {
                return Err(format!(
                    "--isolation-{permission}-path exposes a declared dataset: {raw}"
                ));
            }
            let target = if permission == "read" {
                &mut root.manifest.filesystem.read
            } else {
                &mut root.manifest.filesystem.write
            };
            let absolute = path.to_string_lossy().into_owned();
            if !target.contains(&absolute) {
                target.push(absolute);
            } // dataset-coverage-exclude-line: target insertion has no independent executable closing region
            additional_paths.push(path);
        }
    }
    additional_paths.sort();
    additional_paths.dedup();
    Ok(additional_paths)
}

fn run_contract_setup(
    manifest: &ManifestPlan,
    backend: Backend,
    isolation_runtime: Option<&Path>,
) -> Result<(), String> {
    // dataset-coverage-exclude: setup command launch/failure diagnostics are defensive execution errors exercised by ordinary unit tests
    let Some(execution) = manifest.manifest.execution.as_ref() else {
        return Ok(());
    };
    let Some(setup) = &execution.setup else {
        return Ok(());
    };
    if setup.first().is_none() {
        return Err("empty execution.setup command".into()); // dataset-coverage-exclude-line
    }
    let (setup_command, environment) = runner_isolation::resolve_setup_command(
        backend,
        setup,
        isolation_runtime,
        manifest.language_adapter.as_deref(),
        &manifest.manifest.environment,
    )?;
    let Some(program) = setup_command.first() else {
        return Err("resolved setup command is empty".into()); // dataset-coverage-exclude-line
    };
    let output = Command::new(program)
        .args(setup_command.iter().skip(1))
        .current_dir(&manifest.package_root)
        .envs(environment)
        .output()
        .map_err(|error| {
            format!(
                "contract {} execution.setup could not start: {error}",
                manifest.manifest.name
            )
        })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let diagnostic = if stderr.is_empty() {
        if stdout.is_empty() {
            "command produced no stdout or stderr"
        } else {
            &stdout
        }
    } else {
        &stderr
    };
    Err(format!(
        "contract {} execution.setup failed ({}): {diagnostic}",
        manifest.manifest.name, output.status
    ))
}

fn manifest_with_child_implementation_only(
    // dataset-coverage-exclude: nested manifest filesystem policy rejection/optional interface branches are private boundary checks exercised by ordinary unit tests
    parent: &ManifestPlan,
    parsed_manifests: &[ManifestPlan],
) -> Result<(ManifestPlan, Vec<PathBuf>), String> {
    let mut isolated = parent.clone();
    let mut additional_paths = Vec::new();
    let children = parent
        .manifest
        .nested_contracts
        .iter()
        .map(|nested| {
            let path = runner_manifest::resolve_nested_manifest_path(&parent.package_root, nested)?;
            parsed_manifests
                .iter()
                .find(|candidate| candidate.manifest_path == path)
                .cloned()
                .ok_or_else(|| {
                    format!(
                        "nested contract manifest was not part of the parsed plan: {}",
                        path.display()
                    )
                })
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut retained = Vec::new();
    for entry in &isolated.manifest.filesystem.read {
        let resolved = resolve_filesystem_path(&parent.package_root, entry, true)?;
        if children.iter().any(|child| {
            resolved.starts_with(&child.package_root) || resolved == child.manifest_path
        }) {
            continue;
        }
        if let Some(child) = children
            .iter()
            .find(|child| resolved.is_dir() && child.package_root.starts_with(&resolved))
        {
            return Err(format!(
                "parent contract {} grants broad read access through {entry:?}, which includes nested contract {}; declare only parent resources and each child's implementation sources/interface",
                parent.manifest.name, child.manifest.name
            ));
        }
        retained.push(entry.clone());
    }
    isolated.manifest.filesystem.read = retained;
    for child in &children {
        for source in &child.manifest.implementation.sources {
            let path = resolve_filesystem_path(&child.package_root, source, true)?;
            isolated
                .manifest
                .filesystem
                .read
                .push(path.to_string_lossy().into_owned());
            additional_paths.push(path);
        }
        if let Some(interfaces) = &child.manifest.implementation.interface {
            for interface in interfaces {
                let path = resolve_filesystem_path(&child.package_root, interface, true)?;
                isolated
                    .manifest
                    .filesystem
                    .read
                    .push(path.to_string_lossy().into_owned());
                additional_paths.push(path);
            }
        }
    }
    isolated.manifest.filesystem.read.sort();
    isolated.manifest.filesystem.read.dedup();
    additional_paths.sort();
    additional_paths.dedup();
    Ok((isolated, additional_paths))
}

fn decode_batch_output(bytes: &[u8], contract: &str) -> Result<AdapterBatch, String> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|e| format!("language adapter returned invalid batch JSON: {e}"))?;
    let response: AdapterBatch = serde_json::from_value(value.clone())
        .map_err(|e| format!("language adapter returned invalid batch data: {e}"))?;
    if response.results.is_empty() {
        return Err(format!("contract {contract} returned no batch results"));
    }
    validate_adapter_coverage_payload(&value, contract)?;
    Ok(response)
}

/// Validate normalized coverage before it reaches threshold calculations.
pub fn validate_adapter_coverage_payload(value: &Value, contract: &str) -> Result<(), String> {
    let coverage = json!({
        "coverage_profile": value.get("coverage_profile").cloned().unwrap_or(Value::Null),
        "coverage": value.get("coverage").cloned().unwrap_or(Value::Null),
        "coverage_lines": value.get("coverage_lines").cloned().unwrap_or_else(|| json!([])),
        "coverage_metrics": value.get("coverage_metrics").cloned().unwrap_or_else(|| json!({})),
        "coverage_entities": value.get("coverage_entities").cloned().unwrap_or_else(|| json!([])),
        "additional_test_coverage": value.get("additional_test_coverage").cloned().unwrap_or(Value::Null),
        "additional_coverage_lines": value.get("additional_coverage_lines").cloned().unwrap_or_else(|| json!([])),
    });
    if let Err(error) = AdapterCoverageSchema::validate(&coverage) {
        return Err(format!(
            "contract {contract} returned invalid adapter coverage at {}: {}",
            error.instance_path(),
            error
        ));
    }
    for field in ["coverage_lines", "additional_coverage_lines"] {
        let files = coverage[field].as_array().map(Vec::as_slice).unwrap_or(&[]);
        let mut paths = std::collections::HashSet::new();
        for (index, file) in files.iter().enumerate() {
            let path = file["path"].as_str().unwrap_or_default();
            if !paths.insert(path) {
                return Err(format!("contract {contract} returned invalid adapter coverage at /{field}/{index}/path: duplicate file path {path:?}"));
            }
            let executable = file["executable_lines"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let covered = file["covered_lines"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if !strictly_increasing(executable) {
                return Err(format!("contract {contract} returned invalid adapter coverage at /{field}/{index}/executable_lines: line numbers must be sorted and unique"));
            }
            if !strictly_increasing(covered) {
                return Err(format!("contract {contract} returned invalid adapter coverage at /{field}/{index}/covered_lines: line numbers must be sorted and unique"));
            }
            if covered.iter().any(|line| !executable.contains(line)) {
                return Err(format!("contract {contract} returned invalid adapter coverage at /{field}/{index}/covered_lines: every covered line must be executable"));
            }
            let source_path = Path::new(path);
            if source_path.is_absolute()
                || source_path
                    .components()
                    .any(|part| !matches!(part, std::path::Component::Normal(_)))
            {
                return Err(format!("contract {contract} returned invalid adapter coverage at /{field}/{index}/path: path must be package-relative"));
            }
        }
    }
    // The JSON Schema validation above guarantees object shape, known metric
    // names, and the required metric and file fields. Keep the checks below
    // for cross-field invariants that JSON Schema cannot express.
    let metrics: std::collections::BTreeMap<String, CoverageMetricCounts> =
        serde_json::from_value(coverage["coverage_metrics"].clone()).map_err(|error| {
            format!("contract {contract} returned invalid adapter coverage metrics: {error}")
        })?;
    for (name, metric) in metrics {
        let covered = metric.covered;
        let total = metric.total;
        if covered > total {
            return Err(format!("contract {contract} returned invalid adapter coverage at /coverage_metrics/{name}: covered count exceeds total"));
        }
        let mut file_paths = std::collections::HashSet::new();
        let mut file_covered = 0_u64;
        let mut file_total = 0_u64;
        for (index, file) in metric.files.into_iter().enumerate() {
            let path = file.path;
            if !file_paths.insert(path.clone()) {
                return Err(format!("contract {contract} returned invalid adapter coverage at /coverage_metrics/{name}/files/{index}/path: duplicate file path {path:?}"));
            }
            let source_path = Path::new(&path);
            if path.is_empty()
                || source_path.is_absolute()
                || source_path
                    .components()
                    .any(|part| !matches!(part, Component::Normal(_)))
            {
                return Err(format!("contract {contract} returned invalid adapter coverage at /coverage_metrics/{name}/files/{index}/path: path must be package-relative"));
            }
            let covered_count = file.covered;
            let total_count = file.total;
            if covered_count > total_count {
                return Err(format!("contract {contract} returned invalid adapter coverage at /coverage_metrics/{name}/files/{index}: covered count exceeds total"));
            }
            file_covered = file_covered.checked_add(covered_count).ok_or_else(|| {
                format!("contract {contract} returned invalid adapter coverage at /coverage_metrics/{name}/files: covered count overflow")
            })?;
            file_total = file_total.checked_add(total_count).ok_or_else(|| {
                format!("contract {contract} returned invalid adapter coverage at /coverage_metrics/{name}/files: total count overflow")
            })?;
        }
        if (file_covered, file_total) != (covered, total) {
            return Err(format!("contract {contract} returned invalid adapter coverage at /coverage_metrics/{name}: file counts do not add up to the metric totals"));
        }
    }
    Ok(())
}

fn adapter_coverage_value(batch: &AdapterBatch) -> Value {
    json!({
        "coverage_profile": batch.coverage_profile,
        "coverage": batch.coverage,
        "coverage_lines": batch.coverage_lines,
        "coverage_metrics": batch.coverage_metrics,
        "coverage_entities": batch.coverage_entities,
        "additional_test_coverage": batch.additional_test_coverage,
        "additional_coverage_lines": batch.additional_coverage_lines,
    })
}

fn coverage_metric_names() -> &'static [&'static str] {
    &[
        "line",
        "statement",
        "function",
        "branch",
        "region",
        "instantiation",
    ]
}

fn strictly_increasing(lines: &[Value]) -> bool {
    lines
        .windows(2)
        .all(|pair| pair[0].as_u64() < pair[1].as_u64())
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StepResult {
    pub id: String,
    pub output: Option<Value>,
    pub passed: bool,
    pub matched_by: Option<String>,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<CoverageFingerprint>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContractResult {
    pub contract: String,
    pub case_id: String,
    pub output: Option<Value>,
    pub passed: bool,
    pub matched_by: Option<String>,
    pub error: Option<String>,
    #[serde(default)]
    pub steps: Vec<StepResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coverage: Option<CoverageFingerprint>,
    #[serde(skip)]
    pub dataset_path: PathBuf,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CoverageRecord {
    pub contract: String,
    #[serde(skip)]
    pub dataset_paths: Vec<PathBuf>,
    pub datasets: Vec<String>,
    pub minimum_coverage_percent: f64,
    pub dataset_covered_lines: usize,
    pub dataset_executable_lines: usize,
    pub combined_covered_lines: usize,
    pub combined_executable_lines: usize,
    pub line_threshold_met: bool,
    pub coverage_threshold_met: bool,
    pub dataset_metrics: std::collections::BTreeMap<String, CoverageMetricOutcome>,
    pub aggregate_metrics: std::collections::BTreeMap<String, CoverageMetricOutcome>,
    #[serde(default)]
    pub coverage_entities: Vec<Value>,
    pub native_report: Value,
    pub declared_sources: Vec<String>,
    pub covered_sources: Vec<String>,
    pub missing_sources: Vec<String>,
    #[serde(default)]
    pub line_coverage: Vec<CoverageLineFile>,
    #[serde(default)]
    pub additional_test_coverage: Value,
    #[serde(default)]
    pub additional_line_coverage: Vec<CoverageLineFile>,
    #[serde(skip)]
    pub coverage_html_seconds: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct BatchReport {
    pub results: Vec<ContractResult>,
    /// Raw native reports from the root and every child run in this shared
    /// isolation. Adapters own merging reports whose formats are language-specific.
    pub coverage: Vec<CoverageRecord>,
}

/// Additional host paths granted to the root contract invocation by CLI
/// options. Paths are resolved relative to the root package before execution.
#[derive(Clone, Debug, Default)]
pub struct IsolationPathOptions {
    pub read: Vec<String>,
    pub write: Vec<String>,
    pub ignore_missing: bool,
}

pub fn run_contract_tree(
    manifest_path: impl AsRef<Path>,
    backend: Backend,
    adapter: &dyn BatchAdapter,
) -> Result<BatchReport, String> {
    run_contract_tree_with_runtime(manifest_path, backend, None, adapter)
}

/// Run a contract tree with an optional override for the selected isolation
/// backend's system runtime manifest.
pub fn run_contract_tree_with_runtime(
    manifest_path: impl AsRef<Path>,
    backend: Backend,
    isolation_runtime: Option<PathBuf>,
    adapter: &dyn BatchAdapter,
) -> Result<BatchReport, String> {
    run_contract_tree_with_options(manifest_path, backend, isolation_runtime, true, adapter)
}

/// Run a contract tree with optional per-entry coverage fingerprint checks.
/// Aggregate dataset line coverage is always collected.
pub fn run_contract_tree_with_options(
    manifest_path: impl AsRef<Path>,
    backend: Backend,
    isolation_runtime: Option<PathBuf>,
    coverage_fingerprints: bool,
    adapter: &dyn BatchAdapter,
) -> Result<BatchReport, String> {
    run_contract_tree_with_fingerprint_mode(
        manifest_path,
        backend,
        isolation_runtime,
        if coverage_fingerprints {
            FingerprintMode::Check
        } else {
            FingerprintMode::Disabled
        },
        adapter,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FingerprintMode {
    Disabled,
    Check,
    Update,
}

/// Run a contract tree while checking fingerprints, updating them, or
/// disabling per-entry collection. Aggregate dataset line coverage is always
/// collected.
pub fn run_contract_tree_with_fingerprint_mode(
    manifest_path: impl AsRef<Path>,
    backend: Backend,
    isolation_runtime: Option<PathBuf>,
    fingerprint_mode: FingerprintMode,
    adapter: &dyn BatchAdapter,
) -> Result<BatchReport, String> {
    run_contract_tree_with_fingerprint_mode_and_nested_contracts(
        manifest_path,
        backend,
        isolation_runtime,
        fingerprint_mode,
        true,
        adapter,
    )
}

/// Run a contract tree with explicit control over nested contract traversal.
/// When `include_nested_contracts` is false, only the root manifest is staged
/// and included in execution and coverage reports.
pub fn run_contract_tree_with_fingerprint_mode_and_nested_contracts(
    manifest_path: impl AsRef<Path>,
    backend: Backend,
    isolation_runtime: Option<PathBuf>,
    fingerprint_mode: FingerprintMode,
    include_nested_contracts: bool,
    adapter: &dyn BatchAdapter,
) -> Result<BatchReport, String> {
    run_contract_tree_with_fingerprint_mode_and_nested_contracts_and_coverage_html(
        manifest_path,
        backend,
        isolation_runtime,
        fingerprint_mode,
        include_nested_contracts,
        None,
        adapter,
    )
}

/// Run a contract tree while optionally granting adapters a per-contract HTML
/// output directory in the same invocation that collects coverage.
pub fn run_contract_tree_with_fingerprint_mode_and_nested_contracts_and_coverage_html(
    manifest_path: impl AsRef<Path>,
    backend: Backend,
    isolation_runtime: Option<PathBuf>,
    fingerprint_mode: FingerprintMode,
    include_nested_contracts: bool,
    coverage_html_root: Option<&Path>,
    adapter: &dyn BatchAdapter,
) -> Result<BatchReport, String> {
    run_contract_tree_with_options_and_isolation_paths(
        manifest_path,
        backend,
        isolation_runtime,
        fingerprint_mode,
        include_nested_contracts,
        coverage_html_root,
        IsolationPathOptions::default(),
        adapter,
    )
}

/// Run a contract tree with extra root-contract path grants supplied by the
/// CLI. These grants are appended to (never substituted for) manifest policy.
pub fn run_contract_tree_with_options_and_isolation_paths(
    manifest_path: impl AsRef<Path>,
    backend: Backend,
    isolation_runtime: Option<PathBuf>,
    fingerprint_mode: FingerprintMode,
    include_nested_contracts: bool,
    coverage_html_root: Option<&Path>,
    path_options: IsolationPathOptions,
    adapter: &dyn BatchAdapter,
) -> Result<BatchReport, String> {
    let coverage_fingerprints = fingerprint_mode != FingerprintMode::Disabled;
    let require_fingerprints = fingerprint_mode == FingerprintMode::Check;
    let compare_fingerprints = fingerprint_mode == FingerprintMode::Check;
    let mut root = load_contract_manifest_plan(
        manifest_path.as_ref(),
        backend,
        isolation_runtime.as_deref(),
    )?;
    let root_cli_paths = apply_isolation_path_options(&mut root, &path_options)?;
    if include_nested_contracts {
        validate_nested_manifest_filenames(&root)?;
    }
    let parsed_manifests =
        collect_contract_manifest_plans(&root, backend, isolation_runtime.as_deref())?; // dataset-coverage-exclude-line
    let manifests = if include_nested_contracts {
        parsed_manifests.clone()
    } else {
        vec![root.clone()]
    };
    let coverage_profile_stores = if coverage_fingerprints {
        let coverage_directory = coverage_profile_store_directory(&root.manifest_path)?; // dataset-coverage-exclude-line
        load_coverage_profile_stores(&coverage_directory)? // dataset-coverage-exclude-line
    } else {
        Vec::new()
    };

    let mut names = std::collections::HashSet::new();
    for manifest in &manifests {
        if !names.insert(manifest.manifest.name.clone()) {
            return Err(format!(
                "duplicate contract name in nested tree: {}",
                manifest.manifest.name
            ));
        }
    }

    // Complete setup for every collected contract before opening or validating
    // any declared dataset. A setup failure therefore stops dataset access.
    for manifest in &manifests {
        adapter.contract_started(&manifest.manifest.name);
        run_contract_setup(manifest, backend, isolation_runtime.as_deref())?; // dataset-coverage-exclude-line
        manifest.validate_setup_paths()?; // dataset-coverage-exclude-line
    }

    let mut batches = Vec::new();
    let mut checks_by_contract = Vec::new();
    for manifest in &manifests {
        let package_prefix = manifest
            .package_root
            .strip_prefix(&root.package_root)
            .unwrap_or(&manifest.package_root)
            .to_path_buf();
        for dataset_spec in &manifest.manifest.datasets {
            let dataset_name = dataset_spec.path();
            let data_path = manifest.package_root.join(dataset_name);
            let schema_path = dataset_spec
                .schema()
                .map(|path| manifest.package_root.join(path));
            let mut dataset = load_dataset_with_schema(&data_path, schema_path.as_deref())?;
            if coverage_fingerprints {
                let dataset_name = data_path
                    .strip_prefix(&manifest.package_root)
                    .unwrap_or(&data_path)
                    .to_string_lossy()
                    .replace('\\', "/");
                apply_coverage_profile_stores(
                    &mut dataset,
                    &manifest.manifest.name,
                    &dataset_name,
                    &coverage_profile_stores,
                );
            }
            validate_interface_calls(&dataset, &manifest.interfaces)?;
            let (requests, checks) =
                flatten_dataset_with_fingerprints(&dataset, require_fingerprints)?;
            let coverage_html_directory = coverage_html_root
                .map(|root| root.join(safe_report_directory_name(&manifest.manifest.name)));
            if let Some(directory) = &coverage_html_directory {
                fs::create_dir_all(directory).map_err(|error| {
                    format!(
                        "cannot create adapter coverage HTML directory {}: {error}",
                        directory.display()
                    )
                })?;
            }
            batches.push(ContractBatch {
                manifest: manifest.clone(),
                package_prefix: package_prefix.clone(),
                dataset_path: data_path,
                requests,
                coverage_fingerprints,
                coverage_html_directory,
            });
            checks_by_contract.push(checks);
        }
    }
    // Execute every dataset for a contract in one adapter batch. Native metric
    // totals then represent the true union of locations reached by all those
    // datasets. Dataset identity is carried separately from case_id so the
    // validator still receives the user's original case id and fingerprints
    // remain independently keyed per dataset.
    let mut contract_batches: Vec<ContractBatch> = Vec::new();
    let mut dataset_indexes_by_contract: Vec<Vec<usize>> = Vec::new();
    let mut contract_index_by_name = std::collections::HashMap::new();
    for (dataset_index, dataset_batch) in batches.iter().enumerate() {
        let name = &dataset_batch.manifest.manifest.name;
        let contract_index = if let Some(index) = contract_index_by_name.get(name) {
            *index
        } else {
            let index = contract_batches.len();
            contract_index_by_name.insert(name.clone(), index);
            let mut combined = dataset_batch.clone();
            combined.requests.clear();
            contract_batches.push(combined);
            dataset_indexes_by_contract.push(Vec::new());
            index
        };
        let local_dataset_index = dataset_indexes_by_contract[contract_index].len();
        dataset_indexes_by_contract[contract_index].push(dataset_index);
        for request in &dataset_batch.requests {
            let mut request = request.clone();
            request.key.dataset_id = Some(local_dataset_index.to_string());
            contract_batches[contract_index].requests.push(request);
        }
    }
    let adapter_batches = contract_batches
        .iter()
        .map(|batch| {
            let (isolated_manifest, mut additional_paths) =
                manifest_with_child_implementation_only(&batch.manifest, &parsed_manifests)?; // dataset-coverage-exclude-line
            if batch.manifest.manifest_path == root.manifest_path {
                additional_paths.extend(root_cli_paths.iter().cloned());
                additional_paths.sort();
                additional_paths.dedup();
            }
            let invocation_tree = StagedTree::create_for_backend_with_additional_paths(
                &isolated_manifest,
                backend,
                isolation_runtime.clone(),
                false,
                &additional_paths,
            )?;
            let mut response = adapter.execute_tree(
                &invocation_tree,
                backend,
                std::slice::from_ref(batch),
            )?;
            if response.len() != 1 {
                return Err(format!(
                    "adapter returned {} contract batches for 1 requested packages while invoking {}",
                    response.len(), batch.manifest.manifest.name
                ));
            }
            Ok(response.remove(0))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let mut report = BatchReport::default();
    let mut checks_by_contract = checks_by_contract.into_iter().map(Some).collect::<Vec<_>>();
    for ((batch, dataset_indexes), mut adapter_batch) in contract_batches
        .iter()
        .zip(dataset_indexes_by_contract)
        .zip(adapter_batches)
    {
        let adapter_value = adapter_coverage_value(&adapter_batch);
        let coverage_profile = adapter_batch
            .coverage_profile
            .clone()
            .filter(|profile| !profile.trim().is_empty())
            .unwrap_or_else(|| "default".to_owned());
        let coverage_html_seconds = adapter_batch.coverage_html_seconds;
        validate_adapter_coverage_payload(&adapter_value, &batch.manifest.manifest.name)?;
        validate_declared_coverage_sources(
            &adapter_batch,
            &batch.manifest.manifest.coverage_sources,
            &batch.manifest.manifest.name,
        )?;
        if let Some(line_metric) = adapter_batch.coverage_metrics.get("line") {
            let (covered, total) = line_coverage_totals(&adapter_batch.coverage_lines);
            if (line_metric.covered, line_metric.total) != (covered as u64, total as u64) {
                return Err(format!(
                    "contract {} reported line metric totals that do not match coverage_lines",
                    batch.manifest.manifest.name
                ));
            }
        }
        let additional_test_coverage = validate_additional_test_coverage(batch, &adapter_batch)?;
        prefix_line_coverage_paths(&batch.package_prefix, &mut adapter_batch.coverage_lines);
        prefix_line_coverage_paths(
            &batch.package_prefix,
            &mut adapter_batch.additional_coverage_lines,
        );
        prefix_coverage_metric_paths(&batch.package_prefix, &mut adapter_batch.coverage_metrics);
        prefix_coverage_entity_paths(&batch.package_prefix, &mut adapter_batch.coverage_entities);
        prefix_native_coverage_sources(&batch.package_prefix, &mut adapter_batch.coverage);
        let (dataset_covered_lines, dataset_executable_lines) =
            line_coverage_totals(&adapter_batch.coverage_lines);
        let combined_lines = merge_line_coverage(
            &adapter_batch.coverage_lines,
            &adapter_batch.additional_coverage_lines,
        );
        let (combined_covered_lines, combined_executable_lines) =
            line_coverage_totals(&combined_lines);
        let minimum_coverage_percent = batch.manifest.manifest.minimum_coverage_percent;
        let dataset_metrics = coverage_metric_outcomes(
            &adapter_batch.coverage_metrics,
            &adapter_batch.coverage_lines,
            minimum_coverage_percent,
        );
        let aggregate_metrics = coverage_metric_outcomes(
            &adapter_batch.coverage_metrics,
            &combined_lines,
            minimum_coverage_percent,
        );
        let line_threshold_met = aggregate_metrics
            .get("line")
            .and_then(|metric| metric.threshold_met)
            .unwrap_or(false);
        let coverage_threshold_met = aggregate_metrics
            .values()
            .all(|metric| metric.threshold_met != Some(false));
        let mut results_by_dataset = vec![Vec::new(); dataset_indexes.len()];
        let mut scopes_by_dataset = vec![Vec::new(); dataset_indexes.len()];
        for mut result in adapter_batch.results.drain(..) {
            let dataset_index = result
                .key
                .dataset_id
                .as_deref()
                .and_then(|value| value.parse::<usize>().ok())
                .ok_or_else(|| {
                    format!(
                        "contract {} adapter result has no dataset identity",
                        batch.manifest.manifest.name
                    )
                })?;
            result.key.dataset_id = None;
            results_by_dataset
                .get_mut(dataset_index)
                .ok_or_else(|| {
                    format!(
                        "contract {} adapter result has invalid dataset identity",
                        batch.manifest.manifest.name
                    )
                })?
                .push(result);
        }
        for mut scope in adapter_batch.coverage_scopes.drain(..) {
            let dataset_index = scope
                .key
                .dataset_id
                .as_deref()
                .and_then(|value| value.parse::<usize>().ok())
                .ok_or_else(|| {
                    format!(
                        "contract {} coverage scope has no dataset identity",
                        batch.manifest.manifest.name
                    )
                })?;
            scope.key.dataset_id = None;
            scopes_by_dataset
                .get_mut(dataset_index)
                .ok_or_else(|| {
                    format!(
                        "contract {} coverage scope has invalid dataset identity",
                        batch.manifest.manifest.name
                    )
                })?
                .push(scope);
        }
        let declared_sources = declared_sources(batch);
        let covered_sources = adapter_batch
            .coverage
            .as_ref()
            .and_then(|coverage| coverage.get("sources"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<std::collections::HashSet<_>>();
        let missing_sources = declared_sources
            .iter()
            .filter(|source| !covered_sources.contains(*source))
            .cloned()
            .collect();
        report.coverage.push(CoverageRecord {
            contract: batch.manifest.manifest.name.clone(),
            dataset_paths: dataset_indexes
                .iter()
                .map(|index| batches[*index].dataset_path.clone())
                .collect(),
            datasets: dataset_indexes
                .iter()
                .map(|index| {
                    batches[*index]
                        .dataset_path
                        .strip_prefix(&batch.manifest.package_root)
                        .unwrap_or(&batches[*index].dataset_path)
                        .to_string_lossy()
                        .into_owned()
                })
                .collect(),
            minimum_coverage_percent,
            dataset_covered_lines,
            dataset_executable_lines,
            combined_covered_lines,
            combined_executable_lines,
            line_threshold_met,
            coverage_threshold_met,
            dataset_metrics,
            aggregate_metrics,
            coverage_entities: adapter_batch.coverage_entities,
            native_report: adapter_batch.coverage.unwrap_or(Value::Null),
            declared_sources,
            covered_sources: {
                let mut sources = covered_sources.into_iter().collect::<Vec<_>>();
                sources.sort();
                sources
            },
            missing_sources,
            line_coverage: adapter_batch.coverage_lines,
            additional_test_coverage,
            additional_line_coverage: adapter_batch.additional_coverage_lines,
            coverage_html_seconds,
        });
        for (local_dataset_index, dataset_index) in dataset_indexes.into_iter().enumerate() {
            let dataset_batch = &batches[dataset_index];
            let outputs =
                index_results(std::mem::take(&mut results_by_dataset[local_dataset_index]))?;
            let mut fingerprint_source_lines = std::collections::HashMap::new();
            let coverage_scopes = if coverage_fingerprints {
                index_coverage_scopes(
                    dataset_batch,
                    std::mem::take(&mut scopes_by_dataset[local_dataset_index]),
                    &coverage_profile,
                    &mut fingerprint_source_lines,
                )?
            } else {
                std::collections::HashMap::new()
            };
            let mut dataset_results = verify_dataset(
                &dataset_batch.manifest.manifest,
                checks_by_contract[dataset_index].take().unwrap_or_default(),
                outputs,
                &coverage_scopes,
                &fingerprint_source_lines,
                &coverage_profile,
                coverage_fingerprints,
                compare_fingerprints,
            )?;
            for result in &mut dataset_results {
                result.dataset_path = dataset_batch.dataset_path.clone();
            }
            report.results.extend(dataset_results);
        }
    }
    Ok(report)
}

/// Validate every nested manifest in a plan before the runner executes it.
pub fn validate_nested_manifest_filenames(root: &ManifestPlan) -> Result<(), String> {
    validate_nested_manifest_filenames_recursive(
        root,
        &mut Vec::new(),
        &mut std::collections::HashSet::new(),
    )
}

pub fn load_contract_manifest_plan(
    manifest_path: &Path,
    backend: Backend,
    isolation_runtime: Option<&Path>,
) -> Result<ManifestPlan, String> {
    let bytes = fs::read(manifest_path).map_err(|error| error.to_string())?;
    let raw: serde_yaml::Value =
        serde_yaml::from_slice(&bytes).map_err(|error| format!("invalid manifest: {error}"))?;
    let contract_environment: BTreeMap<String, String> = raw
        .get("environment")
        .cloned()
        .map(serde_yaml::from_value)
        .transpose()
        .map_err(|error| format!("invalid manifest environment: {error}"))?
        .unwrap_or_default();
    let mut package_root = manifest_path
        .canonicalize()
        .map_err(|error| error.to_string())?; // dataset-coverage-exclude-line: once fs::read succeeds, a canonicalization failure requires a concurrent host filesystem change
    package_root.pop();
    let language_adapter = raw
        .get("language_adapter")
        .and_then(serde_yaml::Value::as_str)
        .map(Path::new)
        .map(|path| package_root.join(path));
    let path_values_use_environment = ["read", "write"].into_iter().any(|permission| {
        raw.get("filesystem")
            .and_then(|filesystem| filesystem.get(permission))
            .and_then(serde_yaml::Value::as_sequence)
            .into_iter()
            .flatten()
            .filter_map(serde_yaml::Value::as_str)
            .any(|value| value.contains("${"))
    });
    let environment = match runner_isolation::resolve_manifest_environment(
        backend,
        isolation_runtime,
        language_adapter.as_deref(),
        &contract_environment,
    ) {
        Ok(environment) => environment,
        Err(error) if path_values_use_environment => return Err(error),
        Err(_) => BTreeMap::new(),
    };
    let mut resolve_path = |value: &str| {
        runner_isolation::expand_manifest_value(value, &environment, "filesystem path")
    };
    ManifestPlan::load_with_path_resolver(manifest_path, &mut resolve_path)
}

fn collect_contract_manifest_plans(
    // dataset-coverage-exclude: cycle, duplicate-manifest, and traversal-error defenses are ordinary unit-test cases, not dataset API hooks
    root: &ManifestPlan,
    backend: Backend,
    isolation_runtime: Option<&Path>,
) -> Result<Vec<ManifestPlan>, String> {
    fn visit(
        plan: &ManifestPlan,
        backend: Backend,
        isolation_runtime: Option<&Path>,
        stack: &mut Vec<PathBuf>,
        visited: &mut std::collections::HashSet<PathBuf>,
        plans: &mut Vec<ManifestPlan>,
    ) -> Result<(), String> {
        if stack.contains(&plan.manifest_path) {
            return Err(format!(
                "nested contract cycle detected: {}",
                plan.manifest_path.display()
            ));
        }
        if !visited.insert(plan.manifest_path.clone()) {
            return Ok(());
        }
        stack.push(plan.manifest_path.clone());
        plans.push(plan.clone());
        for nested in &plan.manifest.nested_contracts {
            let path = runner_manifest::resolve_nested_manifest_path(&plan.package_root, nested)?;
            let child = load_contract_manifest_plan(&path, backend, isolation_runtime)?;
            visit(&child, backend, isolation_runtime, stack, visited, plans)?;
        }
        stack.pop();
        Ok(())
    }

    let mut plans = Vec::new();
    visit(
        root,
        backend,
        isolation_runtime,
        &mut Vec::new(),
        &mut std::collections::HashSet::new(),
        &mut plans,
    )?;
    Ok(plans)
}

fn validate_nested_manifest_filenames_recursive(
    plan: &ManifestPlan,
    stack: &mut Vec<PathBuf>,
    visited: &mut std::collections::HashSet<PathBuf>,
) -> Result<(), String> {
    if stack.contains(&plan.manifest_path) {
        return Err(format!(
            "nested contract cycle detected: {}",
            plan.manifest_path.display()
        ));
    }
    if !visited.insert(plan.manifest_path.clone()) {
        return Ok(());
    }
    stack.push(plan.manifest_path.clone());
    for child_name in &plan.manifest.nested_contracts {
        let child_path =
            runner_manifest::resolve_nested_manifest_path(&plan.package_root, child_name)?;
        if !has_open_contract_filename(&child_path) {
            return Err(format!(
                "nested manifest filename must contain a dot-delimited open-contract segment before .yaml or .yml: {}",
                child_path.display()
            ));
        }
        let child = ManifestPlan::load(&child_path)?;
        validate_nested_manifest_filenames_recursive(&child, stack, visited)?;
    }
    stack.pop();
    Ok(())
}

fn validate_declared_coverage_sources(
    batch: &AdapterBatch,
    declared_sources: &[String],
    contract: &str,
) -> Result<(), String> {
    for file in batch
        .coverage_lines
        .iter()
        .chain(batch.additional_coverage_lines.iter())
    {
        if !is_allowed(&file.path, declared_sources) {
            return Err(format!(
                "contract {contract} adapter reported coverage for source outside coverage_sources: {}",
                file.path
            ));
        }
    }
    for (metric, counts) in &batch.coverage_metrics {
        for file in &counts.files {
            if !is_allowed(&file.path, declared_sources) {
                return Err(format!(
                    "contract {contract} reported {metric} coverage for source outside coverage_sources: {}",
                    file.path
                ));
            }
        }
    }
    for entity in &batch.coverage_entities {
        let path = entity
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !is_allowed(path, declared_sources) {
            return Err(format!(
                "contract {contract} adapter reported entity coverage for source outside coverage_sources: {path}"
            ));
        }
    }
    if let Some(sources) = batch
        .coverage
        .as_ref()
        .and_then(|report| report.get("sources"))
        .and_then(Value::as_array)
    {
        for source in sources.iter().filter_map(Value::as_str) {
            if !is_allowed(source, declared_sources) {
                return Err(format!(
                    "contract {contract} adapter reported source outside coverage_sources: {source}"
                ));
            }
        }
    }
    Ok(())
}

fn prefix_line_coverage_paths(prefix: &Path, files: &mut [CoverageLineFile]) {
    if prefix.as_os_str().is_empty() || prefix == Path::new(".") {
        return;
    }
    for file in files {
        file.path = prefix.join(&file.path).to_string_lossy().replace('\\', "/");
    }
}

fn prefix_native_coverage_sources(prefix: &Path, coverage: &mut Option<Value>) {
    if prefix.as_os_str().is_empty() || prefix == Path::new(".") {
        return;
    }
    let Some(sources) = coverage
        .as_mut()
        .and_then(|report| report.get_mut("sources"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for source in sources {
        if let Some(path) = source.as_str().map(str::to_owned) {
            *source = Value::String(prefix.join(path).to_string_lossy().replace('\\', "/"));
        }
    }
}

fn prefix_coverage_metric_paths(
    prefix: &Path,
    metrics: &mut std::collections::BTreeMap<String, CoverageMetricCounts>,
) {
    if prefix.as_os_str().is_empty() || prefix == Path::new(".") {
        return;
    }
    for metric in metrics.values_mut() {
        for file in &mut metric.files {
            file.path = prefix.join(&file.path).to_string_lossy().replace('\\', "/");
        }
    }
}

fn prefix_coverage_entity_paths(prefix: &Path, entities: &mut [Value]) {
    if prefix.as_os_str().is_empty() || prefix == Path::new(".") {
        return;
    }
    for entity in entities {
        let path = entity
            .get("path")
            .and_then(Value::as_str)
            .unwrap_or_default();
        entity["path"] = Value::String(prefix.join(path).to_string_lossy().replace('\\', "/"));
    }
}

fn declared_sources(batch: &ContractBatch) -> Vec<String> {
    batch
        .manifest
        .manifest
        .coverage_sources
        .iter()
        .map(|source| {
            batch
                .package_prefix
                .join(source)
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect()
}

fn validate_additional_test_coverage(
    batch: &ContractBatch,
    adapter_batch: &AdapterBatch,
) -> Result<Value, String> {
    let test_files = &batch.manifest.manifest.supplemental_tests;
    if test_files.is_empty() {
        if adapter_batch.additional_test_coverage.is_some()
            || !adapter_batch.additional_coverage_lines.is_empty()
        {
            return Err(format!(
                "adapter returned supplemental coverage for contract {} without manifest-declared tests",
                batch.manifest.manifest.name
            ));
        }
        return Ok(Value::Null);
    }

    let (covered, executable) = line_coverage_totals(&adapter_batch.coverage_lines);
    let dataset_percent = if executable == 0 {
        0.0
    } else {
        covered as f64 * 100.0 / executable as f64
    };
    let adapter_report = adapter_batch.additional_test_coverage.as_ref();
    if dataset_percent < 90.0 {
        if adapter_report.and_then(|report| report["executed"].as_bool()) == Some(true) {
            return Err(format!(
                "adapter ran supplemental tests for {} with only {:.1}% dataset line coverage; 90% is required",
                batch.manifest.manifest.name, dataset_percent
            ));
        }
        if !adapter_batch.additional_coverage_lines.is_empty() {
            return Err(format!(
                "adapter returned supplemental coverage for {} without running its tests",
                batch.manifest.manifest.name
            ));
        }
        return Ok(json!({
            "status": "skipped",
            "executed": false,
            "passed": true,
            "reason": format!("dataset-only line coverage {:.1}% is below the 90% threshold", dataset_percent),
            "dataset_line_coverage_percent": dataset_percent,
            "test_files": test_files,
            "files": coverage_line_json(&adapter_batch.additional_coverage_lines),
        }));
    }

    let adapter_report = adapter_report.ok_or_else(|| {
        format!(
            "adapter omitted supplemental test results for contract {} despite {:.1}% dataset line coverage",
            batch.manifest.manifest.name, dataset_percent
        )
    })?;
    if adapter_report["executed"].as_bool() != Some(true) {
        return Err(format!(
            "adapter did not execute manifest-declared supplemental tests for contract {}",
            batch.manifest.manifest.name
        ));
    }
    let passed = adapter_report["passed"].as_bool().unwrap_or(false);
    Ok(json!({
        "status": if passed { "passed" } else { "failed" },
        "executed": true,
        "passed": passed,
        "error": adapter_report.get("error"),
        "native_report": adapter_report.get("native_report"),
        "dataset_line_coverage_percent": dataset_percent,
        "test_files": test_files,
        "files": coverage_line_json(&adapter_batch.additional_coverage_lines),
    }))
}

fn line_coverage_totals(files: &[CoverageLineFile]) -> (usize, usize) {
    let mut by_path = std::collections::BTreeMap::<
        String,
        (
            std::collections::BTreeSet<u32>,
            std::collections::BTreeSet<u32>,
        ),
    >::new();
    for file in files {
        let (executable, covered) = by_path.entry(file.path.clone()).or_default();
        executable.extend(file.executable_lines.iter().copied());
        covered.extend(file.covered_lines.iter().copied());
    }
    by_path.into_values().fold(
        (0, 0),
        |(covered_total, executable_total), (executable, covered)| {
            (
                covered_total + covered.intersection(&executable).count(),
                executable_total + executable.len(),
            )
        },
    )
}

fn coverage_metric_outcomes(
    reported: &std::collections::BTreeMap<String, CoverageMetricCounts>,
    line_files: &[CoverageLineFile],
    minimum_coverage_percent: f64,
) -> std::collections::BTreeMap<String, CoverageMetricOutcome> {
    let (line_covered, line_total) = line_coverage_totals(line_files);
    let mut metrics = reported.clone();
    metrics.insert(
        "line".into(),
        CoverageMetricCounts {
            covered: line_covered as u64,
            total: line_total as u64,
            files: line_files
                .iter()
                .map(|file| CoverageMetricFile {
                    path: file.path.clone(),
                    covered: file
                        .covered_lines
                        .iter()
                        .copied()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len() as u64,
                    total: file
                        .executable_lines
                        .iter()
                        .copied()
                        .collect::<std::collections::BTreeSet<_>>()
                        .len() as u64,
                })
                .collect(),
        },
    );
    coverage_metric_names()
        .iter()
        .map(|name| {
            let outcome = if let Some(counts) = metrics.get(*name) {
                let minimum_percent = minimum_coverage_percent;
                let percent = if counts.total == 0 {
                    0.0
                } else {
                    counts.covered as f64 * 100.0 / counts.total as f64
                };
                CoverageMetricOutcome {
                    status: "available".into(),
                    covered: Some(counts.covered),
                    total: Some(counts.total),
                    percent: Some(percent),
                    minimum_percent: Some(minimum_percent),
                    threshold_met: Some(
                        counts.total > 0 && percent + f64::EPSILON >= minimum_percent,
                    ),
                    files: counts.files.clone(),
                }
            } else {
                CoverageMetricOutcome {
                    status: "unavailable".into(),
                    covered: None,
                    total: None,
                    percent: None,
                    minimum_percent: None,
                    threshold_met: None,
                    files: Vec::new(),
                }
            };
            ((*name).to_owned(), outcome)
        })
        .collect()
}

fn merge_line_coverage(
    dataset: &[CoverageLineFile],
    supplemental: &[CoverageLineFile],
) -> Vec<CoverageLineFile> {
    let mut by_path = std::collections::BTreeMap::<
        String,
        (
            std::collections::BTreeSet<u32>,
            std::collections::BTreeSet<u32>,
        ),
    >::new();
    for file in dataset.iter().chain(supplemental) {
        let (executable, covered) = by_path.entry(file.path.clone()).or_default();
        executable.extend(file.executable_lines.iter().copied());
        covered.extend(file.covered_lines.iter().copied());
    }
    by_path
        .into_iter()
        .map(|(path, (executable, covered))| CoverageLineFile {
            path,
            executable_lines: executable.into_iter().collect(),
            covered_lines: covered.into_iter().collect(),
        })
        .collect()
}

fn coverage_line_json(files: &[CoverageLineFile]) -> Vec<Value> {
    files
        .iter()
        .map(|file| {
            let executable = file
                .executable_lines
                .iter()
                .copied()
                .collect::<std::collections::BTreeSet<_>>();
            let covered = file
                .covered_lines
                .iter()
                .copied()
                .filter(|line| executable.contains(line))
                .collect::<std::collections::BTreeSet<_>>();
            let uncovered = executable.difference(&covered).copied().collect::<Vec<_>>();
            json!({
                "path": file.path,
                "executable_lines": executable.into_iter().collect::<Vec<_>>(),
                "covered_lines": covered.into_iter().collect::<Vec<_>>(),
                "uncovered_lines": uncovered,
            })
        })
        .collect()
}

fn index_coverage_scopes(
    batch: &ContractBatch,
    scopes: Vec<CoverageScope>,
    coverage_profile: &str,
    fingerprint_source_lines: &mut std::collections::HashMap<
        String,
        std::collections::BTreeMap<u32, String>,
    >,
) -> Result<std::collections::HashMap<ExecutionKey, CoverageFingerprint>, String> {
    let expected_keys = batch
        .requests
        .iter()
        .map(|request| request.key.clone())
        .collect::<std::collections::HashSet<_>>();
    let allowed_sources = &batch.manifest.manifest.coverage_sources;
    let mut indexed = std::collections::HashMap::new();
    for scope in scopes {
        if !expected_keys.contains(&scope.key) {
            return Err(format!(
                "adapter returned coverage for unrequested execution key: {:?}",
                scope.key
            ));
        }
        for file in &scope.files {
            validate_package_path(&file.path)?;
            if !is_allowed(&file.path, allowed_sources) {
                return Err(format!(
                    "adapter returned coverage for undeclared contract source: {}",
                    file.path
                ));
            }
        }
        let files = canonical_coverage_files(scope.files)?;
        let (fingerprint, source_lines) = coverage_hash(&files, &batch.manifest.package_root)?;
        for (path, lines) in source_lines {
            fingerprint_source_lines
                .entry(path)
                .or_default()
                .extend(lines);
        }
        let record = CoverageFingerprint {
            coverage_profile: Some(coverage_profile.to_owned()),
            files,
            fingerprint,
            expected_fingerprint: None,
            baseline_matches: None,
            baseline_files: None,
        };
        if indexed.insert(scope.key.clone(), record).is_some() {
            return Err(format!(
                "adapter returned duplicate coverage scope: {:?}",
                scope.key
            ));
        }
    }
    Ok(indexed)
}

fn canonical_coverage_files(files: Vec<CoverageFile>) -> Result<Vec<CoverageFile>, String> {
    for file in &files {
        if file.lines.contains(&0) {
            return Err(format!(
                "coverage line numbers must be positive: {}",
                file.path
            ));
        }
    }
    Ok(merge_coverage_files(files))
}

fn merge_coverage_files(files: Vec<CoverageFile>) -> Vec<CoverageFile> {
    let mut by_path = std::collections::BTreeMap::<String, std::collections::BTreeSet<u32>>::new();
    for file in files {
        let lines = by_path.entry(file.path).or_default();
        lines.extend(file.lines);
    }
    by_path
        .into_iter()
        .filter_map(|(path, lines)| {
            (!lines.is_empty()).then(|| CoverageFile {
                path,
                lines: lines.into_iter().collect(),
            })
        })
        .collect()
}

fn coverage_hash(
    files: &[CoverageFile],
    package_root: &Path,
) -> Result<
    (
        String,
        std::collections::HashMap<String, std::collections::BTreeMap<u32, String>>,
    ),
    String,
> {
    let mut sources = Vec::with_capacity(files.len());
    let mut source_lines = std::collections::HashMap::new();
    for file in files {
        let source_path = package_root.join(&file.path);
        let source = fs::read_to_string(&source_path).map_err(|error| {
            format!(
                "cannot read source for coverage fingerprint {}: {error}",
                source_path.display()
            )
        })?;
        let source_file_lines = source.lines().collect::<Vec<_>>();
        let mut covered_lines = Vec::with_capacity(file.lines.len());
        let mut lines_by_number = std::collections::BTreeMap::new();
        for line_number in &file.lines {
            let Some(line) = line_number
                .checked_sub(1)
                .and_then(|index| source_file_lines.get(index as usize))
            else {
                return Err(format!(
                    "coverage line {line_number} is outside source file {}",
                    file.path
                ));
            };
            covered_lines.push((*line).to_owned());
            lines_by_number.insert(*line_number, (*line).to_owned());
        }
        source_lines.insert(file.path.clone(), lines_by_number);
        sources.push((file.path.clone(), covered_lines));
    }
    let encoded = coverage_source_lines_json(&sources);
    let digest = Sha256::digest(encoded);
    Ok((format!("{:x}", digest)[..32].to_owned(), source_lines))
}

fn coverage_hash_from_source_lines(
    files: &[CoverageFile],
    source_lines: &std::collections::HashMap<String, std::collections::BTreeMap<u32, String>>,
) -> String {
    let sources = files
        .iter()
        .map(|file| {
            let lines = file
                .lines
                .iter()
                .map(|number| source_lines[&file.path][number].clone())
                .collect();
            (file.path.clone(), lines)
        })
        .collect::<Vec<_>>();
    let encoded = coverage_source_lines_json(&sources);
    let digest = Sha256::digest(encoded);
    format!("{:x}", digest)[..32].to_owned()
}

fn coverage_source_lines_json(sources: &[(String, Vec<String>)]) -> Vec<u8> {
    let mut encoded = Vec::new();
    encoded.push(b'[');
    for (file_index, (path, lines)) in sources.iter().enumerate() {
        if file_index > 0 {
            encoded.push(b',');
        }
        encoded.extend_from_slice(b"{\"path\":");
        push_json_string(&mut encoded, path);
        encoded.extend_from_slice(b",\"lines\":[");
        for (line_index, line) in lines.iter().enumerate() {
            if line_index > 0 {
                encoded.push(b',');
            }
            push_json_string(&mut encoded, line);
        }
        encoded.extend_from_slice(b"]}");
    }
    encoded.push(b']');
    encoded
}

fn push_json_string(output: &mut Vec<u8>, value: &str) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    output.push(b'"');
    for character in value.chars() {
        match character {
            '"' => output.extend_from_slice(b"\\\""),
            '\u{0008}' => output.extend_from_slice(b"\\b"),
            '\u{0009}' => output.extend_from_slice(b"\\t"),
            '\u{000a}' => output.extend_from_slice(b"\\n"),
            '\u{000c}' => output.extend_from_slice(b"\\f"),
            '\u{000d}' => output.extend_from_slice(b"\\r"),
            character if character <= '\u{001f}' => {
                let value = character as u8;
                output.extend_from_slice(b"\\u00");
                output.push(HEX[(value >> 4) as usize]);
                output.push(HEX[(value & 0x0f) as usize]);
            }
            character => {
                let mut buffer = [0; 4];
                output.extend_from_slice(character.encode_utf8(&mut buffer).as_bytes());
            }
        }
    }
    output.push(b'"');
}

// dataset-coverage-exclude: file-only sidecar baseline comparison is exercised by CLI contract cases; dataset files intentionally contain no runtime profile baseline
fn coverage_for_key(
    scopes: &std::collections::HashMap<ExecutionKey, CoverageFingerprint>,
    key: &ExecutionKey,
    legacy_expected: Option<&str>,
    profiles: &Value,
    coverage_profile: &str,
    compare_expected: bool,
) -> (Option<CoverageFingerprint>, Option<String>) {
    let Some(mut coverage) = scopes.get(key).cloned() else {
        return (
            Some(CoverageFingerprint {
                coverage_profile: Some(coverage_profile.to_owned()),
                files: Vec::new(),
                fingerprint: String::new(),
                expected_fingerprint: selected_baseline(
                    legacy_expected,
                    profiles,
                    coverage_profile,
                )
                .and_then(|baseline| baseline.fingerprint),
                baseline_matches: None,
                baseline_files: selected_baseline(legacy_expected, profiles, coverage_profile)
                    .and_then(|baseline| baseline.files),
            }),
            Some(format!(
                "coverage fingerprint unavailable for {} in profile {:?}",
                execution_key_debug(key),
                coverage_profile
            )),
        );
    };
    let selected = selected_baseline(legacy_expected, profiles, coverage_profile);
    if selected.is_some() && coverage.files.iter().all(|file| file.lines.is_empty()) {
        return (
            Some(coverage),
            Some(format!(
                "coverage fingerprint has zero covered lines for {:?}",
                key
            )),
        );
    }
    if compare_expected {
        if let Some(baseline) = selected.as_ref() {
            if let Some(expected) = &baseline.fingerprint {
                compare_fingerprint(&mut coverage, Some(expected), baseline.files.as_deref());
            } else if let Some(files) = &baseline.files {
                coverage.expected_fingerprint = None;
                coverage.baseline_matches = Some(coverage.files == *files);
                coverage.baseline_files = Some(files.clone());
            }
        } else {
            coverage.expected_fingerprint = None;
            coverage.baseline_files = None;
            coverage.baseline_matches = None;
        }
    } else {
        coverage.expected_fingerprint = selected
            .as_ref()
            .and_then(|baseline| baseline.fingerprint.clone());
        coverage.baseline_files = selected
            .as_ref()
            .and_then(|baseline| baseline.files.clone());
    }
    let mismatch = (coverage.baseline_matches == Some(false)).then(|| {
        format!(
            "coverage fingerprint mismatch for profile {:?}: expected {}, observed {}",
            coverage_profile,
            coverage.expected_fingerprint.as_deref().unwrap_or_default(),
            coverage.fingerprint
        )
    }).or_else(|| (compare_expected && selected.is_none()).then(|| {
        format!(
            "coverage fingerprint baseline missing for profile {:?}; run with --update-fingerprints",
            coverage_profile
        )
    }));
    (Some(coverage), mismatch)
}

fn selected_baseline(
    legacy_expected: Option<&str>,
    profiles: &Value,
    coverage_profile: &str,
) -> Option<SelectedCoverageBaseline> {
    profiles
        .as_object()
        .and_then(|profiles| profiles.get(coverage_profile))
        .and_then(parse_coverage_profile)
        .or_else(|| {
            (coverage_profile == "default")
                .then_some(legacy_expected)
                .flatten()
                .map(|fingerprint| SelectedCoverageBaseline {
                    fingerprint: Some(fingerprint.to_owned()),
                    files: None,
                })
        })
}

struct SelectedCoverageBaseline {
    fingerprint: Option<String>,
    files: Option<Vec<CoverageFile>>,
}

// dataset-coverage-exclude: transient profile parsing is covered by CLI contract dataset cases after strict dataset parsing
fn parse_coverage_profile(value: &Value) -> Option<SelectedCoverageBaseline> {
    let fingerprint = value
        .get("fingerprint")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let files = value.get("files").and_then(Value::as_array).map(|files| {
        files
            .iter()
            .map(|file| {
                let path = file.get("path")?.as_str()?.to_owned(); // dataset-coverage-exclude-line: malformed profile files are rejected by the dataset JSON schema
                let lines = file
                    .get("lines")? // dataset-coverage-exclude-line
                    .as_array()? // dataset-coverage-exclude-line
                    .iter()
                    .map(|line| u32::try_from(line.as_u64()?).ok()) // dataset-coverage-exclude-line: malformed line numbers are rejected by the dataset JSON schema
                    .collect::<Option<Vec<_>>>()?; // dataset-coverage-exclude-line
                Some(CoverageFile { path, lines })
            })
            .collect::<Option<Vec<_>>>()
    })?;
    if fingerprint.is_none() && files.is_none() {
        return None;
    }
    Some(SelectedCoverageBaseline { fingerprint, files })
}

fn execution_key_debug(key: &ExecutionKey) -> String {
    match &key.step_id {
        Some(step_id) => format!(
            "ExecutionKey {{ case_id: {:?}, step_id: Some({:?}) }}",
            key.case_id, step_id
        ),
        None => format!(
            "ExecutionKey {{ case_id: {:?}, step_id: None }}",
            key.case_id
        ),
    }
}

fn coverage_for_files(
    files: Vec<CoverageFile>,
    source_lines: &std::collections::HashMap<String, std::collections::BTreeMap<u32, String>>,
    coverage_profile: &str,
) -> Option<CoverageFingerprint> {
    let files = merge_coverage_files(files);
    Some(CoverageFingerprint {
        coverage_profile: Some(coverage_profile.to_owned()),
        fingerprint: coverage_hash_from_source_lines(&files, source_lines),
        files,
        expected_fingerprint: None,
        baseline_matches: None,
        baseline_files: None,
    })
}

fn compare_fingerprint(
    coverage: &mut CoverageFingerprint,
    expected: Option<&str>,
    baseline_files: Option<&[CoverageFile]>,
) {
    coverage.expected_fingerprint = expected.map(str::to_owned);
    coverage.baseline_matches = expected.map(|expected| expected == coverage.fingerprint);
    coverage.baseline_files = baseline_files.map(<[CoverageFile]>::to_vec);
}

pub fn load_dataset(path: &Path) -> Result<Dataset, String> {
    load_dataset_with_schema(path, None)
}

pub fn load_dataset_with_schema(
    path: &Path,
    schema_path: Option<&Path>,
) -> Result<Dataset, String> {
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    let value: Value = match path.extension().and_then(|extension| extension.to_str()) {
        Some("json") => serde_json::from_slice(&bytes)
            .map_err(|e| format!("invalid dataset {}: {e}", path.display()))?,
        Some("yaml" | "yml") => serde_yaml::from_slice(&bytes)
            .map_err(|e| format!("invalid dataset {}: {e}", path.display()))?,
        _ => Err(format!(
            "dataset must use .json, .yaml, or .yml: {}",
            path.display()
        ))?,
    };
    validate_dataset_schema(&value)
        .map_err(|error| format!("invalid dataset {}: {error}", path.display()))?;
    let dataset: Dataset = serde_json::from_value(value)
        .map_err(|e| format!("invalid dataset {}: {e}", path.display()))?;
    let schema = schema_path
        .map(load_value_schema)
        .transpose()
        .map_err(|error| {
            format!(
                "invalid value schema for dataset {}: {error}",
                path.display()
            )
        })?;
    validate_dataset_values(&dataset, schema.as_ref())
        .map_err(|error| format!("invalid dataset {}: {error}", path.display()))?;
    Ok(dataset)
}

/// Return the per-runtime baseline file below the working directory's
/// `.coverage` folder. The encoded profile remains recognizable in the path;
/// `/` is escaped so each provider profile has one stable file.
// dataset-coverage-exclude: sidecar path encoding is exercised by CLI contract dataset cases, which invoke the runner as a subprocess
pub fn coverage_profile_store_path(
    working_directory: &Path,
    profile: &str,
) -> Result<PathBuf, String> {
    if profile.trim().is_empty() {
        return Err("coverage profile must be a non-empty string".into());
    }
    let mut encoded = String::new();
    for byte in profile.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(*byte, b'.' | b'-' | b'_') {
            encoded.push(*byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    Ok(working_directory
        .join(".coverage")
        .join(format!("{encoded}.profile.json")))
}

/// Find the shared project `.coverage` root for a manifest. Contract-local
/// coverage reports may create nested `.coverage` directories, so choose the
/// outermost existing one inside the repository. Isolated fixtures use their
/// own coverage directory or, if absent, their manifest directory.
// dataset-coverage-exclude: CLI contract cases exercise this in a subprocess; outer dataset coverage cannot observe the child's filesystem-path branches
pub fn coverage_profile_store_directory(manifest_path: &Path) -> Result<PathBuf, String> {
    let current_directory = std::env::current_dir().map_err(|error| error.to_string())?;
    coverage_profile_store_directory_from(manifest_path, &current_directory)
}

// dataset-coverage-exclude: CLI contract cases exercise repository-root and relative-manifest selection in a subprocess; outer dataset coverage cannot observe child coverage
fn coverage_profile_store_directory_from(
    manifest_path: &Path,
    current_directory: &Path,
) -> Result<PathBuf, String> {
    let manifest_directory = coverage_manifest_directory(manifest_path, current_directory);
    let ancestors = manifest_directory.ancestors().collect::<Vec<_>>();
    let repository_root = ancestors
        .iter()
        .copied()
        .find(|ancestor| ancestor.join(".git").exists());
    if let Some(coverage_root) = ancestors
        .iter()
        .copied()
        .filter(|ancestor| {
            repository_root.map_or(true, |repository| ancestor.starts_with(repository))
                && ancestor.join(".coverage").is_dir()
        })
        .last()
    {
        return Ok(coverage_root.to_path_buf());
    }
    if let Some(repository_root) = repository_root {
        return Ok(repository_root.to_path_buf());
    }
    Ok(manifest_directory)
}

// dataset-coverage-exclude: relative versus absolute manifest path handling is exercised by CLI contract cases in a subprocess
fn coverage_manifest_directory(manifest_path: &Path, current_directory: &Path) -> PathBuf {
    let manifest_directory = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    if manifest_directory.is_absolute() {
        manifest_directory.to_path_buf()
    } else {
        current_directory.join(manifest_directory)
    }
}

// dataset-coverage-exclude: profile sidecar parsing is exercised by CLI contract cases in a subprocess
fn load_coverage_profile_stores(
    working_directory: &Path,
) -> Result<Vec<CoverageProfileStore>, String> {
    let directory = working_directory.join(".coverage");
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut stores = Vec::new();
    let entries = fs::read_dir(&directory).map_err(|error| {
        format!(
            "cannot read coverage directory {}: {error}",
            directory.display()
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| error.to_string())?;
        let path = entry.path();
        let file_type = entry.file_type().map_err(|error| error.to_string())?;
        if !file_type.is_file()
            || !path
                .file_name()
                .and_then(|value| value.to_str())
                .is_some_and(|name| name.ends_with(".profile.json"))
        {
            continue;
        }
        let bytes = fs::read(&path).map_err(|error| {
            format!(
                "cannot read coverage profile store {}: {error}",
                path.display()
            )
        })?;
        let store: CoverageProfileStore = serde_json::from_slice(&bytes).map_err(|error| {
            format!("invalid coverage profile store {}: {error}", path.display())
        })?;
        if store.format != COVERAGE_PROFILE_STORE_FORMAT {
            return Err(format!(
                "coverage profile store {} has unsupported format {:?}",
                path.display(),
                store.format
            ));
        }
        if store.profile.trim().is_empty() {
            return Err(format!(
                "coverage profile store {} has an empty profile",
                path.display()
            ));
        }
        let expected_path = coverage_profile_store_path(working_directory, &store.profile)?;
        if expected_path != path {
            return Err(format!(
                "coverage profile store {} does not match profile {:?}",
                path.display(),
                store.profile
            ));
        }
        stores.push(store);
    }
    Ok(stores)
}

// dataset-coverage-exclude: sidecar-to-dataset matching is exercised by CLI contract cases in a subprocess
fn apply_coverage_profile_stores(
    dataset: &mut Dataset,
    contract: &str,
    dataset_name: &str,
    stores: &[CoverageProfileStore],
) {
    for store in stores {
        let Some(dataset_baseline) = store
            .contracts
            .get(contract)
            .and_then(|contract| contract.datasets.get(dataset_name))
        else {
            continue;
        };
        for baseline in &dataset_baseline.cases {
            let Some(case) = dataset.cases.iter_mut().find(|case| match case {
                CaseSpec::Call(call) => call.id == baseline.id,
                CaseSpec::Sequence(sequence) => sequence.id == baseline.id,
            }) else {
                continue;
            };
            match case {
                CaseSpec::Call(call) => {
                    if let Some(files) = &baseline.files {
                        set_coverage_profile(&mut call.coverage_profiles, &store.profile, files);
                    }
                }
                CaseSpec::Sequence(sequence) => {
                    for step_baseline in &baseline.steps {
                        if let Some(step) = sequence
                            .steps
                            .iter_mut()
                            .find(|step| step.id == step_baseline.id)
                        {
                            set_coverage_profile(
                                &mut step.coverage_profiles,
                                &store.profile,
                                &step_baseline.files,
                            );
                        }
                    }
                }
            }
        }
    }
}

// dataset-coverage-exclude: transient in-memory profile injection is exercised by CLI contract dataset cases, which invoke the runner as a subprocess
fn set_coverage_profile(profiles: &mut Value, profile: &str, files: &[CoverageFile]) {
    if !profiles.is_object() {
        *profiles = Value::Object(serde_json::Map::new());
    }
    profiles[profile] = json!({"files": files});
}

#[derive(Clone, Debug)]
struct DatasetValueSchemas {
    input: Option<ValueSchema>,
    expected: Option<ValueSchema>,
}

#[derive(Clone, Debug)]
struct ValueSchema {
    kind: ValueSchemaKind,
    allowed: Option<Vec<Value>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ValueSchemaType {
    String,
    Integer,
    Number,
    Boolean,
    Null,
    Object,
    Array,
}

#[derive(Clone, Debug)]
enum ValueSchemaKind {
    String {
        min: Option<u64>,
        max: Option<u64>,
    },
    Integer {
        min: Option<f64>,
        max: Option<f64>,
    },
    Number {
        min: Option<f64>,
        max: Option<f64>,
    },
    Boolean,
    Null,
    Object {
        fields: std::collections::BTreeMap<String, ValueSchema>,
        required: Vec<String>,
        additional: bool,
    },
    Array {
        items: Box<ValueSchema>,
        min: Option<u64>,
        max: Option<u64>,
    },
}

fn load_value_schema(path: &Path) -> Result<DatasetValueSchemas, String> {
    let bytes =
        fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let yaml: serde_yaml::Value = serde_yaml::from_slice(&bytes)
        .map_err(|error| format!("cannot parse {}: {error}", path.display()))?;
    let document = serde_json::to_value(yaml)
        .map_err(|error| format!("cannot normalize {}: {error}", path.display()))?;
    let definitions = document.as_object().ok_or_else(|| {
        "schema document must be a mapping with input and/or expected".to_string()
    })?;
    if definitions.is_empty()
        || definitions
            .keys()
            .any(|key| key != "input" && key != "expected")
    {
        return Err("schema document may contain only input and expected definitions".into());
    }
    let input = definitions
        .get("input")
        .map(|value| parse_value_schema(value, "input"))
        .transpose()?;
    let expected = definitions
        .get("expected")
        .map(|value| parse_value_schema(value, "expected"))
        .transpose()?;
    Ok(DatasetValueSchemas { input, expected })
}

fn parse_value_schema(value: &Value, location: &str) -> Result<ValueSchema, String> {
    if let Some(type_name) = value.as_str() {
        return parse_simple_schema(type_name, location);
    }
    let object = value
        .as_object()
        .ok_or_else(|| format!("{location}: schema must be a type name or mapping"))?;
    let type_name = object
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{location}: schema mapping requires a string type"))?;
    let schema_type = match type_name {
        "string" => ValueSchemaType::String,
        "integer" => ValueSchemaType::Integer,
        "number" => ValueSchemaType::Number,
        "boolean" => ValueSchemaType::Boolean,
        "null" => ValueSchemaType::Null,
        "object" => ValueSchemaType::Object,
        "array" => ValueSchemaType::Array,
        _ => return Err(format!("{location}: unsupported type {type_name:?}")),
    };
    let common = ["type", "enum"];
    let type_keys: &[&str] = match schema_type {
        ValueSchemaType::String => &["min_length", "max_length"],
        ValueSchemaType::Integer | ValueSchemaType::Number => &["minimum", "maximum"],
        ValueSchemaType::Boolean | ValueSchemaType::Null => &[],
        ValueSchemaType::Object => &["required", "fields", "additional"],
        ValueSchemaType::Array => &["items", "min_items", "max_items"],
    };
    for key in object.keys() {
        if !common.contains(&key.as_str()) && !type_keys.contains(&key.as_str()) {
            return Err(format!(
                "{location}: unsupported schema keyword {key:?} for {type_name}"
            ));
        }
    }
    let allowed = parse_enum(object.get("enum"), location)?;
    let kind = match schema_type {
        ValueSchemaType::String => {
            let min = parse_u64_bound(object.get("min_length"), "min_length", location)?;
            let max = parse_u64_bound(object.get("max_length"), "max_length", location)?;
            check_bounds(min, max, "string length", location)?;
            ValueSchemaKind::String { min, max }
        }
        ValueSchemaType::Integer | ValueSchemaType::Number => {
            let min = parse_number_bound(object.get("minimum"), "minimum", location)?;
            let max = parse_number_bound(object.get("maximum"), "maximum", location)?;
            check_numeric_bounds(min, max, location)?;
            if schema_type == ValueSchemaType::Integer {
                ValueSchemaKind::Integer { min, max }
            } else {
                ValueSchemaKind::Number { min, max }
            }
        }
        ValueSchemaType::Boolean => ValueSchemaKind::Boolean,
        ValueSchemaType::Null => ValueSchemaKind::Null,
        ValueSchemaType::Object => {
            let raw_fields = object
                .get("fields")
                .and_then(Value::as_object)
                .ok_or_else(|| format!("{location}: object schema requires fields mapping"))?;
            let mut fields = std::collections::BTreeMap::new();
            for (name, field) in raw_fields {
                fields.insert(
                    name.clone(),
                    parse_value_schema(field, &format!("{location}.fields.{name}"))?,
                );
            }
            let mut required = Vec::new();
            if let Some(raw_required) = object.get("required") {
                let entries = raw_required
                    .as_array()
                    .ok_or_else(|| format!("{location}.required: expected a list"))?;
                for entry in entries {
                    let name = entry
                        .as_str()
                        .ok_or_else(|| format!("{location}.required: entries must be strings"))?;
                    if !fields.contains_key(name) {
                        return Err(format!(
                            "{location}.required: {name:?} is not declared in fields"
                        ));
                    }
                    required.push(name.to_owned());
                }
            }
            let additional = object
                .get("additional")
                .map(|value| {
                    value
                        .as_bool()
                        .ok_or_else(|| format!("{location}.additional: expected a boolean"))
                })
                .transpose()?
                .unwrap_or(true);
            ValueSchemaKind::Object {
                fields,
                required,
                additional,
            }
        }
        ValueSchemaType::Array => {
            let raw_items = object
                .get("items")
                .ok_or_else(|| format!("{location}: array schema requires items"))?;
            let items = Box::new(parse_value_schema(raw_items, &format!("{location}.items"))?);
            let min = parse_u64_bound(object.get("min_items"), "min_items", location)?;
            let max = parse_u64_bound(object.get("max_items"), "max_items", location)?;
            check_bounds(min, max, "array length", location)?;
            ValueSchemaKind::Array { items, min, max }
        }
    };
    Ok(ValueSchema { kind, allowed })
}

fn parse_simple_schema(type_name: &str, location: &str) -> Result<ValueSchema, String> {
    let kind = match type_name {
        "string" => ValueSchemaKind::String {
            min: None,
            max: None,
        },
        "integer" => ValueSchemaKind::Integer {
            min: None,
            max: None,
        },
        "number" => ValueSchemaKind::Number {
            min: None,
            max: None,
        },
        "boolean" => ValueSchemaKind::Boolean,
        "null" => ValueSchemaKind::Null,
        "object" => ValueSchemaKind::Object {
            fields: Default::default(),
            required: Vec::new(),
            additional: true,
        },
        "array" => return Err(format!("{location}: array type requires an items schema")),
        _ => return Err(format!("{location}: unsupported type {type_name:?}")),
    };
    Ok(ValueSchema {
        kind,
        allowed: None,
    })
}

fn parse_enum(value: Option<&Value>, location: &str) -> Result<Option<Vec<Value>>, String> {
    value
        .map(|value| {
            let values = value
                .as_array()
                .filter(|values| !values.is_empty())
                .ok_or_else(|| format!("{location}.enum: expected a non-empty list"))?;
            Ok(values.clone())
        })
        .transpose()
}

fn parse_u64_bound(
    value: Option<&Value>,
    key: &str,
    location: &str,
) -> Result<Option<u64>, String> {
    value
        .map(|value| {
            value
                .as_u64()
                .ok_or_else(|| format!("{location}.{key}: expected a non-negative integer"))
        })
        .transpose()
}

fn parse_number_bound(
    value: Option<&Value>,
    key: &str,
    location: &str,
) -> Result<Option<f64>, String> {
    value
        .map(|value| {
            value
                .as_f64()
                .filter(|number| number.is_finite())
                .ok_or_else(|| format!("{location}.{key}: expected a finite number"))
        })
        .transpose()
}

fn check_bounds(
    min: Option<u64>,
    max: Option<u64>,
    label: &str,
    location: &str,
) -> Result<(), String> {
    if min.zip(max).is_some_and(|(min, max)| min > max) {
        return Err(format!("{location}: minimum {label} exceeds maximum"));
    }
    Ok(())
}

fn check_numeric_bounds(min: Option<f64>, max: Option<f64>, location: &str) -> Result<(), String> {
    if min.zip(max).is_some_and(|(min, max)| min > max) {
        return Err(format!("{location}: minimum exceeds maximum"));
    }
    Ok(())
}

fn validate_dataset_values(
    dataset: &Dataset,
    schema: Option<&DatasetValueSchemas>,
) -> Result<(), String> {
    for case in &dataset.cases {
        match case {
            CaseSpec::Call(call) => {
                validate_call_values(&call.id, &call.input, call.expected.as_ref(), schema)?
            }
            CaseSpec::Sequence(sequence) => {
                for step in &sequence.steps {
                    validate_call_values(
                        &format!("{} step {}", sequence.id, step.id),
                        &step.input,
                        step.expected.as_ref(),
                        schema,
                    )?;
                }
            }
        }
    }
    Ok(())
}

fn validate_call_values(
    identity: &str,
    input: &Value,
    expected: Option<&Value>,
    schema: Option<&DatasetValueSchemas>,
) -> Result<(), String> {
    if let Some(input_schema) = schema.and_then(|schema| schema.input.as_ref()) {
        validate_schema_value(input, input_schema, "$")
            .map_err(|error| format!("case/step {identity:?} input {error}"))?;
    }
    if let (Some(value), Some(expected_schema)) =
        (expected, schema.and_then(|schema| schema.expected.as_ref()))
    {
        validate_schema_value(value, expected_schema, "$")
            .map_err(|error| format!("case/step {identity:?} expected {error}"))?;
    }
    Ok(())
}

fn validate_schema_value(
    value: &Value,
    schema: &ValueSchema,
    location: &str,
) -> Result<(), String> {
    if schema
        .allowed
        .as_ref()
        .is_some_and(|values| !values.contains(value))
    {
        return Err(format!("at {location}: value is not in enum"));
    }
    match &schema.kind {
        ValueSchemaKind::String { min, max } => {
            let text = value
                .as_str()
                .ok_or_else(|| format!("at {location}: expected string"))?;
            validate_length(text.chars().count(), *min, *max, location)?;
        }
        ValueSchemaKind::Integer { min, max } => {
            if value.as_i64().is_none() && value.as_u64().is_none() {
                return Err(format!("at {location}: expected integer"));
            }
            validate_number(value, *min, *max, location)?;
        }
        ValueSchemaKind::Number { min, max } => validate_number(value, *min, *max, location)?,
        ValueSchemaKind::Boolean => {
            if !value.is_boolean() {
                return Err(format!("at {location}: expected boolean"));
            }
        }
        ValueSchemaKind::Null => {
            if !value.is_null() {
                return Err(format!("at {location}: expected null"));
            }
        }
        ValueSchemaKind::Object {
            fields,
            required,
            additional,
        } => {
            let object = value
                .as_object()
                .ok_or_else(|| format!("at {location}: expected object"))?;
            for name in required {
                if !object.contains_key(name) {
                    return Err(format!("at {location}.{name}: required field is missing"));
                }
            }
            for (name, field_value) in object {
                if let Some(field_schema) = fields.get(name) {
                    validate_schema_value(
                        field_value,
                        field_schema,
                        &format!("{location}.{name}"),
                    )?;
                } else if !additional {
                    return Err(format!("at {location}.{name}: unknown field"));
                }
            }
        }
        ValueSchemaKind::Array { items, min, max } => {
            let entries = value
                .as_array()
                .ok_or_else(|| format!("at {location}: expected array"))?;
            for (index, entry) in entries.iter().enumerate() {
                validate_schema_value(entry, items, &format!("{location}[{index}]"))?;
            }
            validate_length(entries.len(), *min, *max, location)?;
        }
    }
    Ok(())
}

fn validate_number(
    value: &Value,
    min: Option<f64>,
    max: Option<f64>,
    location: &str,
) -> Result<(), String> {
    let number = value
        .as_f64()
        .ok_or_else(|| format!("at {location}: expected number"))?;
    if min.is_some_and(|bound| number < bound) {
        return Err(format!("at {location}: value is below minimum"));
    }
    if max.is_some_and(|bound| number > bound) {
        return Err(format!("at {location}: value is above maximum"));
    }
    Ok(())
}

fn validate_length(
    length: usize,
    min: Option<u64>,
    max: Option<u64>,
    location: &str,
) -> Result<(), String> {
    if min.is_some_and(|bound| (length as u64) < bound) {
        return Err(format!("at {location}: length is below minimum"));
    }
    if max.is_some_and(|bound| (length as u64) > bound) {
        return Err(format!("at {location}: length is above maximum"));
    }
    Ok(())
}

fn validate_dataset_schema(value: &Value) -> Result<(), String> {
    DatasetSchema::iter_errors(value)
        .next()
        .map_or(Ok(()), |error| Err(error.to_string()))
}

#[derive(Clone)]
enum Check {
    Call(CallSpec),
    Sequence(SequenceSpec),
}

fn flatten_dataset_with_fingerprints(
    dataset: &Dataset,
    require_fingerprints: bool,
) -> Result<(Vec<ExecutionRequest>, Vec<Check>), String> {
    let mut requests = Vec::new();
    let mut checks = Vec::new();
    let mut case_ids = std::collections::HashSet::new();
    for case in &dataset.cases {
        let case_id = match case {
            CaseSpec::Call(call) => &call.id,
            CaseSpec::Sequence(sequence) => &sequence.id,
        };
        if case_id.trim().is_empty() || !case_ids.insert(case_id.clone()) {
            return Err(format!(
                "case ID must be non-empty and unique: {:?}",
                case_id
            ));
        }
        match case {
            CaseSpec::Call(call) => {
                if require_fingerprints {
                    validate_fingerprint(
                        &call.coverage_fingerprint,
                        &call.coverage_profiles,
                        "case",
                    )?;
                }
                validate_fixture(&call.fixture)?;
                requests.push(ExecutionRequest {
                    key: ExecutionKey {
                        case_id: call.id.clone(),
                        step_id: None,
                        dataset_id: None,
                    },
                    interface_id: call.interface_id.clone(),
                    input: call.input.clone(),
                    fixture: None,
                    case_fixture: call.fixture.clone(),
                    parallel: false,
                });
                checks.push(Check::Call(call.clone()));
            }
            CaseSpec::Sequence(sequence) => {
                if sequence.steps.is_empty() {
                    return Err(format!(
                        "sequence {} must include at least one step",
                        sequence.id
                    ));
                }
                let mut step_ids = std::collections::HashSet::new();
                validate_fixture(&sequence.fixture)?;
                for step in &sequence.steps {
                    if step.id.trim().is_empty() || !step_ids.insert(step.id.clone()) {
                        return Err(format!(
                            "step ID must be non-empty and unique in case {}: {:?}",
                            sequence.id, step.id
                        ));
                    }
                    if require_fingerprints {
                        validate_fingerprint(
                            &step.coverage_fingerprint,
                            &step.coverage_profiles,
                            "step",
                        )?;
                    }
                    validate_fixture(&step.fixture)?;
                    requests.push(ExecutionRequest {
                        key: ExecutionKey {
                            case_id: sequence.id.clone(),
                            step_id: Some(step.id.clone()),
                            dataset_id: None,
                        },
                        interface_id: step.interface_id.clone(),
                        input: step.input.clone(),
                        fixture: step.fixture.clone(),
                        case_fixture: sequence.fixture.clone(),
                        parallel: step.parallel,
                    });
                }
                checks.push(Check::Sequence(sequence.clone()));
            }
        }
    }
    if requests.is_empty() {
        return Err("dataset must include at least one case or step".into());
    }
    Ok((requests, checks))
}

fn validate_fixture(fixture: &Option<String>) -> Result<(), String> {
    if fixture
        .as_deref()
        .is_some_and(|value| value.trim().is_empty())
    {
        return Err("fixture must be a non-empty fixture ID when provided".into());
    }
    Ok(())
}

fn validate_interface_calls(
    dataset: &Dataset,
    interfaces: &std::collections::BTreeMap<String, Value>,
) -> Result<(), String> {
    let mut ids = std::collections::HashSet::new();
    for schema in interfaces.values() {
        let interface = &schema["interface"];
        if let Some(functions) = interface["functions"].as_object() {
            ids.extend(functions.keys().cloned());
        }
        if let Some(classes) = interface["classes"].as_object() {
            for (class_name, class) in classes {
                ids.insert(format!("{class_name}.constructor"));
                if let Some(properties) = class["properties"].as_object() {
                    for name in properties.keys() {
                        ids.insert(format!("{class_name}.{name}"));
                    }
                }
                if let Some(methods) = class["methods"].as_object() {
                    for name in methods.keys() {
                        ids.insert(format!("{class_name}.{name}"));
                    }
                }
            }
        }
    }
    let requests = match &dataset.cases {
        cases => cases
            .iter()
            .flat_map(|case| match case {
                CaseSpec::Call(call) => vec![call.interface_id.as_str()],
                CaseSpec::Sequence(sequence) => sequence
                    .steps
                    .iter()
                    .map(|step| step.interface_id.as_str())
                    .collect(),
            })
            .collect::<Vec<_>>(),
    };
    for interface_id in requests {
        if interface_id.trim().is_empty() || !ids.contains(interface_id) {
            return Err(format!(
                "dataset call references unknown interface_id: {interface_id:?}"
            ));
        }
    }
    Ok(())
}

// dataset-coverage-exclude: runtime profile validation occurs only after sidecar injection and is exercised by CLI contract dataset cases
fn validate_fingerprint(
    legacy: &Option<String>,
    profiles: &Value,
    scope: &str,
) -> Result<(), String> {
    if legacy.is_none() && profiles.as_object().map_or(true, serde_json::Map::is_empty) {
        return Err(format!(
            "coverage_fingerprint or coverage_profiles on {scope} is required"
        ));
    }
    if let Some(value) = legacy.as_deref() {
        validate_fingerprint_value(value, scope)?;
    }
    let Some(profiles) = profiles.as_object() else {
        return Err(format!("coverage_profiles on {scope} must be an object")); // dataset-coverage-exclude-line: profile maps are objects by dataset schema
    };
    for (profile, baseline) in profiles {
        if profile.trim().is_empty() {
            return Err(format!(
                "coverage_profiles on {scope} must use non-empty profile names"
            ));
        }
        let parsed = parse_coverage_profile(baseline).ok_or_else(|| {
            // dataset-coverage-exclude-line: profile shape is rejected by the dataset JSON schema
            // dataset-coverage-exclude-line
            format!("coverage_profiles[{profile:?}] on {scope} has invalid profile data")
            // dataset-coverage-exclude-line: profile shape is rejected by the dataset JSON schema
            // dataset-coverage-exclude-line: invalid profile shapes are rejected by the dataset JSON schema
        })?; // dataset-coverage-exclude-line
        if let Some(fingerprint) = parsed.fingerprint.as_deref() {
            validate_fingerprint_value(fingerprint, scope)?;
        }
        let mut paths = std::collections::HashSet::new();
        for file in parsed.files.as_deref().unwrap_or_default() {
            validate_package_path(&file.path)?;
            if !paths.insert(file.path.clone()) {
                return Err(format!(
                    "coverage_profiles[{profile:?}] on {scope} has duplicate file path {:?}",
                    file.path
                ));
            }
            if file.lines.windows(2).any(|pair| pair[0] >= pair[1]) {
                return Err(format!(
                    "coverage_profiles[{profile:?}] on {scope} must have sorted unique line numbers"
                ));
            }
        }
    }
    Ok(())
}

fn validate_fingerprint_value(value: &str, scope: &str) -> Result<(), String> {
    // DatasetSchema validates the 32-character hexadecimal shape before a
    // Dataset can reach this private execution path. Keep this semantic check
    // here because a syntactically valid all-zero digest still means no lines.
    if value.bytes().all(|byte| byte == b'0') {
        return Err(format!(
            "coverage_fingerprint on {scope} cannot represent zero coverage"
        ));
    }
    Ok(())
}

fn index_results(
    results: Vec<AdapterResult>,
) -> Result<std::collections::HashMap<ExecutionKey, AdapterResult>, String> {
    let mut indexed = std::collections::HashMap::new();
    for result in results {
        if indexed.insert(result.key.clone(), result).is_some() {
            return Err("adapter returned duplicate result keys".into());
        }
    }
    Ok(indexed)
}

fn verify_dataset(
    manifest: &Manifest,
    checks: Vec<Check>,
    mut outputs: std::collections::HashMap<ExecutionKey, AdapterResult>,
    coverage_scopes: &std::collections::HashMap<ExecutionKey, CoverageFingerprint>,
    fingerprint_source_lines: &std::collections::HashMap<
        String,
        std::collections::BTreeMap<u32, String>,
    >,
    coverage_profile: &str,
    coverage_fingerprints: bool,
    compare_fingerprints: bool,
) -> Result<Vec<ContractResult>, String> {
    let mut cases = Vec::new();
    for check in checks {
        match check {
            Check::Call(case) => {
                let key = ExecutionKey {
                    case_id: case.id.clone(),
                    step_id: None,
                    dataset_id: None,
                };
                let result = outputs
                    .remove(&key)
                    .ok_or_else(|| format!("adapter omitted result for {}", case.id))?;
                let (passed, matched_by, error) =
                    evaluate_result(&result, case.expected.as_ref(), case.predicate.as_deref());
                let (coverage, coverage_error) = if coverage_fingerprints {
                    coverage_for_key(
                        coverage_scopes,
                        &key,
                        case.coverage_fingerprint.as_deref(),
                        &case.coverage_profiles,
                        coverage_profile,
                        compare_fingerprints,
                    )
                } else {
                    (None, None)
                };
                let coverage_error =
                    coverage_error.map(|error| format!("{}/{}: {error}", manifest.name, case.id));
                let passed = passed && coverage_error.is_none();
                cases.push(ContractResult {
                    contract: manifest.name.clone(),
                    case_id: case.id,
                    output: displayed_result(&result),
                    passed,
                    matched_by: if passed { matched_by } else { None },
                    error: error.or(coverage_error),
                    steps: vec![],
                    coverage,
                    dataset_path: PathBuf::new(),
                });
            }
            Check::Sequence(case) => {
                let mut step_results = Vec::new();
                let mut steps_passed = true;
                let mut first_error = None;
                let mut case_coverage_files = Vec::new();
                for step in &case.steps {
                    let key = ExecutionKey {
                        case_id: case.id.clone(),
                        step_id: Some(step.id.clone()),
                        dataset_id: None,
                    };
                    let result = outputs.remove(&key).ok_or_else(|| {
                        format!("adapter omitted result for {}/{}", case.id, step.id)
                    })?;
                    let (passed, matched_by, error) =
                        evaluate_result(&result, step.expected.as_ref(), step.predicate.as_deref());
                    let (coverage, coverage_error) = if coverage_fingerprints {
                        coverage_for_key(
                            coverage_scopes,
                            &key,
                            step.coverage_fingerprint.as_deref(),
                            &step.coverage_profiles,
                            coverage_profile,
                            compare_fingerprints,
                        )
                    } else {
                        (None, None)
                    };
                    if let Some(observed) = &coverage {
                        case_coverage_files.extend(observed.files.clone());
                    }
                    let step_passed = passed && coverage_error.is_none();
                    steps_passed &= step_passed;
                    if first_error.is_none() {
                        first_error = error.clone().or(coverage_error.clone()).map(|message| {
                            format!("{}/{} step {}: {message}", manifest.name, case.id, step.id)
                        });
                    }
                    step_results.push(StepResult {
                        id: step.id.clone(),
                        output: displayed_result(&result),
                        passed: step_passed,
                        matched_by: if step_passed { matched_by } else { None },
                        error: error.or(coverage_error),
                        coverage,
                    });
                }
                let case_coverage = coverage_for_files(
                    case_coverage_files,
                    fingerprint_source_lines,
                    coverage_profile,
                );
                cases.push(ContractResult {
                    contract: manifest.name.clone(),
                    case_id: case.id,
                    output: None,
                    passed: steps_passed,
                    matched_by: None,
                    error: first_error,
                    steps: step_results,
                    coverage: case_coverage,
                    dataset_path: PathBuf::new(),
                });
            }
        }
    }
    if !outputs.is_empty() {
        return Err("adapter returned results that were not requested".into());
    }
    Ok(cases)
}

fn evaluate_result(
    result: &AdapterResult,
    expected: Option<&Value>,
    predicate: Option<&str>,
) -> (bool, Option<String>, Option<String>) {
    let Some(output) = displayed_result(result) else {
        return (
            false,
            None,
            Some("adapter returned neither output nor error".into()),
        );
    };
    match match_output(&output, expected, predicate) {
        Ok(MatchKind::Expected) => (true, Some("expected".into()), None),
        Ok(MatchKind::ExpectedAndPredicate) => (true, Some("expected+predicate".into()), None),
        Ok(MatchKind::Predicate) => (true, Some("predicate".into()), None),
        Err(error) => (false, None, Some(error)),
    }
}

fn safe_report_directory_name(name: &str) -> String {
    let mut encoded = String::from("contract-");
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_') {
            encoded.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(encoded, "~{byte:02x}");
        }
    }
    encoded
}

fn displayed_result(result: &AdapterResult) -> Option<Value> {
    result
        .output
        .clone()
        .or_else(|| result.error.as_ref().map(|error| json!({"error": error})))
}

/// Contract-local JSON batch envelope. Paths remain relative to that contract.
pub fn batch_input(manifest: &ManifestPlan, requests: &[ExecutionRequest]) -> Value {
    batch_input_with_fingerprints(manifest, requests, true)
}

/// Build the language-adapter request. Disabling per-entry fingerprints does
/// not disable aggregate dataset coverage collection.
pub fn batch_input_with_fingerprints(
    manifest: &ManifestPlan,
    requests: &[ExecutionRequest],
    coverage_fingerprints: bool,
) -> Value {
    let mut input = json!({
        "contract": manifest.manifest.name,
        "package": ".",
        "supplemental_tests": manifest.manifest.supplemental_tests,
        "coverage_sources": manifest.manifest.coverage_sources,
        "interfaces": manifest.interfaces,
        "requests": requests,
    });
    if !coverage_fingerprints {
        input["coverage_fingerprints"] = Value::Bool(false);
    }
    input
}

#[cfg(test)]
#[path = "../tests/support/unit_tests.rs"]
mod tests;
