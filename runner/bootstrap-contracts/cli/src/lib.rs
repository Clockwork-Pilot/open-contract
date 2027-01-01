use runner_batch::{
    apply_isolation_path_options, has_open_contract_filename,
    load_contract_manifest_plan, run_contract_tree_with_options_and_isolation_paths,
    show_isolation_plan_with_path_options, AdapterBatch, BatchAdapter, BatchReport, ContractBatch,
    FingerprintMode, IsolationPathOptions, ManifestBatchAdapter,
};
use runner_errors::ContractError;
use runner_isolation::{auto_backend, Backend, StagedTree};
use runner_manifest::{resolve_filesystem_path, resolve_nested_manifest_path, ManifestPlan};
use serde_json::{json, Value};
use std::fs;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

struct ProgressManifestBatchAdapter;

impl BatchAdapter for ProgressManifestBatchAdapter {
    fn contract_started(&self, contract: &str) {
        eprintln!("Checking contract {contract}...");
    }

    fn execute_tree(
        &self,
        tree: &StagedTree,
        backend: Backend,
        batches: &[ContractBatch],
    ) -> Result<Vec<AdapterBatch>, String> {
        ManifestBatchAdapter.execute_tree(tree, backend, batches)
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct CliOutput {
    pub exit_code: u8,
    pub stdout: String,
    pub stderr: String,
}

/// Execute the Open Contract Rust CLI with argument strings excluding argv[0].
/// The binary and bootstrap dataset both call this public entry point.
pub fn execute(arguments: &[String]) -> CliOutput {
    let mut stdout = String::new();
    match run(arguments.iter().cloned(), &mut stdout) {
        Ok(()) => CliOutput {
            exit_code: 0,
            stdout,
            stderr: String::new(),
        },
        Err(error) => CliOutput {
            exit_code: error.exit_code(),
            stdout,
            stderr: format!("contract-runner: {error}\n"),
        },
    }
}

fn run(mut args: impl Iterator<Item = String>, stdout: &mut String) -> Result<(), ContractError> {
    let subcommand = args.next();
    if subcommand.as_deref() == Some("show-isolation-plan") {
        stdout.push_str(&show_plan(args)?);
        return Ok(());
    }
    if subcommand.as_deref() == Some("show-interface-map") {
        stdout.push_str(&show_interface_map(args)?);
        return Ok(());
    }
    if subcommand.as_deref() != Some("run-manifest") {
        return Err((2, "usage: contract-runner run-manifest <manifest-path> [--output <path>] [--isolation <auto|tempdir|none|bwrap|landlock>] [--isolation-runtime <path>] [--isolation-read-path <path>] [--isolation-write-path <path>] [--isolation-ignore-missing-paths] [--coverage-report <path>] [--coverage-html <directory>] [--disable-fingerprints|--update-fingerprints] [--no-nested-contracts] | show-isolation-plan <manifest-path> [--format <text|json>] [--isolation <auto|tempdir|none|bwrap|landlock>] [--isolation-runtime <path>] [--isolation-read-path <path>] [--isolation-write-path <path>] [--isolation-ignore-missing-paths] | show-interface-map <manifest-path> [--format <tree|class>] [--output <path>]".into()).into());
    }
    let manifest = PathBuf::from(args.next().ok_or((2, "missing manifest path".into()))?);
    if !has_open_contract_filename(&manifest) {
        return Err((
            2,
            "run-manifest manifest filename must contain a dot-delimited open-contract segment before .yaml or .yml".into(),
        )
            .into());
    }
    let mut backend = None;
    let mut isolation_runtime = None;
    let mut coverage_report = PathBuf::from(".coverage/latest.json");
    let mut coverage_html = None;
    let mut disable_fingerprints = false;
    let mut update_fingerprints = false;
    let mut include_nested_contracts = true;
    let mut isolation_paths = IsolationPathOptions::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--isolation" => {
                backend = Some(parse_isolation_choice(
                    &args.next().ok_or((2, "missing isolation backend".into()))?,
                )?)
            }
            "--coverage-report" => {
                coverage_report = PathBuf::from(
                    args.next()
                        .ok_or((2, "missing coverage report path".into()))?,
                );
            }
            "--coverage-html" => {
                coverage_html = Some(PathBuf::from(
                    args.next()
                        .ok_or((2, "missing HTML coverage directory".into()))?,
                ));
            }
            "--isolation-runtime" => {
                isolation_runtime = Some(PathBuf::from(
                    args.next()
                        .ok_or((2, "missing isolation runtime path".into()))?,
                ));
            }
            "--isolation-read-path" => isolation_paths.read.push(
                args.next()
                    .ok_or((2, "missing isolation read path".into()))?,
            ),
            "--isolation-write-path" => isolation_paths.write.push(
                args.next()
                    .ok_or((2, "missing isolation write path".into()))?,
            ),
            "--isolation-ignore-missing-paths" => isolation_paths.ignore_missing = true,
            "--disable-fingerprints" => disable_fingerprints = true,
            "--update-fingerprints" => update_fingerprints = true,
            "--no-nested-contracts" => include_nested_contracts = false,
            other => return Err((2, format!("unknown argument: {other}")).into()),
        }
    }
    if disable_fingerprints && update_fingerprints {
        return Err((
            2,
            "--update-fingerprints cannot be combined with --disable-fingerprints".into(),
        )
            .into());
    }
    let choice = match backend {
        Some(backend) => backend,
        None => isolation_from_environment()?.unwrap_or(IsolationChoice::Auto),
    };
    let (backend, auto_attempts) = resolve_isolation_choice(choice, &mut isolation_runtime);
    write_auto_selection(stdout, backend, auto_attempts.as_deref());
    let environment_disables_fingerprints = fingerprints_disabled_by_environment()?;
    if update_fingerprints && environment_disables_fingerprints {
        return Err((
            2,
            "--update-fingerprints cannot be used when OPEN_CONTRACT_DISABLE_FINGERPRINTS=1".into(),
        )
            .into());
    }
    let fingerprint_mode = if update_fingerprints {
        FingerprintMode::Update
    } else if disable_fingerprints || environment_disables_fingerprints {
        FingerprintMode::Disabled
    } else {
        FingerprintMode::Check
    };
    let coverage_fingerprints = fingerprint_mode != FingerprintMode::Disabled;
    if matches!(backend, Backend::None | Backend::TempDir) && isolation_runtime.is_some() {
        let isolation_name = if backend == Backend::TempDir {
            "tempdir"
        } else {
            "none"
        };
        return Err((
            2,
            format!(
                "--isolation-runtime cannot be used with --isolation {}",
                isolation_name
            ),
        )
            .into());
    }
    let coverage_html_output = coverage_html.clone();
    let coverage_html = coverage_html
        .map(|directory| {
            fs::create_dir_all(&directory).map_err(|error| {
                ContractError::from((
                    2,
                    format!(
                        "cannot create coverage HTML directory {}: {error}",
                        directory.display()
                    ),
                ))
            })?;
            // Keep a relative path if the process cannot resolve its working directory;
            // isolation rejects it with an explicit absolute-path error before execution.
            let working_directory = std::env::current_dir().unwrap_or_default();
            Ok::<PathBuf, ContractError>(working_directory.join(directory))
        })
        .transpose()?;
    let report = run_contract_tree_with_options_and_isolation_paths(
        manifest,
        backend,
        isolation_runtime,
        fingerprint_mode,
        include_nested_contracts,
        coverage_html.as_deref(),
        isolation_paths,
        &ProgressManifestBatchAdapter,
    )
    .map_err(|error| ContractError::from((2, error)).context("contract execution"))?;
    write_adapter_coverage_reports(&coverage_report, &report)?;
    if let Some(directory) = &coverage_html_output {
        for contract in &report.coverage {
            stdout.push_str(&format!(
                "Coverage HTML report for {}: {}/index.html\n",
                contract.contract,
                directory
                    .join(safe_report_directory_name(&contract.contract))
                    .display()
            ));
        }
        let html_seconds = report
            .coverage
            .iter()
            .filter_map(|contract| contract.coverage_html_seconds)
            .sum::<f64>();
        stdout.push_str(&format!("Adapter HTML generation: {html_seconds:.3}s\n"));
    }
    if update_fingerprints
        && report_passed(&report) == report_total(&report)
        && report_coverage_complete(&report, coverage_fingerprints)
    {
        let updates = update_dataset_fingerprints(&report)?;
        stdout.push_str(&updates);
    } else if update_fingerprints {
        stdout.push_str(
            "Fingerprints were not updated because dataset cases or coverage requirements failed\n",
        );
    }
    if !coverage_fingerprints {
        stdout.push_str("Coverage fingerprints: disabled\n");
    }
    stdout.push_str(&concise_summary(&report));
    stdout.push_str(&format!("Coverage report: {}\n", coverage_report.display()));
    if report_passed(&report) != report_total(&report) {
        return Err((
            1,
            format!(
                "{}/{} dataset cases passed across {} contract(s)",
                report_passed(&report),
                report_total(&report),
                report.coverage.len()
            ),
        )
            .into());
    }
    if !report_coverage_complete(&report, coverage_fingerprints) {
        return Err((
            1,
            "coverage requirements not met; see adapter coverage report".into(),
        )
            .into());
    }
    Ok(())
}

fn show_interface_map(mut args: impl Iterator<Item = String>) -> Result<String, ContractError> {
    let manifest = PathBuf::from(args.next().ok_or((2, "missing manifest path".into()))?);
    let mut format = None;
    let mut output_path = None;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--format" => {
                format = Some(args.next().ok_or((2, "missing diagram format".into()))?);
            }
            "--output" => {
                output_path = Some(PathBuf::from(
                    args.next().ok_or((2, "missing output path".into()))?,
                ));
            }
            other => return Err((2, format!("unknown argument: {other}")).into()),
        }
    }
    let format = format.ok_or((2, "missing --format <tree|class>".into()))?;
    if !matches!(format.as_str(), "tree" | "class") {
        return Err((
            2,
            format!("invalid diagram format {format:?}; expected tree or class"),
        )
            .into());
    }

    let root = ManifestPlan::load(&manifest)
        .map_err(|error| ContractError::from((2, error)).context("interface map"))?;
    let (contracts, edges) = collect_interface_contracts(root)
        .map_err(|error| ContractError::from((2, error)).context("interface map"))?;
    let diagram = if format == "tree" {
        render_contract_tree(&contracts, &edges)
    } else {
        render_contract_classes(&contracts, &edges)
    };

    if let Some(path) = output_path {
        fs::write(&path, diagram).map_err(|error| {
            ContractError::from((
                2,
                format!("cannot write interface diagram {}: {error}", path.display()),
            ))
        })?;
        Ok(format!(
            "Wrote {format} interface diagram to {}\n",
            path.display()
        ))
    } else {
        Ok(diagram)
    }
}

fn collect_interface_contracts(
    root: ManifestPlan,
) -> Result<(Vec<ManifestPlan>, Vec<(usize, usize)>), String> {
    fn visit(
        plan: ManifestPlan,
        stack: &mut Vec<PathBuf>,
        indexes: &mut std::collections::HashMap<PathBuf, usize>,
        contracts: &mut Vec<ManifestPlan>,
        edges: &mut Vec<(usize, usize)>,
    ) -> Result<usize, String> {
        if stack.contains(&plan.manifest_path) {
            return Err(format!(
                "nested contract cycle detected: {}",
                plan.manifest.name
            ));
        }
        if let Some(index) = indexes.get(&plan.manifest_path) {
            return Ok(*index);
        }
        let index = contracts.len();
        indexes.insert(plan.manifest_path.clone(), index);
        stack.push(plan.manifest_path.clone());
        contracts.push(plan.clone());
        for nested in &plan.manifest.nested_contracts {
            let path = resolve_nested_manifest_path(&plan.package_root, nested)?; // dataset-coverage-exclude: the root manifest planner already validates every nested path; only a concurrent filesystem change can fail this recheck
            let child = ManifestPlan::load(&path)?;
            let child_index = visit(child, stack, indexes, contracts, edges)?;
            if !edges.contains(&(index, child_index)) {
                edges.push((index, child_index));
            }
        }
        stack.pop();
        Ok(index)
    }

    let mut contracts = Vec::new();
    let mut edges = Vec::new();
    visit(
        root,
        &mut Vec::new(),
        &mut std::collections::HashMap::new(),
        &mut contracts,
        &mut edges,
    )?;
    Ok((contracts, edges))
}

fn render_contract_tree(contracts: &[ManifestPlan], edges: &[(usize, usize)]) -> String {
    let mut output = String::from("flowchart TD\n");
    for (index, contract) in contracts.iter().enumerate() {
        output.push_str(&format!(
            "  C{index}[\"{}\"]\n",
            escape_mermaid_label(&contract.manifest.name)
        ));
    }
    let mut ordered_edges = edges.to_vec();
    ordered_edges.sort_by_key(|(parent, child)| (*parent, *child));
    for (parent, child) in &ordered_edges {
        output.push_str(&format!("  C{parent} --> C{child}\n"));
    }
    output
}

fn render_contract_classes(contracts: &[ManifestPlan], edges: &[(usize, usize)]) -> String {
    let mut output = String::from("classDiagram\n");
    let interfaces = contracts
        .iter()
        .map(|contract| {
            contract
                .interfaces
                .values()
                .filter_map(|value| value.get("interface"))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    let canonical_names = contracts
        .iter()
        .zip(&interfaces)
        .map(|(contract, interfaces)| {
            let function_class = interfaces.iter().any(|interface| {
                interface
                    .get("functions")
                    .and_then(Value::as_object)
                    .is_some_and(|functions| !functions.is_empty())
            });
            if function_class {
                pascal_case(&contract.manifest.name)
            } else {
                interfaces
                    .iter()
                    .filter_map(|interface| interface.get("classes").and_then(Value::as_object))
                    .flat_map(|classes| classes.keys())
                    .next()
                    .cloned()
                    .unwrap_or_else(|| pascal_case(&contract.manifest.name))
            }
        })
        .collect::<Vec<_>>();

    for (index, (contract, interfaces)) in contracts.iter().zip(&interfaces).enumerate() {
        let mut rendered_class = false;
        let has_functions = interfaces.iter().any(|interface| {
            interface
                .get("functions")
                .and_then(Value::as_object)
                .map_or(false, |functions| !functions.is_empty())
        });
        if has_functions {
            let function_class = pascal_case(&contract.manifest.name);
            output.push_str(&format!("  class {function_class} {{\n"));
            for interface in interfaces {
                if let Some(functions) = interface.get("functions").and_then(Value::as_object) {
                    for (name, signature) in functions {
                        output.push_str(&format!("    +{}\n", render_function(name, signature)));
                    }
                }
            }
            output.push_str("  }\n");
            rendered_class = true;
        }
        for interface in interfaces {
            if let Some(classes) = interface.get("classes").and_then(Value::as_object) {
                for (name, class) in classes {
                    output.push_str(&format!("  class {name} {{\n"));
                    render_interface_class_members(&mut output, name, class);
                    output.push_str("  }\n");
                    rendered_class = true;
                }
            }
        }
        if !rendered_class {
            let class_name = &canonical_names[index];
            output.push_str(&format!("  class {class_name} {{\n"));
            output.push_str("    <<no interface declared>>\n");
            output.push_str("  }\n");
            output.push_str(&format!(
                "  note for {class_name} \"{}\"\n",
                escape_mermaid_label(&contract.manifest.name)
            ));
        }
    }
    let mut ordered_edges = edges.to_vec();
    ordered_edges.sort_by_key(|(parent, child)| (*parent, *child));
    for (parent, child) in &ordered_edges {
        output.push_str(&format!(
            "  {} ..> {} : nests\n",
            canonical_names[*parent], canonical_names[*child]
        ));
    }
    output
}

fn render_interface_class_members(output: &mut String, name: &str, class: &Value) {
    // dataset-coverage-exclude: public-interface.v1 requires class constructors with a parameters object; invalid declarations fail during manifest loading
    if let Some(parameters) = class
        .get("constructor")
        .and_then(|constructor| constructor.get("parameters"))
    {
        output.push_str(&format!("    +{name}({})\n", render_parameters(parameters)));
    } // dataset-coverage-exclude-line
    if let Some(properties) = class.get("properties").and_then(Value::as_object) {
        for (property, declaration) in properties {
            let property_type = declaration
                .get("type")
                .map(render_interface_type)
                .unwrap_or_else(|| "any".into()); // dataset-coverage-exclude: public-interface.v1 requires a type for every class property; invalid declarations fail during manifest loading; dataset-coverage-exclude-line
            let readonly = declaration
                .get("readonly")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let qualifier = if readonly { " {readonly}" } else { "" };
            output.push_str(&format!("    +{property}: {property_type}{qualifier}\n"));
        }
    }
    if let Some(methods) = class.get("methods").and_then(Value::as_object) {
        for (method, signature) in methods {
            output.push_str(&format!("    +{}\n", render_function(method, signature)));
        }
    }
}

fn pascal_case(value: &str) -> String {
    value
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|part| !part.is_empty())
        .map(|part| {
            if part.eq_ignore_ascii_case("openapi") {
                return "OpenApi".into();
            }
            let mut characters = part.chars();
            characters
                .next()
                .map(|first| first.to_ascii_uppercase().to_string() + characters.as_str())
                .unwrap_or_default()
        })
        .collect()
}

fn render_function(name: &str, signature: &Value) -> String {
    let parameters = signature
        .get("parameters")
        .map(render_parameters)
        .unwrap_or_default();
    let returns = signature
        .get("returns")
        .map(render_interface_type)
        .unwrap_or_else(|| "any".into()); // dataset-coverage-exclude: public-interface.v1 requires returns on every declared function; malformed interfaces fail during manifest loading; dataset-coverage-exclude-line
    format!("{name}({parameters}) {returns}")
}

fn render_parameters(parameters: &Value) -> String {
    parameters
        .as_object()
        .map(|parameters| {
            parameters
                .iter()
                .map(|(name, value)| format!("{name}: {}", render_interface_type(value)))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

fn render_interface_type(value: &Value) -> String {
    match value {
        Value::String(name) => name.clone(),
        Value::Object(object) => match object.get("type").and_then(Value::as_str) {
            Some("array") => format!(
                "array<{}>",
                object
                    .get("items")
                    .map(render_interface_type)
                    .unwrap_or_else(|| "any".into())
            ),
            Some("object") => "object".into(),
            Some(name) => name.into(), // dataset-coverage-exclude: public-interface.v1 allows only array and object typed schemas; dataset-coverage-exclude-line
            None => "object".into(), // dataset-coverage-exclude: public-interface.v1 requires a type field on object schemas; dataset-coverage-exclude-line
        },
        _ => "any".into(), // dataset-coverage-exclude: public-interface.v1 restricts interface types to supported strings and typed objects; malformed interfaces fail during manifest loading; dataset-coverage-exclude-line
    }
}

fn escape_mermaid_label(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\n', " ")
}

fn show_plan(mut args: impl Iterator<Item = String>) -> Result<String, ContractError> {
    let manifest = PathBuf::from(args.next().ok_or((2, "missing manifest path".into()))?);
    let mut backend = None;
    let mut format = "text".to_owned();
    let mut isolation_runtime = None;
    let mut isolation_paths = IsolationPathOptions::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--format" => {
                format = args.next().ok_or((2, "missing isolation plan format".into()))?;
            }
            "--isolation" => {
                backend = Some(parse_isolation_choice(
                    &args.next().ok_or((2, "missing isolation backend".into()))?,
                )?);
            }
            "--isolation-runtime" => {
                isolation_runtime = Some(PathBuf::from(
                    args.next()
                        .ok_or((2, "missing isolation runtime path".into()))?,
                ));
            }
            "--isolation-read-path" => isolation_paths.read.push(
                args.next()
                    .ok_or((2, "missing isolation read path".into()))?,
            ),
            "--isolation-write-path" => isolation_paths.write.push(
                args.next()
                    .ok_or((2, "missing isolation write path".into()))?,
            ),
            "--isolation-ignore-missing-paths" => isolation_paths.ignore_missing = true,
            other => return Err((2, format!("unknown argument: {other}")).into()),
        }
    }
    if !matches!(format.as_str(), "text" | "json") {
        return Err((
            2,
            format!(
                "invalid isolation plan format {format:?}; expected text or json"
            ),
        )
            .into());
    }
    let choice = match backend {
        Some(backend) => backend,
        None => isolation_from_environment()?.unwrap_or(IsolationChoice::Auto),
    };
    let requested_backend = match choice {
        IsolationChoice::Auto => "auto".to_owned(),
        IsolationChoice::Explicit(backend) => backend_name(backend).to_owned(),
    };
    let (backend, auto_attempts) = resolve_isolation_choice(choice, &mut isolation_runtime);
    if matches!(backend, Backend::None | Backend::TempDir) && isolation_runtime.is_some() {
        let isolation_name = if backend == Backend::TempDir {
            "tempdir"
        } else {
            "none"
        };
        return Err((
            2,
            format!(
                "--isolation-runtime cannot be used with --isolation {}",
                isolation_name
            ),
        )
            .into());
    }
    if format == "json" {
        return show_isolation_plan_json(
            &manifest,
            &requested_backend,
            backend,
            isolation_runtime.as_deref(),
            isolation_paths,
        )
        .map_err(|error| ContractError::from((2, error)).context("isolation plan"));
    }
    let mut output = show_isolation_plan_with_path_options(
        manifest,
        backend,
        isolation_runtime,
        isolation_paths,
    )
    .map_err(|error| ContractError::from((2, error)).context("isolation plan"))?;
    write_auto_selection(&mut output, backend, auto_attempts.as_deref());
    Ok(output)
}

fn show_isolation_plan_json(
    manifest_path: &Path,
    requested_backend: &str,
    backend: Backend,
    isolation_runtime: Option<&Path>,
    path_options: IsolationPathOptions,
) -> Result<String, String> {
    let mut root = load_contract_manifest_plan(manifest_path, backend, isolation_runtime)?;
    let command_line_reads = path_options
        .read
        .iter()
        .filter_map(|path| resolve_filesystem_path(&root.package_root, path, false).ok())
        .collect::<Vec<_>>();
    let command_line_writes = path_options
        .write
        .iter()
        .filter_map(|path| resolve_filesystem_path(&root.package_root, path, false).ok())
        .collect::<Vec<_>>();
    apply_isolation_path_options(&mut root, &path_options)?;
    let (contracts, relationships) =
        collect_isolation_contracts(root, backend, isolation_runtime)?;
    let mut manifest = read_yaml_document(manifest_path, "contract manifest")?; // dataset-coverage-exclude-line: the manifest planner already loaded this path; only a concurrent file replacement can fail the reread
    let manifest_object = manifest
        .as_object_mut()
        .ok_or_else(|| "contract manifest must be a YAML object".to_owned())?; // dataset-coverage-exclude-line: the manifest planner already requires an object
    manifest_object.insert(
        "path".into(),
        Value::String(manifest_path.to_string_lossy().into_owned()),
    );

    let mut nested_isolations = Vec::new();
    let mut nested_reads_by_parent = vec![Vec::new(); contracts.len()];
    for (parent_index, child_index, filename) in &relationships {
        let parent = &contracts[*parent_index];
        let child = &contracts[*child_index];
        let nested_directory = Path::new(filename).parent().unwrap_or(Path::new(""));
        let mut contributed_reads = child
            .manifest
            .implementation
            .sources
            .iter()
            .map(|source| nested_directory.join(source).to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        if let Some(interfaces) = &child.manifest.implementation.interface {
            contributed_reads.extend(interfaces.iter().map(|interface| {
                nested_directory
                    .join(interface)
                    .to_string_lossy()
                    .into_owned()
            }));
        }
        nested_reads_by_parent[*parent_index].extend(contributed_reads.iter().cloned());
        nested_isolations.push(json!({
            "name": child.manifest.name,
            "parent_contract": parent.manifest.name,
            "filename": filename,
            "implementation": {
                "sources": child.manifest.implementation.sources,
                "interface": child.manifest.implementation.interface.clone().unwrap_or_default(),
            },
            "filesystem": {
                "read": contributed_reads,
                "write": [],
            },
        }));
    }

    let isolation_layer = match backend {
        Backend::Bubblewrap | Backend::Landlock => {
            let (path, bytes) = if let Some(path) = isolation_runtime {
                (
                    path.to_string_lossy().into_owned(),
                    fs::read(path).map_err(|error| {
                        format!(
                            "cannot read isolation runtime policy {}: {error}",
                            path.display()
                        )
                    })?,
                )
            } else {
                (
                    "runner/isolation-runtime.yaml".into(),
                    include_str!("../../../isolation-runtime.yaml")
                        .as_bytes()
                        .to_vec(),
                )
            };
            let sandbox_policy = read_sandbox_policy(&bytes, &path)?;
            Some(json!({
                "path": path,
                "sandbox_policy": sandbox_policy,
            }))
        }
        Backend::TempDir | Backend::None => None,
    };

    let mut language_runtime = Vec::new();
    let mut language_policies = vec![None; contracts.len()];
    for (index, contract) in contracts.iter().enumerate() {
        let Some(adapter_path) = contract.language_adapter.as_deref() else {
            continue;
        };
        let bytes = fs::read(adapter_path).map_err(|error| format!("cannot read language adapter policy {}: {error}", adapter_path.display()))?; // dataset-coverage-exclude-line: the manifest planner already loaded the adapter policy; only a concurrent file replacement can fail the reread
        let sandbox_policy = read_sandbox_policy(&bytes, &adapter_path.display().to_string())?;
        language_policies[index] = Some(sandbox_policy.clone());
        language_runtime.push(json!({
            "contract": contract.manifest.name,
            "path": contract.manifest.language_adapter,
            "sandbox_policy": sandbox_policy,
        }));
    }

    let mut effective_contracts = Vec::new();
    for (index, contract) in contracts.iter().enumerate() {
        let mut read_paths = contract
            .manifest
            .filesystem
            .read
            .iter()
            .map(|path| {
                let source = if command_line_reads.contains(&PathBuf::from(path)) {
                    "command-line"
                } else {
                    "contract-runtime"
                };
                json!({ "path": path, "source": source })
            })
            .collect::<Vec<_>>();
        read_paths.extend(nested_reads_by_parent[index].iter().map(|path| {
            json!({ "path": path, "source": "nested_isolations" })
        }));
        let mut write_paths = contract
            .manifest
            .filesystem
            .write
            .iter()
            .map(|path| {
                let source = if command_line_writes.contains(&PathBuf::from(path)) {
                    "command-line"
                } else {
                    "contract-runtime"
                };
                json!({ "path": path, "source": source })
            })
            .collect::<Vec<_>>();

        if let Some(layer) = &isolation_layer {
            let policy_path = layer["path"].clone();
            append_policy_paths(
                &mut read_paths,
                &layer["sandbox_policy"],
                "read",
                "isolation-runtime",
                &policy_path,
            );
            append_policy_paths(
                &mut write_paths,
                &layer["sandbox_policy"],
                "write",
                "isolation-runtime",
                &policy_path,
            );
        }
        if let Some(policy) = &language_policies[index] {
            let policy_path = contract
                .manifest
                .language_adapter
                .as_deref()
                .map(|path| Value::String(path.to_owned()))
                .unwrap_or(Value::Null);
            append_policy_paths(
                &mut read_paths,
                policy,
                "read",
                "language-runtime",
                &policy_path,
            );
            append_policy_paths(
                &mut write_paths,
                policy,
                "write",
                "language-runtime",
                &policy_path,
            );
        }
        effective_contracts.push(json!({
            "manifest": {
                "path": contract.manifest_path,
                "name": contract.manifest.name,
            },
            "filesystem": {
                "read": read_paths,
                "write": write_paths,
            },
        }));
    }

    let report = json!({
        "format_version": 1,
        "backend": {
            "requested": requested_backend,
            "selected": backend_name(backend),
        },
        "manifest": manifest,
        "policy_layers": {
            "contract-runtime": {
                "path": manifest_path.to_string_lossy(),
                "nested_isolations": nested_isolations,
            },
            "isolation-runtime": isolation_layer,
            "language-runtime": language_runtime,
        },
        "effective_isolation": {
            "contracts": effective_contracts,
        },
    });
    serde_json::to_string_pretty(&report)
        .map(|output| format!("{output}\n"))
        .map_err(|error| format!("cannot serialize isolation plan as JSON: {error}")) // dataset-coverage-exclude-line: serde_json::Value is always serializable
}

fn collect_isolation_contracts(
    root: ManifestPlan,
    backend: Backend,
    isolation_runtime: Option<&Path>,
) -> Result<(Vec<ManifestPlan>, Vec<(usize, usize, String)>), String> {
    fn visit(
        plan: ManifestPlan,
        backend: Backend,
        isolation_runtime: Option<&Path>,
        indexes: &mut HashMap<PathBuf, usize>,
        contracts: &mut Vec<ManifestPlan>,
        relationships: &mut Vec<(usize, usize, String)>,
    ) -> Result<usize, String> {
        if let Some(index) = indexes.get(&plan.manifest_path) {
            return Ok(*index);
        }
        let index = contracts.len();
        indexes.insert(plan.manifest_path.clone(), index);
        let nested_contracts = plan.manifest.nested_contracts.clone();
        contracts.push(plan.clone());
        for nested in nested_contracts {
            let nested_path = resolve_nested_manifest_path(&plan.package_root, &nested)?; // dataset-coverage-exclude-line: ManifestPlan::load already validates every nested path; only a concurrent filesystem change can fail this recheck
            let child = load_contract_manifest_plan(&nested_path, backend, isolation_runtime)?;
            let relationship_index = relationships.len();
            relationships.push((index, 0, nested));
            let child_index = visit(
                child,
                backend,
                isolation_runtime,
                indexes,
                contracts,
                relationships,
            )?;
            relationships[relationship_index].1 = child_index;
        }
        Ok(index)
    }

    let mut contracts = Vec::new();
    let mut relationships = Vec::new();
    visit(
        root,
        backend,
        isolation_runtime,
        &mut HashMap::new(),
        &mut contracts,
        &mut relationships,
    )?;
    Ok((contracts, relationships))
}

fn read_yaml_document(path: &Path, label: &str) -> Result<Value, String> {
    // dataset-coverage-exclude: the manifest was already parsed by load_contract_manifest_plan; only a concurrent file replacement can make this second read fail
    let bytes = fs::read(path).map_err(|error| { // dataset-coverage-exclude-line: the planner just read this manifest; only a concurrent file replacement can fail this reread
        format!("cannot read {label} {}: {error}", path.display())
    })?;
    // dataset-coverage-exclude: the same path was already validated as an Open Contract manifest; only a concurrent file replacement can make it invalid here
    serde_yaml::from_slice(&bytes) // dataset-coverage-exclude-line: the planner just validated this manifest; only a concurrent file replacement can invalidate this reread
        .map_err(|error| format!("invalid {label} {}: {error}", path.display()))
}

fn read_sandbox_policy(bytes: &[u8], source: &str) -> Result<Value, String> {
    serde_yaml::from_slice::<Value>(bytes)
        .map_err(|error| format!("invalid SandboxPolicy {source}: {error}"))
}

fn append_policy_paths(
    output: &mut Vec<Value>,
    policy: &Value,
    permission: &str,
    source: &str,
    policy_path: &Value,
) {
    if let Some(paths) = policy
        .get("filesystem")
        .and_then(|filesystem| filesystem.get(permission))
        .and_then(Value::as_array)
    {
        output.extend(paths.iter().filter_map(Value::as_str).map(|path| {
            json!({
                "path": path,
                "source": source,
                "policy": policy_path,
            })
        }));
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

fn write_auto_selection(output: &mut String, backend: Backend, attempts: Option<&[String]>) {
    let Some(attempts) = attempts else {
        output.push_str(&format!("Isolation mode: {}\n", backend_name(backend)));
        return;
    };
    output.push_str(&format!(
        "Isolation auto selected: {}\n",
        backend_name(backend)
    ));
    for attempt in attempts {
        output.push_str(&format!("  {attempt}\n"));
    }
}

/// Persist the normalized, versioned runner artifact and retain native adapter reports.
pub fn write_adapter_coverage_reports(
    path: &std::path::Path,
    report: &BatchReport,
) -> Result<(), ContractError> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent).map_err(|error| {
            (
                2,
                format!(
                    "cannot create coverage report directory {}: {error}",
                    parent.display()
                ),
            )
        })?;
    }
    let contracts = report
        .coverage
        .iter()
        .map(|record| {
            let union_coverage = coverage_totals_json(
                record.dataset_covered_lines,
                record.dataset_executable_lines,
                &record.line_coverage,
                &record.dataset_metrics,
                record
                    .dataset_metrics
                    .values()
                    .all(|metric| metric.threshold_met != Some(false)),
            );
            let aggregate_coverage = coverage_totals_json(
                record.combined_covered_lines,
                record.combined_executable_lines,
                &merge_coverage_files(&record.line_coverage, &record.additional_line_coverage),
                &record.aggregate_metrics,
                record.coverage_threshold_met,
            );
            let source_status = if record.missing_sources.is_empty() {
                "complete"
            } else {
                "missing"
            };
            let status = if record.missing_sources.is_empty()
                && record.coverage_threshold_met
                && record.additional_test_coverage["passed"] != false
            {
                "passed"
            } else {
                "failed"
            };
            json!({
                "contract": record.contract,
                "status": status,
                "minimum_coverage_percent": record.minimum_coverage_percent,
                "datasets": record.datasets,
                "sources": {
                    "status": source_status,
                    "declared": record.declared_sources,
                    "covered": record.covered_sources,
                    "missing": record.missing_sources,
                },
                "union": union_coverage,
                "aggregate": aggregate_coverage,
                "case_fingerprints": case_fingerprint_json(report, &record.contract),
                "coverage_entities": record.coverage_entities,
                "supplemental_tests": record.additional_test_coverage,
                "native_report": record.native_report,
            })
        })
        .collect::<Vec<Value>>();
    let artifact = json!({ "version": 1, "contracts": contracts });
    validate_coverage_report(&artifact)?;
    let contents = artifact.to_string();
    fs::write(path, contents).map_err(|error| {
        ContractError::from((
            2,
            format!("cannot write coverage report {}: {error}", path.display()),
        ))
    })
}

fn case_fingerprint_json(report: &BatchReport, contract: &str) -> Vec<Value> {
    let mut scopes = Vec::new();
    for result in report
        .results
        .iter()
        .filter(|result| result.contract == contract)
    {
        // A sequence has its own aggregate case scope in addition to the
        // individually fingerprinted steps. Keep both in the report so a
        // failing step does not erase the coverage gathered for the case.
        scopes.push(fingerprint_scope_json(
            &result.case_id,
            None,
            result.coverage.as_ref(),
        ));
        for step in &result.steps {
            scopes.push(fingerprint_scope_json(
                &result.case_id,
                Some(&step.id),
                step.coverage.as_ref(),
            ));
        }
    }
    scopes
}

fn fingerprint_scope_json(
    case_id: &str,
    step_id: Option<&str>,
    coverage: Option<&runner_batch::CoverageFingerprint>,
) -> Value {
    let (expected, observed, baseline_matches, status, files) = match coverage {
        Some(coverage) => {
            let observed = (!coverage.files.is_empty()).then_some(coverage.fingerprint.as_str());
            let status = match coverage.baseline_matches {
                Some(true) => "matched",
                Some(false) => "mismatch",
                None if observed.is_some() => "unbaselined",
                None => "unavailable",
            };
            (
                coverage.expected_fingerprint.as_deref(),
                observed,
                coverage.baseline_matches,
                status,
                coverage
                    .files
                    .iter()
                    .map(|file| json!({"path": file.path, "covered_lines": file.lines}))
                    .collect::<Vec<_>>(),
            )
        }
        None => (None, None, None, "unavailable", Vec::new()),
    };
    json!({
        "case_id": case_id,
        "step_id": step_id,
        "expected_fingerprint": expected,
        "observed_fingerprint": observed,
        "baseline_matches": baseline_matches,
        "status": status,
        "files": files,
    })
}

/// Validate a versioned coverage artifact before a consumer stores or processes it.
pub fn validate_coverage_report(report: &Value) -> Result<(), ContractError> {
    validate_coverage_report_with_schema(
        include_str!("../../../../schemas/coverage-report.v1.schema.json"),
        report,
    )
}

pub fn validate_coverage_report_with_schema(
    schema_json: &str,
    report: &Value,
) -> Result<(), ContractError> {
    let schema: Value = serde_json::from_str(schema_json).map_err(|error| {
        ContractError::from((
            2,
            format!("invalid embedded coverage report schema: {error}"),
        ))
    })?;
    let validator = jsonschema::validator_for(&schema).map_err(|error| {
        ContractError::from((
            2,
            format!("cannot compile embedded coverage report schema: {error}"),
        ))
    })?;
    validator.validate(report).map_err(|error| {
        ContractError::from((
            2,
            format!(
                "invalid coverage report at {}: {error}",
                error.instance_path()
            ),
        ))
    })
}

fn coverage_totals_json(
    covered: usize,
    executable: usize,
    files: &[runner_batch::CoverageLineFile],
    metrics: &std::collections::BTreeMap<String, runner_batch::CoverageMetricOutcome>,
    threshold_met: bool,
) -> Value {
    let percent = if executable == 0 {
        0.0
    } else {
        covered as f64 * 100.0 / executable as f64
    };
    let mut value = json!({
        "covered_lines": covered,
        "executable_lines": executable,
        "percent": percent,
        "metrics": metrics,
        "files": files.iter().map(|file| coverage_file_json(file)).collect::<Vec<_>>(),
    });
    value["threshold_met"] = json!(threshold_met);
    value
}

fn coverage_file_json(file: &runner_batch::CoverageLineFile) -> Value {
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
}

fn merge_coverage_files(
    dataset: &[runner_batch::CoverageLineFile],
    supplemental: &[runner_batch::CoverageLineFile],
) -> Vec<runner_batch::CoverageLineFile> {
    let mut files = std::collections::BTreeMap::<
        String,
        (
            std::collections::BTreeSet<u32>,
            std::collections::BTreeSet<u32>,
        ),
    >::new();
    for file in dataset.iter().chain(supplemental) {
        let (executable, covered) = files.entry(file.path.clone()).or_default();
        executable.extend(file.executable_lines.iter().copied());
        covered.extend(file.covered_lines.iter().copied());
    }
    files
        .into_iter()
        .map(
            |(path, (executable, covered))| runner_batch::CoverageLineFile {
                path,
                executable_lines: executable.into_iter().collect(),
                covered_lines: covered.into_iter().collect(),
            },
        )
        .collect()
}

fn update_dataset_fingerprints(report: &BatchReport) -> Result<String, ContractError> {
    let mut output = String::new();
    for coverage in &report.coverage {
        for dataset_path in &coverage.dataset_paths {
            let mut pins = Vec::new();
            for result in report.results.iter().filter(|result| {
                result.contract == coverage.contract && result.dataset_path == *dataset_path
            }) {
                if result.steps.is_empty() {
                    pins.extend(result.coverage.as_ref().map(|fingerprint| {
                        (
                            result.case_id.as_str(),
                            None,
                            fingerprint.fingerprint.as_str(),
                            fingerprint.files.clone(),
                        )
                    }));
                }
                pins.extend(result.steps.iter().filter_map(|step| {
                    step.coverage.as_ref().map(|fingerprint| {
                        (
                            result.case_id.as_str(),
                            Some(step.id.as_str()),
                            fingerprint.fingerprint.as_str(),
                            fingerprint.files.clone(),
                        )
                    })
                }));
            }
            let source = fs::read(dataset_path).map_err(|error| {
                ContractError::from((
                    2,
                    format!("cannot read dataset {}: {error}", dataset_path.display()),
                ))
            })?;
            let mut dataset: serde_yaml::Value =
                serde_yaml::from_slice(&source).map_err(yaml_dataset_error)?;
            let cases = dataset
                .as_mapping_mut()
                .and_then(|root| root.get_mut(serde_yaml::Value::String("cases".into())))
                .and_then(serde_yaml::Value::as_sequence_mut)
                .ok_or_else(|| {
                    ContractError::from((
                        2,
                        format!("dataset has no cases array: {}", dataset_path.display()),
                    ))
                })?;
            let mut changed = Vec::new();
            for (case_id, step_id, observed, files) in pins {
                let case = cases
                    .iter_mut()
                    .find(|case| mapping_string(case, "id") == Some(case_id))
                    .ok_or_else(|| {
                        ContractError::from((
                            2,
                            format!("case {case_id} not found in {}", dataset_path.display()),
                        ))
                    })?;
                let target = if let Some(step_id) = step_id {
                    case.as_mapping_mut()
                        .and_then(|mapping| {
                            mapping.get_mut(serde_yaml::Value::String("steps".into()))
                        })
                        .and_then(serde_yaml::Value::as_sequence_mut)
                        .and_then(|steps| {
                            steps
                                .iter_mut()
                                .find(|step| mapping_string(step, "id") == Some(step_id))
                        })
                        .ok_or_else(|| {
                            ContractError::from((
                                2,
                                format!(
                                    "step {case_id}/{step_id} not found in {}",
                                    dataset_path.display()
                                ),
                            ))
                        })?
                } else {
                    case
                };
                // The target was located by its string `id` above, so it is a mapping.
                let old = target["coverage_fingerprint"]
                    .as_str()
                    .unwrap_or("<missing>")
                    .to_owned();
                if old != observed {
                    target["coverage_fingerprint"] = serde_yaml::Value::String(observed.to_owned());
                    changed.push((
                        case_id.to_owned(),
                        step_id.map(str::to_owned),
                        old,
                        observed.to_owned(),
                        files,
                    ));
                }
            }
            if changed.is_empty() {
                continue;
            }
            // JSON is also valid YAML, so one serializer preserves parseability for
            // both supported dataset extensions while keeping refresh output stable.
            let serialized =
                serde_json::to_string_pretty(&dataset).map_err(json_dataset_error)? + "\n";
            fs::write(dataset_path, serialized).map_err(|error| {
                ContractError::from((
                    2,
                    format!("cannot update dataset {}: {error}", dataset_path.display()),
                ))
            })?;
            for (case_id, step_id, old, observed, files) in &changed {
                let subject = step_id
                    .as_ref()
                    .map(|step| format!("{case_id}/{step}"))
                    .unwrap_or_else(|| case_id.clone());
                output.push_str(&format!(
                    "Updated {}/{} fingerprint: {} -> {}\n",
                    coverage.contract, subject, old, observed
                ));
                output.push_str(&format!("  covered: {}\n", format_covered_lines(files)));
            }
            output.push_str(&format!(
                "Updated {} fingerprint(s) in {}\n",
                changed.len(),
                dataset_path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("dataset")
            ));
        }
    }
    if output.is_empty() {
        output.push_str("Fingerprints already match; no dataset changes made\n");
    }
    Ok(output)
}

fn yaml_dataset_error(error: serde_yaml::Error) -> ContractError {
    ContractError::from((2, format!("YAML dataset error: {error}")))
}

fn json_dataset_error(error: serde_json::Error) -> ContractError {
    ContractError::from((2, format!("JSON dataset error: {error}")))
}

fn format_covered_lines(files: &[runner_batch::CoverageFile]) -> String {
    files
        .iter()
        .map(|file| {
            let lines = file
                .lines
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(",");
            format!("{}:{lines}", file.path)
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn mapping_string<'a>(value: &'a serde_yaml::Value, key: &str) -> Option<&'a str> {
    value
        .as_mapping()?
        .get(serde_yaml::Value::String(key.into()))?
        .as_str()
}

fn concise_summary(report: &BatchReport) -> String {
    let mut output = String::from("Contracts executed:\n");
    for contract in &report.coverage {
        let results = report
            .results
            .iter()
            .filter(|result| result.contract == contract.contract);
        let (passed, total) = results.fold((0, 0), |(passed, total), result| {
            (passed + usize::from(result.passed), total + 1)
        });
        output.push_str(&format!(
            "  {}: {passed}/{total} cases passed\n",
            contract.contract
        ));
        output.push_str("    Coverage metrics: ");
        output.push_str(
            &contract
                .aggregate_metrics
                .iter()
                .map(|(name, metric)| {
                    match (
                        metric.status.as_str(),
                        metric.covered,
                        metric.total,
                        metric.percent,
                        metric.minimum_percent,
                        metric.threshold_met,
                    ) {
                        (
                            "available",
                            Some(covered),
                            Some(total),
                            Some(percent),
                            Some(minimum),
                            Some(met),
                        ) => format!(
                            "{name} {percent:.1}% ({covered}/{total}, minimum {minimum:.1}%, {})",
                            if met { "pass" } else { "FAIL" }
                        ),
                        _ => format!("{name} unavailable"),
                    }
                })
                .collect::<Vec<_>>()
                .join("; "),
        );
        output.push('\n');
    }
    output.push_str(&format!(
        "Dataset cases: {}/{} passed across {} contract(s)\n",
        report_passed(report),
        report_total(report),
        report.coverage.len()
    ));
    for result in report.results.iter().filter(|result| !result.passed) {
        output.push_str(&format!(
            "  FAIL {}/{}: {}\n",
            result.contract,
            result.case_id,
            result
                .error
                .as_deref()
                .unwrap_or("case verification failed")
        ));
        output.push_str(&format!(
            "    actual: {}\n",
            result.output.as_ref().unwrap_or(&Value::Null)
        ));
        if let Some(coverage) = &result.coverage {
            append_fingerprint_summary(&mut output, &result.case_id, None, coverage);
        }
        for step in &result.steps {
            if !step.passed {
                if let Some(coverage) = &step.coverage {
                    append_fingerprint_summary(
                        &mut output,
                        &result.case_id,
                        Some(&step.id),
                        coverage,
                    );
                }
            }
        }
    }
    output
}

fn append_fingerprint_summary(
    output: &mut String,
    case_id: &str,
    step_id: Option<&str>,
    coverage: &runner_batch::CoverageFingerprint,
) {
    if coverage.baseline_matches != Some(false) {
        return;
    }
    let subject = step_id
        .map(|step| format!("{case_id}/{step}"))
        .unwrap_or_else(|| case_id.to_owned());
    output.push_str(&format!(
        "    Coverage fingerprint {subject}: expected {}, observed {}\n",
        coverage
            .expected_fingerprint
            .as_deref()
            .unwrap_or("<missing>"),
        coverage.fingerprint
    ));
    output.push_str(&format!(
        "      covered: {}\n",
        format_covered_lines(&coverage.files)
    ));
}

fn report_passed(report: &BatchReport) -> usize {
    report.results.iter().filter(|result| result.passed).count()
}

fn report_total(report: &BatchReport) -> usize {
    report.results.len()
}

fn report_coverage_complete(report: &BatchReport, coverage_fingerprints: bool) -> bool {
    !report.coverage.is_empty()
        && report.coverage.iter().all(|record| {
            record.missing_sources.is_empty()
                && record.additional_test_coverage["passed"] != false
                && record.coverage_threshold_met
        })
        && !report.results.is_empty()
        && (!coverage_fingerprints
            || report.results.iter().all(|result| {
                let valid_scope = |coverage: &Option<runner_batch::CoverageFingerprint>| {
                    coverage.as_ref().is_some_and(|coverage| {
                        !coverage.files.is_empty() && coverage.baseline_matches != Some(false)
                    })
                };
                valid_scope(&result.coverage)
                    && result.steps.iter().all(|step| valid_scope(&step.coverage))
            }))
}

#[derive(Clone, Copy)]
enum IsolationChoice {
    Auto,
    Explicit(Backend),
}

fn isolation_from_environment() -> Result<Option<IsolationChoice>, ContractError> {
    std::env::var("OPEN_CONTRACT_ISOLATION")
        .ok()
        .map(|value| parse_isolation_choice(&value))
        .transpose()
}

fn resolve_isolation_choice(
    choice: IsolationChoice,
    isolation_runtime: &mut Option<PathBuf>,
) -> (Backend, Option<Vec<String>>) {
    match choice {
        IsolationChoice::Auto => {
            let (backend, mut attempts) = auto_backend(isolation_runtime.as_deref());
            if matches!(backend, Backend::TempDir | Backend::None) && isolation_runtime.is_some() {
                *isolation_runtime = None;
                attempts
                    .push("custom isolation runtime is not used by the selected fallback".into());
            }
            (backend, Some(attempts))
        }
        IsolationChoice::Explicit(backend) => (backend, None),
    }
}

fn fingerprints_disabled_by_environment() -> Result<bool, ContractError> {
    let Some(value) = std::env::var("OPEN_CONTRACT_DISABLE_FINGERPRINTS").ok() else {
        return Ok(false);
    };
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" => Ok(false),
        _ => Err((
            2,
            "OPEN_CONTRACT_DISABLE_FINGERPRINTS must be 0/1, true/false, yes/no, or on/off".into(),
        )
            .into()),
    }
}

fn parse_isolation_choice(value: &str) -> Result<IsolationChoice, ContractError> {
    match value {
        "auto" => Ok(IsolationChoice::Auto),
        "tempdir" => Ok(IsolationChoice::Explicit(Backend::TempDir)),
        "none" => Ok(IsolationChoice::Explicit(Backend::None)),
        "bwrap" => Ok(IsolationChoice::Explicit(Backend::Bubblewrap)),
        "landlock" => Ok(IsolationChoice::Explicit(Backend::Landlock)),
        _ => Err((
            2,
            format!(
                "invalid isolation backend {value:?}; expected auto, tempdir, none, bwrap, or landlock"
            ),
        )
            .into()),
    }
}

fn backend_name(backend: Backend) -> &'static str {
    match backend {
        Backend::TempDir => "tempdir",
        Backend::None => "none",
        Backend::Bubblewrap => "bwrap",
        Backend::Landlock => "landlock",
    }
}
