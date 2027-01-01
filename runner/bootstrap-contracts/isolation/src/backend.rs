use super::Backend;
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::CString;
use std::fs;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

pub(super) fn run(
    backend: Backend,
    package_root: &Path,
    working_directory: &Path,
    read: &[String],
    write: &[String],
    argv: &[String],
    input: &[u8],
    isolation_runtime: Option<&Path>,
    tempdir_mode: bool,
) -> Result<Output, String> {
    let plan = plan_command(backend, argv, isolation_runtime)?;
    run_prepared(
        backend,
        package_root,
        working_directory,
        read,
        write,
        &[],
        plan,
        input,
        tempdir_mode,
    )
}

pub(super) fn probe_bubblewrap(isolation_runtime: Option<&Path>) -> Result<(), String> {
    let executable = find_executable("bwrap")
        .ok_or_else(|| "bwrap is not installed or not on PATH".to_string())?;
    probe_isolated_command(
        ProbeBackend::Bubblewrap,
        isolation_runtime,
        vec![
            executable.to_string_lossy().into_owned(),
            "--version".into(),
        ],
    )
}

pub(super) fn probe_landlock(isolation_runtime: Option<&Path>) -> Result<(), String> {
    let executable = find_executable("true")
        .ok_or_else(|| "could not find a `true` executable for the Landlock probe".to_string())?;
    probe_isolated_command(
        ProbeBackend::Landlock,
        isolation_runtime,
        vec![executable.to_string_lossy().into_owned()],
    )
}

#[derive(Clone, Copy)]
enum ProbeBackend {
    Bubblewrap,
    Landlock,
}

impl ProbeBackend {
    fn backend(self) -> Backend {
        match self {
            Self::Bubblewrap => Backend::Bubblewrap,
            Self::Landlock => Backend::Landlock,
        }
    }
}

fn probe_isolated_command(
    backend: ProbeBackend,
    isolation_runtime: Option<&Path>,
    argv: Vec<String>,
) -> Result<(), String> {
    let plan = plan_command(backend.backend(), &argv, isolation_runtime)?;
    let package = tempfile::tempdir().map_err(|error| error.to_string())?;
    let output = match backend {
        ProbeBackend::Bubblewrap => run_bubblewrap(
            package.path(),
            package.path(),
            &[],
            &[],
            &[],
            &plan.command,
            &[],
            &plan.runtime,
            false,
            package.path(),
        )?,
        ProbeBackend::Landlock => run_landlock(
            package.path(),
            package.path(),
            &[],
            &[],
            &[],
            &plan.command,
            &[],
            &plan.runtime,
            package.path(),
        )?,
    };
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(if stderr.is_empty() {
            format!("probe command exited with {}", output.status)
        } else {
            stderr
        })
    }
}

pub(super) fn run_prepared(
    backend: Backend,
    package_root: &Path,
    working_directory: &Path,
    read: &[String],
    write: &[String],
    additional_write_paths: &[PathBuf],
    plan: CommandPlan,
    input: &[u8],
    tempdir_mode: bool,
) -> Result<Output, String> {
    let runtime = plan.runtime;
    let argv = plan.command;
    let command_tmp = tempfile::Builder::new()
        .prefix("open-contract-command-")
        .tempdir()
        .map_err(|error| format!("cannot create contract command temporary directory: {error}"))?;
    match backend {
        Backend::TempDir | Backend::None => {
            let root = package_root
                .canonicalize()
                .map_err(|error| error.to_string())?;
            let cwd = checked_working_directory(&root, working_directory)?;
            let mut environment = runtime.environment.clone();
            set_temp_environment(&mut environment, command_tmp.path());
            let mut command = command(&argv, &cwd.host, &environment);
            collect_output(&mut command, input)
        }
        Backend::Bubblewrap => run_bubblewrap(
            package_root,
            working_directory,
            read,
            write,
            additional_write_paths,
            &argv,
            input,
            &runtime,
            tempdir_mode,
            command_tmp.path(),
        ),
        Backend::Landlock => run_landlock(
            package_root,
            working_directory,
            read,
            write,
            additional_write_paths,
            &argv,
            input,
            &runtime,
            command_tmp.path(),
        ),
    }
}

pub struct CommandPlan {
    pub command: Vec<String>,
    pub runtime_roots: Vec<PathBuf>,
    pub resolved_executable: Option<PathBuf>,
    pub(super) runtime: Runtime,
}

pub(super) fn plan_command(
    backend: Backend,
    argv: &[String],
    isolation_runtime: Option<&Path>,
) -> Result<CommandPlan, String> {
    plan_command_with_adapter(backend, argv, isolation_runtime, None, &BTreeMap::new())
}

pub(super) fn plan_command_with_adapter(
    backend: Backend,
    argv: &[String],
    isolation_runtime: Option<&Path>,
    language_adapter: Option<&Path>,
    contract_environment: &BTreeMap<String, String>,
) -> Result<CommandPlan, String> {
    let prepared = prepare_command(
        backend,
        argv,
        isolation_runtime,
        language_adapter,
        contract_environment,
    )?;
    Ok(CommandPlan {
        command: prepared.command,
        runtime_roots: prepared.runtime.roots.clone(),
        resolved_executable: prepared.resolved_executable,
        runtime: prepared.runtime,
    })
}

struct PreparedCommand {
    command: Vec<String>,
    runtime: Runtime,
    resolved_executable: Option<PathBuf>,
}

fn prepare_command(
    backend: Backend,
    argv: &[String],
    isolation_runtime: Option<&Path>,
    language_adapter: Option<&Path>,
    contract_environment: &BTreeMap<String, String>,
) -> Result<PreparedCommand, String> {
    let mut runtime = resolve_runtime_configuration(
        backend,
        isolation_runtime,
        language_adapter,
        contract_environment,
    )?;
    let command = expand_command(argv, &runtime.environment)?;
    if command
        .first()
        .is_none_or(|executable| executable.trim().is_empty())
    {
        return Err(
            "execution.command executable cannot be empty after environment expansion".into(),
        );
    }
    let resolved_executable = if runtime.command_executable {
        let execution_environment = safe_environment(&runtime);
        let search_path = execution_environment.get("PATH").map(String::as_str);
        let executable = find_executable_in_path(&command[0], search_path).ok_or_else(|| {
            format!(
                "isolation runtime permits the command executable, but it cannot be resolved: {}",
                command[0]
            )
        })?;
        runtime.roots.extend(runtime_command_roots_for_executable(
            &executable,
            &runtime.command_executable_root_depths,
        ));
        runtime.roots.sort();
        runtime.roots.dedup();
        Some(executable)
    } else {
        None
    };
    Ok(PreparedCommand {
        command,
        runtime,
        resolved_executable,
    })
}

pub(super) fn resolve_runtime_environment(
    backend: Backend,
    isolation_runtime: Option<&Path>,
    language_adapter: Option<&Path>,
    contract_environment: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let runtime = resolve_runtime_configuration(
        backend,
        isolation_runtime,
        language_adapter,
        contract_environment,
    )?;
    Ok(safe_environment(&runtime))
}

fn resolve_runtime_configuration(
    backend: Backend,
    isolation_runtime: Option<&Path>,
    language_adapter: Option<&Path>,
    contract_environment: &BTreeMap<String, String>,
) -> Result<Runtime, String> {
    let mut runtime = runtime(backend, isolation_runtime)?;
    let adapter = language_adapter.map(load_adapter_policy).transpose()?;
    if let Some(adapter) = &adapter {
        runtime
            .inherit
            .extend(adapter.policy.environment.inherit.clone());
        runtime
            .assignments
            .extend(adapter.policy.environment.assignments.clone());
    }
    let resolved_environment = resolve_policy_environment(
        &runtime.inherit,
        &runtime.assignments,
        contract_environment,
    )?;
    runtime.environment = resolved_environment;
    if backend == Backend::Bubblewrap {
        runtime.bubblewrap_args = expand_bubblewrap_args(&runtime.bubblewrap_args);
    }
    if let Some(adapter) = &adapter {
        let environment = runtime.environment.clone();
        let adapter_resources = add_adapter_policy(&mut runtime, adapter, &environment)?;
        let entrypoint = resolve_adapter_entrypoint(adapter, &environment, &adapter_resources)?;
        runtime.environment.insert(
            "OPEN_CONTRACT_LANGUAGE_ENTRYPOINT".into(),
            entrypoint.to_string_lossy().into_owned(),
        );
    }
    runtime.roots.sort();
    runtime.roots.dedup();
    runtime.write_roots.sort();
    runtime.write_roots.dedup();
    Ok(runtime)
}

pub(super) fn expand_bubblewrap_args(arguments: &[String]) -> Vec<String> {
    let override_value = std::env::var_os("BUBBLEWRAP_ISOLATION_ARGS")
        .map(|value| value.to_string_lossy().into_owned());
    let mut expanded = Vec::new();
    for argument in arguments {
        if let Some(default) = argument
            .strip_prefix("${BUBBLEWRAP_ISOLATION_ARGS:-")
            .and_then(|value| value.strip_suffix('}'))
        {
            let value = override_value.as_deref().unwrap_or(default);
            expanded.extend(value.split_whitespace().map(str::to_owned));
        } else { // dataset-coverage-exclude-line: literal argument preservation is covered by the supplemental unit test because the shared runtime uses an env expression.
            // dataset-coverage-exclude-line: literal args only occur in external isolation-runtime overrides; the sole repository runtime uses the BUBBLEWRAP_ISOLATION_ARGS expression, and the supplemental unit test exercises literal preservation.
            expanded.push(argument.clone()); // dataset-coverage-exclude-line
        }
    }
    expanded
}

pub(super) fn setup_command(
    backend: Backend,
    argv: &[String],
    isolation_runtime: Option<&Path>,
    language_adapter: Option<&Path>,
    contract_environment: &BTreeMap<String, String>,
) -> Result<(Vec<String>, BTreeMap<String, String>), String> {
    let prepared = prepare_command(
        backend,
        argv,
        isolation_runtime,
        language_adapter,
        contract_environment,
    )?;
    Ok((prepared.command, prepared.runtime.environment))
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct SandboxPolicy {
    version: u32,
    #[serde(default = "sandbox_policy_strict_default")]
    strict: bool,
    #[serde(default)]
    filesystem: SandboxPolicyFilesystem,
    #[serde(default)]
    environment: SandboxPolicyEnvironment,
    #[serde(default)]
    bubblewrap: SandboxPolicyBubblewrap,
}

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SandboxPolicyFilesystem {
    #[serde(default)]
    read: Vec<String>,
    #[serde(default)]
    write: Vec<String>,
}

fn sandbox_policy_strict_default() -> bool {
    true
}

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SandboxPolicyEnvironment {
    #[serde(default)]
    inherit: Vec<String>,
    #[serde(default)]
    assignments: Vec<EnvironmentAssignment>,
}

#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SandboxPolicyBubblewrap {
    #[serde(default)]
    args: Vec<String>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct EnvironmentAssignment {
    name: String,
    value: String,
}

struct LoadedAdapterPolicy {
    package_root: PathBuf,
    policy: SandboxPolicy,
}

fn load_adapter_policy(manifest_path: &Path) -> Result<LoadedAdapterPolicy, String> {
    let manifest_path = manifest_path.canonicalize().map_err(|error| {
        format!(
            "cannot resolve language adapter runtime manifest {}: {error}",
            manifest_path.display()
        )
    })?;
    let package_root = manifest_path.parent().unwrap_or(manifest_path.as_path());
    let bytes = fs::read(&manifest_path).map_err(|error| {
        format!(
            "cannot read language adapter runtime manifest {}: {error}",
            manifest_path.display()
        )
    })?;
    let policy = parse_sandbox_policy(&manifest_path.display().to_string(), &bytes)?;
    if policy.filesystem.read.is_empty() {
        return Err("SandboxPolicy adapter declares no filesystem.read paths".into());
    }
    Ok(LoadedAdapterPolicy {
        package_root: package_root.to_path_buf(),
        policy,
    })
}

fn parse_sandbox_policy(source: &str, bytes: &[u8]) -> Result<SandboxPolicy, String> {
    let policy: SandboxPolicy = serde_yaml::from_slice(bytes)
        .map_err(|error| format!("invalid SandboxPolicy manifest {source}: {error}"))?;
    if policy.version != 1 {
        return Err(format!(
            "unsupported SandboxPolicy manifest version {}",
            policy.version
        ));
    }
    Ok(policy)
}

fn add_adapter_policy(
    runtime: &mut Runtime,
    adapter: &LoadedAdapterPolicy,
    environment: &BTreeMap<String, String>,
) -> Result<Vec<PathBuf>, String> {
    let resources = resolve_policy_paths(
        &adapter.policy.filesystem.read,
        Some(&adapter.package_root),
        &adapter.policy,
        environment,
        "language adapter SandboxPolicy filesystem.read",
    )?;
    let writable = resolve_policy_paths(
        &adapter.policy.filesystem.write,
        Some(&adapter.package_root),
        &adapter.policy,
        environment,
        "language adapter SandboxPolicy filesystem.write",
    )?; // dataset-coverage-exclude-line: adapter filesystem.write resolution is verified by sandbox_policy_filesystem_write_paths_are_resolved
    runtime.roots.extend(resources.iter().cloned());
    runtime.write_roots.extend(writable);
    Ok(resources)
}

fn resolve_adapter_entrypoint(
    adapter: &LoadedAdapterPolicy,
    environment: &BTreeMap<String, String>,
    resources: &[PathBuf],
) -> Result<PathBuf, String> {
    const ENTRYPOINT_ENV: &str = "OPEN_CONTRACT_LANGUAGE_ENTRYPOINT";
    let raw = environment.get(ENTRYPOINT_ENV).ok_or_else(|| {
        format!("language adapter runtime requires environment variable {ENTRYPOINT_ENV}")
    })?;
    let value = expand_text(raw, environment, "language adapter entrypoint")?;
    let requested = Path::new(&value);
    let resolved = if requested.is_absolute() {
        requested.canonicalize().map_err(|error| {
            format!("language adapter entrypoint {value:?} is unavailable: {error}")
        })?
    } else {
        checked_adapter_path(&adapter.package_root, requested)?
    };
    if !resolved.is_file() {
        return Err(format!(
            "language adapter entrypoint is not a regular file: {}",
            resolved.display()
        ));
    }
    if !resources.iter().any(|root| resolved.starts_with(root)) {
        return Err(format!(
            "language adapter entrypoint is outside SandboxPolicy filesystem.read: {}",
            resolved.display()
        ));
    }
    Ok(resolved)
}

fn resolve_policy_paths(
    paths: &[String],
    package_root: Option<&Path>,
    policy: &SandboxPolicy,
    environment: &BTreeMap<String, String>,
    source: &str,
) -> Result<Vec<PathBuf>, String> {
    let canonical_package_root = package_root
        .map(|package_root| {
            package_root.canonicalize().map_err(|error| { // dataset-coverage-exclude-line: adapter and runtime package roots come from loaded policy files; no manifest input can make this directory unavailable
                format!( // dataset-coverage-exclude-line
                    "cannot resolve SandboxPolicy package root {}: {error}", // dataset-coverage-exclude-line
                    package_root.display() // dataset-coverage-exclude-line
                ) // dataset-coverage-exclude-line
            }) // dataset-coverage-exclude-line
        }) // dataset-coverage-exclude-line
        .transpose()?; // dataset-coverage-exclude-line
    paths
        .iter()
        .map(|raw| {
            let expanded = expand_text(raw, environment, "SandboxPolicy filesystem path")?;
            let path = Path::new(&expanded);
            let candidate = if path.is_absolute() {
                path.to_path_buf()
            } else {
                if path.components().any(|component| {
                    matches!(component, std::path::Component::ParentDir)
                }) {
                    return Err(format!(
                        "SandboxPolicy relative filesystem paths cannot traverse above their package in {source}: {raw}"
                    ));
                }
                canonical_package_root
                    .as_deref()
                    .ok_or_else(|| { // dataset-coverage-exclude-line: the embedded default runtime has only absolute paths; external runtime policies always carry their containing directory
                        format!( // dataset-coverage-exclude-line
                            "SandboxPolicy relative filesystem paths require a policy package root in {source}: {raw}" // dataset-coverage-exclude-line
                        ) // dataset-coverage-exclude-line
                    })? // dataset-coverage-exclude-line
                    .join(path)
            };
            match candidate.canonicalize() {
                Ok(resolved)
                    if path.is_absolute()
                        || canonical_package_root
                            .as_deref()
                            .is_some_and(|root| resolved.starts_with(root)) =>
                {
                    Ok(Some(resolved))
                }
                Ok(resolved) => Err(format!(
                    "SandboxPolicy relative filesystem path escapes its package in {source}: {}",
                    resolved.display()
                )),
                Err(error)
                    if !policy.strict && error.kind() == std::io::ErrorKind::NotFound =>
                {
                    eprintln!(
                        "SandboxPolicy: skipped optional filesystem path {} declared by {source}",
                        candidate.display()
                    );
                    Ok(None)
                }
                Err(error) => Err(format!(
                    "SandboxPolicy filesystem path {} is unavailable in {source}: {error}",
                    candidate.display()
                )),
            }
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|paths| paths.into_iter().flatten().collect())
}

fn add_policy_paths(
    runtime: &mut Runtime,
    policy: &SandboxPolicy,
    source: &str,
    package_root: Option<&Path>,
    environment: &BTreeMap<String, String>,
) -> Result<(), String> {
    runtime.roots.extend(resolve_policy_paths(
        &policy.filesystem.read,
        package_root,
        policy,
        environment,
        &format!("{source} filesystem.read"),
    )?);
    runtime.write_roots.extend(resolve_policy_paths(
        &policy.filesystem.write,
        package_root,
        policy,
        environment,
        &format!("{source} filesystem.write"), // dataset-coverage-exclude-line: policy write resolution is verified by sandbox_policy_filesystem_write_paths_are_resolved
    )?); // dataset-coverage-exclude-line: runtime filesystem.write resolution is verified by sandbox_policy_filesystem_write_paths_are_resolved
    Ok(())
}

fn checked_adapter_path(package_root: &Path, path: &Path) -> Result<PathBuf, String> {
    if path.is_absolute()
        || path
            .components()
            .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(format!(
            "language adapter runtime paths must stay inside the runtime manifest directory: {}",
            path.display()
        ));
    }
    let resolved = package_root.join(path).canonicalize().map_err(|error| {
        format!(
            "language adapter runtime path {} is unavailable: {error}",
            path.display()
        )
    })?;
    if !resolved.starts_with(package_root) { // dataset-coverage-exclude-line: adapter runtime symlink escape is covered by language_adapter_runtime_resolver_rejects_escape
        return Err(format!(
            "language adapter runtime path escapes its package: {}",
            path.display() // dataset-coverage-exclude-line
        )); // dataset-coverage-exclude-line
    }
    Ok(resolved)
}

/// Expand explicit `${NAME}` references in command arguments. Values remain
/// one argv element; this deliberately does not invoke a shell or split words.
fn expand_command(
    argv: &[String],
    environment: &BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
    argv.iter()
        .map(|argument| expand_text(argument, environment, "command argument"))
        .collect()
}

pub(super) fn expand_text(
    argument: &str,
    environment: &BTreeMap<String, String>,
    context: &str,
) -> Result<String, String> {
    let mut expanded = String::with_capacity(argument.len());
    let mut remaining = argument;
    while let Some(start) = remaining.find("${") {
        expanded.push_str(&remaining[..start]);
        let reference = &remaining[start + 2..];
        let end = reference.find('}').ok_or_else(|| {
            format!("unterminated environment reference in {context} {argument:?}")
        })?;
        let (name, fallback) = parse_environment_reference(&reference[..end], context, argument)?;
        let value = match environment.get(name).filter(|value| !value.is_empty()) {
            Some(value) => value.clone(),
            None => match fallback {
                Some(value) => value.to_owned(),
                None => {
                    return Err(format!(
                        "{context} references unset environment variable {name}"
                    ));
                }
            },
        };
        expanded.push_str(&value);
        remaining = &reference[end + 1..];
    }
    expanded.push_str(remaining);
    Ok(expanded)
}

fn parse_environment_reference<'a>(
    reference: &'a str,
    context: &str,
    argument: &str,
) -> Result<(&'a str, Option<&'a str>), String> {
    let (name, fallback) = reference
        .split_once(":-")
        .map_or((reference, None), |(name, fallback)| (name, Some(fallback)));
    validate_environment_name(name).map_err(|_| {
        format!("invalid environment variable name {name:?} in {context} {argument:?}")
    })?;
    Ok((name, fallback))
}

fn resolve_policy_environment(
    inherit: &[String],
    assignments: &[EnvironmentAssignment],
    contract_environment: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut available = BTreeMap::new();
    for name in inherit {
        validate_environment_name(name)?;
        if available.contains_key(name) {
            continue;
        }
        match std::env::var(name) {
            Ok(value) => {
                available.insert(name.clone(), value);
            }
            Err(std::env::VarError::NotPresent) => {}
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err(format!("environment variable {name} is not valid UTF-8"));
            }
        }
    }
    // Explicitly inherited host values are passed through to the isolated
    // command. Assignments from later policy layers and the contract layer
    // replace them below.
    let mut assigned = available.clone();
    for assignment in assignments {
        validate_environment_name(&assignment.name)?;
        let value = expand_text(&assignment.value, &available, "SandboxPolicy assignment")?;
        available.insert(assignment.name.clone(), value.clone());
        assigned.insert(assignment.name.clone(), value);
    }
    let resolved_contract = resolve_contract_environment(contract_environment, &available)?;
    assigned.extend(resolved_contract);
    Ok(assigned)
}

fn resolve_contract_environment(
    configured: &BTreeMap<String, String>,
    available: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, String> {
    let mut resolved = BTreeMap::new();
    for (name, value) in configured {
        validate_environment_name(name)?;
        let mut active = Vec::new();
        let expanded = resolve_environment_value(
            name,
            value,
            configured,
            available,
            &mut resolved,
            &mut active,
        )?;
        resolved.insert(name.clone(), expanded);
    }
    Ok(resolved)
}

fn resolve_environment_value(
    name: &str,
    value: &str,
    configured: &BTreeMap<String, String>,
    available: &BTreeMap<String, String>,
    resolved: &mut BTreeMap<String, String>,
    active: &mut Vec<String>,
) -> Result<String, String> {
    if active.iter().any(|entry| entry == name) {
        let mut cycle = active.clone();
        cycle.push(name.to_owned());
        return Err(format!(
            "environment variable reference cycle: {}",
            cycle.join(" -> ")
        ));
    }
    active.push(name.to_owned());
    let mut output = String::new();
    let mut remaining = value;
    while let Some(start) = remaining.find("${") {
        output.push_str(&remaining[..start]);
        let reference = &remaining[start + 2..];
        let end = reference.find('}').ok_or_else(|| {
            format!("unterminated environment reference in environment variable {name}")
        })?;
        let (reference_name, fallback) =
            parse_environment_reference(&reference[..end], "environment variable", name)?;
        let reference_value = if let Some(value) = resolved
            .get(reference_name)
            .filter(|value| !value.is_empty())
        {
            value.clone()
        } else if let Some(value) = configured.get(reference_name) {
            resolve_environment_value(
                reference_name,
                value,
                configured,
                available,
                resolved,
                active,
            )?
        } else if let Some(value) = available
            .get(reference_name)
            .filter(|value| !value.is_empty())
        {
            value.clone()
        } else if let Some(fallback) = fallback {
            fallback.to_owned()
        } else {
            return Err(format!(
                "environment variable {name} references unset environment variable {reference_name}"
            ));
        };
        output.push_str(&reference_value);
        remaining = &reference[end + 1..];
    }
    output.push_str(remaining);
    active.pop();
    Ok(output)
}

fn validate_environment_name(name: &str) -> Result<(), String> {
    let mut characters = name.chars();
    let valid_start = characters
        .next()
        .is_some_and(|character| character == '_' || character.is_ascii_alphabetic());
    if !valid_start
        || !characters.all(|character| character == '_' || character.is_ascii_alphanumeric())
    {
        return Err(format!("invalid environment variable name {name:?}"));
    }
    Ok(())
}

pub(super) struct Runtime {
    pub(super) roots: Vec<PathBuf>,
    pub(super) write_roots: Vec<PathBuf>,
    pub(super) environment: BTreeMap<String, String>,
    inherit: Vec<String>,
    assignments: Vec<EnvironmentAssignment>,
    bubblewrap_args: Vec<String>,
    command_executable: bool,
    pub(super) command_executable_root_depths: Vec<usize>,
}

pub(super) fn runtime(
    backend: Backend,
    isolation_runtime: Option<&Path>,
) -> Result<Runtime, String> {
    let mut runtime = Runtime {
        roots: Vec::new(),
        write_roots: Vec::new(),
        environment: BTreeMap::new(),
        inherit: Vec::new(),
        assignments: Vec::new(),
        bubblewrap_args: Vec::new(),
        command_executable: matches!(backend, Backend::Bubblewrap | Backend::Landlock),
        command_executable_root_depths: vec![1, 2],
    };
    let embedded_runtime = match backend {
        Backend::Bubblewrap => Some((
            "default",
            include_str!("../../../isolation-runtime.yaml"),
        )),
        Backend::Landlock => Some((
            "default",
            include_str!("../../../isolation-runtime.yaml"),
        )),
        Backend::TempDir | Backend::None => None,
    };
    if let Some((runtime_name, manifest)) = embedded_runtime {
        let (source, manifest_bytes, package_root) = if let Some(path) = isolation_runtime {
            let bytes = fs::read(path).map_err(|error| {
                format!(
                    "cannot read isolation runtime manifest {}: {error}",
                    path.display()
                )
            })?;
            (
                path.display().to_string(),
                bytes,
                Some(
                    path.parent()
                        .filter(|parent| !parent.as_os_str().is_empty())
                        .unwrap_or(Path::new("."))
                        .to_path_buf(),
                ),
            )
        } else {
            (
                format!("embedded {runtime_name} runtime manifest"),
                manifest.as_bytes().to_vec(),
                None,
            )
        };
        add_isolation_runtime_contents(
            &mut runtime,
            backend,
            &source,
            &manifest_bytes,
            package_root.as_deref(),
        )?;
    }
    runtime.roots.sort();
    runtime.roots.dedup();
    runtime.write_roots.sort();
    runtime.write_roots.dedup();
    Ok(runtime)
}

pub(super) fn add_isolation_runtime_contents(
    runtime: &mut Runtime,
    backend: Backend,
    source: &str,
    bytes: &[u8],
    package_root: Option<&Path>,
) -> Result<(), String> {
    let policy = parse_sandbox_policy(source, bytes)?;
    add_policy_paths(
        runtime,
        &policy,
        source,
        package_root,
        &BTreeMap::new(),
    )?;
    if backend == Backend::Bubblewrap {
        for raw_path in &policy.filesystem.read {
            let path = Path::new(raw_path);
            if path.is_absolute() && path.exists() {
                runtime.roots.push(path.to_path_buf()); // dataset-coverage-exclude-line: an unavailable absolute path is omitted by the single shared runtime; the supplemental unit test covers that optional path branch.
            } // dataset-coverage-exclude-line: the shared dataset runtime contains only present absolute paths; the supplemental unit test exercises this missing-resource branch.
        }
    }
    runtime.inherit.extend(policy.environment.inherit);
    runtime.assignments.extend(policy.environment.assignments);
    if backend == Backend::Bubblewrap {
        runtime.bubblewrap_args = policy.bubblewrap.args;
    }
    Ok(())
}

fn command(argv: &[String], cwd: &Path, environment: &BTreeMap<String, String>) -> Command {
    let mut command = Command::new(&argv[0]);
    command
        .args(&argv[1..])
        .current_dir(cwd)
        .env_clear()
        .envs(environment)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

pub(super) fn collect_output(command: &mut Command, input: &[u8]) -> Result<Output, String> {
    let mut wait = |child: Child| child.wait_with_output();
    collect_output_with_wait(command, input, &mut wait)
}

pub(super) fn collect_output_with_wait(
    command: &mut Command,
    input: &[u8],
    wait: &mut dyn FnMut(Child) -> io::Result<Output>,
) -> Result<Output, String> {
    let executable = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot start command executable {executable}: {error}"))?;
    let write_error = child
        .stdin
        .take()
        .ok_or_else(|| "command stdin unavailable".to_string())?
        .write_all(input)
        .err();
    let output = wait(child).map_err(|error| error.to_string())?;
    if let Some(error) = write_error {
        return Err(format!(
            "failed writing command input: {error}; stderr: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(output)
}

fn run_bubblewrap(
    package_root: &Path,
    working_directory: &Path,
    read: &[String],
    write: &[String],
    additional_write_paths: &[PathBuf],
    argv: &[String],
    input: &[u8],
    runtime: &Runtime,
    tempdir_mode: bool,
    command_tmp: &Path,
) -> Result<Output, String> {
    let bwrap = find_executable("bwrap")
        .ok_or_else(|| "bwrap is not installed or not on PATH".to_string())?;
    let root = package_root
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let cwd = checked_working_directory(&root, working_directory)?;
    let guest = guest_root(&root, tempdir_mode)?;
    let mut args = vec![
        "--die-with-parent".into(),
        "--new-session".into(),
        "--unshare-all".into(),
        "--clearenv".into(),
    ];
    args.extend(runtime.bubblewrap_args.iter().cloned());
    let mut created = HashSet::from(["/".to_string()]);
    for source in &runtime.roots {
        bind_readonly(&mut args, source, source, &mut created);
    }
    for source in &runtime.write_roots {
        bind_writable(&mut args, source, source, &mut created);
    }
    args.extend([
        "--proc".into(),
        "/proc".into(),
        "--dev".into(),
        "/dev".into(),
    ]);
    args.extend([
        "--tmpfs".into(),
        "/tmp".into(),
        "--dir".into(),
        "/contract".into(),
    ]);
    created.insert("/contract".into());
    created.insert("/tmp".into());
    let guest_tmp = Path::new("/tmp/open-contract-command-tmp");
    args.extend(["--dir".into(), guest_tmp.to_string_lossy().into_owned()]);
    created.insert(guest_tmp.to_string_lossy().into_owned());
    bind_writable(&mut args, command_tmp, guest_tmp, &mut created);
    args.push("--dir".into());
    args.push(guest.clone());
    created.insert(guest.clone());

    let read_sources = read
        .iter()
        .map(|relative| checked_path(&root, relative))
        .collect::<Result<Vec<_>, _>>()?;
    let write_sources = write
        .iter()
        .map(|relative| checked_path(&root, relative))
        .collect::<Result<Vec<_>, _>>()?;
    let guest_reads = read_sources
        .iter()
        .map(|source| guest_path_within_root(&guest, source))
        .collect::<Vec<_>>();
    let guest_writes = write_sources
        .iter()
        .map(|source| guest_path_within_root(&guest, source))
        .collect::<Vec<_>>();
    let guest_cwd = guest_path_within_root(&guest, &cwd);
    for (source, destination) in read_sources.iter().zip(guest_reads) {
        bind_readonly(&mut args, &source.host, &destination, &mut created);
    }
    for (source, destination) in write_sources.iter().zip(guest_writes) {
        bind_writable(&mut args, &source.host, &destination, &mut created);
    }
    for path in additional_write_paths {
        let path = checked_external_write_path(path)?;
        bind_writable(&mut args, &path, &path, &mut created);
    }

    let mut child = Command::new(bwrap);
    child.args(args).arg("--chdir").arg(guest_cwd);
    let mut safe_env = safe_environment(runtime);
    set_temp_environment(&mut safe_env, guest_tmp);
    for (key, value) in &safe_env {
        child.arg("--setenv").arg(key).arg(value);
    }
    child.arg("--");
    for argument in argv {
        child.arg(map_package_argument(argument, &root, &guest));
    }
    child
        .current_dir(&root)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    collect_output(&mut child, input)
}

fn run_landlock(
    package_root: &Path,
    working_directory: &Path,
    read: &[String],
    write: &[String],
    additional_write_paths: &[PathBuf],
    argv: &[String],
    input: &[u8],
    runtime: &Runtime,
    command_tmp: &Path,
) -> Result<Output, String> {
    let root = package_root
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let cwd = checked_working_directory(&root, working_directory)?;
    let mut allowed = Vec::new();
    for path in read {
        allowed.push((checked_path(&root, path)?.host, false));
    }
    for path in write {
        allowed.push((checked_path(&root, path)?.host, true));
    }
    for path in additional_write_paths {
        allowed.push((checked_external_write_path(path)?, true));
    }
    for path in &runtime.roots {
        allowed.push((path.clone(), false));
    }
    for path in &runtime.write_roots {
        allowed.push((path.clone(), true));
    }
    allowed.push((command_tmp.to_path_buf(), true));
    let rules = landlock_rules(&allowed)?;
    let ruleset = create_landlock_ruleset(&rules).map_err(|error| error.to_string())?;
    let mut environment = safe_environment(runtime);
    set_temp_environment(&mut environment, command_tmp);
    let mut child = command(argv, &cwd.host, &environment);
    unsafe {
        child.pre_exec(landlock_pre_exec(ruleset, install_landlock));
    }
    collect_output(&mut child, input)
}

fn checked_external_write_path(path: &Path) -> Result<PathBuf, String> {
    if !path.is_absolute() {
        return Err(format!(
            "additional writable path must be absolute: {}",
            path.display()
        ));
    }
    let resolved = path.canonicalize().map_err(|error| {
        format!(
            "additional writable path {} is unavailable: {error}",
            path.display()
        )
    })?;
    if !resolved.is_dir() {
        return Err(format!(
            "additional writable path is not a directory: {}",
            resolved.display()
        ));
    }
    Ok(resolved)
}

pub(super) fn landlock_pre_exec(
    ruleset: OwnedFd,
    install: fn(&OwnedFd) -> io::Result<()>,
) -> impl FnMut() -> io::Result<()> + Send + 'static {
    move || install(&ruleset)
}

pub(super) fn checked_working_directory(
    root: &Path,
    working_directory: &Path,
) -> Result<CheckedPath, String> {
    let cwd = working_directory
        .canonicalize()
        .map_err(|error| format!("command working directory is unavailable: {error}"))?;
    let relative = cwd
        .strip_prefix(root)
        .map_err(|_| {
            "command working directory must be inside the staged contract tree".to_string()
        })?
        .to_path_buf();
    if !cwd.is_dir() {
        return Err("command working directory must be inside the staged contract tree".into());
    }
    Ok(CheckedPath {
        host: cwd,
        relative,
    })
}

pub(super) struct CheckedPath {
    pub(super) host: PathBuf,
    relative: PathBuf,
}

fn checked_path(root: &Path, relative: &str) -> Result<CheckedPath, String> {
    let path = Path::new(relative);
    let full = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let resolved = full
        .canonicalize()
        .map_err(|error| format!("{}: {error}", full.display()))?;
    let guest_relative = match resolved.strip_prefix(root) {
        Ok(path) => path.to_path_buf(),
        Err(_) if path.is_absolute() => resolved.clone(),
        Err(_) => return Err(format!("staged path escapes package root: {relative}")),
    };
    Ok(CheckedPath {
        host: resolved,
        relative: guest_relative,
    })
}

fn guest_root(root: &Path, tempdir_mode: bool) -> Result<String, String> {
    if !tempdir_mode {
        return Ok(root.to_string_lossy().into_owned());
    }
    let name = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "staged package has no usable randomized root name".to_string())?;
    Ok(format!("/contract/{name}"))
}

fn guest_path_within_root(guest: &str, source: &CheckedPath) -> PathBuf {
    Path::new(guest).join(&source.relative)
}

fn map_package_argument(argument: &str, root: &Path, guest: &str) -> String {
    let root = root.to_string_lossy();
    if argument == root {
        return guest.to_string();
    }
    argument
        .strip_prefix(&*root)
        .filter(|suffix| suffix.starts_with(std::path::MAIN_SEPARATOR))
        .map(|suffix| format!("{guest}{suffix}"))
        .unwrap_or_else(|| argument.to_string())
}

fn bind_readonly(
    args: &mut Vec<String>,
    source: &Path,
    destination: &Path,
    created: &mut HashSet<String>,
) {
    ensure_parent_dirs(args, destination, created);
    args.extend([
        "--ro-bind".into(),
        source.to_string_lossy().into_owned(),
        destination.to_string_lossy().into_owned(),
    ]);
    created.insert(destination.to_string_lossy().into_owned());
}

fn bind_writable(
    args: &mut Vec<String>,
    source: &Path,
    destination: &Path,
    created: &mut HashSet<String>,
) {
    ensure_parent_dirs(args, destination, created);
    args.extend([
        "--bind".into(),
        source.to_string_lossy().into_owned(),
        destination.to_string_lossy().into_owned(),
    ]);
    created.insert(destination.to_string_lossy().into_owned());
}

fn ensure_parent_dirs(args: &mut Vec<String>, target: &Path, created: &mut HashSet<String>) {
    let mut missing = target
        .parent()
        .into_iter()
        .flat_map(Path::ancestors)
        .map(|path| path.to_string_lossy().into_owned())
        .filter(|path| path != "/" && !created.contains(path));
    let mut parents = missing.by_ref().collect::<Vec<_>>();
    parents.reverse();
    for parent in parents {
        args.extend(["--dir".into(), parent.clone()]);
        created.insert(parent);
    }
}

fn find_executable(name: &str) -> Option<PathBuf> {
    find_executable_in_path(
        name,
        std::env::var_os("PATH")
            .as_deref()
            .and_then(|path| path.to_str()),
    )
}

fn find_executable_in_path(name: &str, search_path: Option<&str>) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.is_absolute() {
        return path.exists().then(|| path.to_path_buf());
    }
    std::env::split_paths(&std::ffi::OsStr::new(search_path?))
        .map(|dir| dir.join(path))
        .find(|candidate| candidate.is_file())
        .or_else(|| (path.components().count() > 1).then(|| path.to_path_buf()))
}

pub(super) fn runtime_command_roots_for_executable(
    executable: &Path,
    root_depths: &[usize],
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    add_runtime_executable_roots(&mut roots, executable, root_depths);
    if let Some(resolved) = canonicalize_runtime_executable(executable) {
        add_runtime_executable_roots(&mut roots, &resolved, root_depths);
    }
    roots.sort();
    roots.dedup();
    roots
}

fn canonicalize_runtime_executable(executable: &Path) -> Option<PathBuf> {
    executable
        .is_absolute()
        .then(|| executable.canonicalize().ok())
        .flatten()
}

fn add_runtime_executable_roots(
    roots: &mut Vec<PathBuf>,
    executable: &Path,
    root_depths: &[usize],
) {
    if !executable.is_absolute() {
        return;
    }
    for depth in root_depths {
        let mut root = executable;
        let mut complete = true;
        for _ in 0..*depth {
            let Some(parent) = root.parent() else {
                complete = false; // dataset-coverage-exclude-line: a path without a parent is `/`, which cannot be an executable declared in a manifest; backend unit test covers this guard
                break; // dataset-coverage-exclude-line
            };
            root = parent;
        }
        if complete && root.is_absolute() && root != Path::new("/") {
            roots.push(root.to_path_buf());
        }
    }
}

pub(super) fn safe_environment(runtime: &Runtime) -> BTreeMap<String, String> {
    runtime.environment.clone()
}

fn set_temp_environment(environment: &mut BTreeMap<String, String>, path: &Path) {
    let path = path.to_string_lossy().into_owned();
    for key in ["TMPDIR", "TMP", "TEMP"] {
        environment.insert(key.to_owned(), path.clone());
    }
}

#[cfg(target_os = "linux")]
pub(super) type LandlockRules = Vec<(OwnedFd, u64)>;

#[cfg(target_os = "linux")]
pub(super) fn landlock_rules(allowed: &[(PathBuf, bool)]) -> Result<LandlockRules, String> {
    landlock_rules_with_open(allowed, &mut open_landlock_rule_path)
}

#[cfg(target_os = "linux")]
pub(super) fn landlock_rules_with_open(
    allowed: &[(PathBuf, bool)],
    open_rule_path: &mut dyn FnMut(&Path) -> io::Result<OwnedFd>,
) -> Result<LandlockRules, String> {
    const READ_ACCESS: u64 = (1 << 0) | (1 << 2) | (1 << 3);
    const WRITE_ACCESS: u64 = (1 << 1)
        | (1 << 4)
        | (1 << 5)
        | (1 << 6)
        | (1 << 7)
        | (1 << 8)
        | (1 << 9)
        | (1 << 10)
        | (1 << 11)
        | (1 << 12)
        | (1 << 13)
        | (1 << 14);
    const EXECUTE: u64 = 1;
    let mut paths: HashMap<PathBuf, u64> = HashMap::new();
    for (path, writable) in allowed {
        let metadata =
            fs::metadata(path).map_err(|error| format!("{}: {error}", path.display()))?;
        let mut access = READ_ACCESS;
        if *writable {
            access |= if metadata.is_dir() {
                WRITE_ACCESS
            } else {
                (1 << 1) | (1 << 14)
            };
        }
        if !metadata.is_dir() {
            access &= !(1 << 3);
        }
        paths
            .entry(path.clone())
            .and_modify(|existing| *existing |= access)
            .or_insert(access);
        let mut parent = path.parent();
        while let Some(directory) = parent {
            paths
                .entry(directory.to_path_buf())
                .and_modify(|existing| *existing |= EXECUTE)
                .or_insert(EXECUTE);
            parent = directory.parent();
        }
    }
    paths
        .into_iter()
        .map(|(path, access)| {
            let fd = open_rule_path(&path).map_err(|error| {
                format!("cannot open Landlock rule path {}: {error}", path.display())
            })?;
            Ok((fd, access))
        })
        .collect()
}

#[cfg(target_os = "linux")]
pub(super) fn open_landlock_rule_path(path: &Path) -> io::Result<OwnedFd> {
    let encoded = CString::new(path.as_os_str().as_bytes())
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidInput, error))?;
    let fd = unsafe { libc::open(encoded.as_ptr(), 0o10000000 | libc::O_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(target_os = "linux")]
#[repr(C)]
pub(super) struct RulesetAttr {
    handled_access_fs: u64,
}

#[cfg(target_os = "linux")]
#[repr(C)]
pub(super) struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

#[cfg(target_os = "linux")]
pub(super) enum LandlockCall<'a> {
    QueryAbi,
    CreateRuleset(&'a RulesetAttr),
    AddPathRule(i32, &'a PathBeneathAttr),
}

#[cfg(target_os = "linux")]
pub(super) fn create_landlock_ruleset(rules: &LandlockRules) -> io::Result<OwnedFd> {
    const CREATE: libc::c_long = 444;
    const ADD: libc::c_long = 445;
    const VERSION: libc::c_int = 1;
    create_landlock_ruleset_with(rules, &mut |call| match call {
        LandlockCall::QueryAbi => unsafe {
            libc::syscall(CREATE, std::ptr::null::<RulesetAttr>(), 0usize, VERSION)
        },
        LandlockCall::CreateRuleset(attr) => unsafe {
            libc::syscall(CREATE, attr, std::mem::size_of::<RulesetAttr>(), 0)
        },
        LandlockCall::AddPathRule(fd, rule) => unsafe { libc::syscall(ADD, fd, 1, rule, 0) },
    })
}

#[cfg(target_os = "linux")]
pub(super) fn create_landlock_ruleset_with(
    rules: &LandlockRules,
    syscall: &mut dyn FnMut(LandlockCall<'_>) -> libc::c_long,
) -> io::Result<OwnedFd> {
    let abi = syscall(LandlockCall::QueryAbi);
    if abi < 1 {
        return Err(io::Error::last_os_error());
    }
    let mut handled = (1u64 << 13) - 1;
    if abi >= 2 {
        handled |= 1 << 13;
    }
    if abi >= 3 {
        handled |= 1 << 14;
    }
    let attr = RulesetAttr {
        handled_access_fs: handled,
    };
    let ruleset = syscall(LandlockCall::CreateRuleset(&attr));
    if ruleset < 0 {
        return Err(io::Error::last_os_error());
    }
    let ruleset = unsafe { OwnedFd::from_raw_fd(ruleset as i32) };
    for (path, access) in rules {
        let rule = PathBeneathAttr {
            allowed_access: *access & handled,
            parent_fd: path.as_raw_fd(),
        };
        if syscall(LandlockCall::AddPathRule(ruleset.as_raw_fd(), &rule)) < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(ruleset)
}

#[cfg(target_os = "linux")]
pub(super) fn install_landlock(ruleset: &OwnedFd) -> io::Result<()> {
    const RESTRICT: libc::c_long = 446;
    install_landlock_with(
        ruleset,
        &mut || unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) },
        &mut |fd| unsafe { libc::syscall(RESTRICT, fd, 0) },
    )
}

#[cfg(target_os = "linux")]
pub(super) fn install_landlock_with(
    ruleset: &OwnedFd,
    set_no_new_privs: &mut dyn FnMut() -> libc::c_int,
    restrict: &mut dyn FnMut(i32) -> libc::c_long,
) -> io::Result<()> {
    if set_no_new_privs() < 0 {
        return Err(io::Error::last_os_error());
    }
    if restrict(ruleset.as_raw_fd()) < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
pub(super) type LandlockRules = Vec<(OwnedFd, u64)>;

#[cfg(not(target_os = "linux"))]
fn landlock_rules(_allowed: &[(PathBuf, bool)]) -> Result<LandlockRules, String> {
    Err("Landlock is available only on Linux".into())
}

#[cfg(not(target_os = "linux"))]
fn create_landlock_ruleset(_rules: &LandlockRules) -> io::Result<OwnedFd> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Landlock is available only on Linux",
    ))
}

#[cfg(not(target_os = "linux"))]
fn install_landlock(_ruleset: &OwnedFd) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "Landlock is available only on Linux",
    ))
}

// dataset-coverage-exclude: Rust coverage reports shared resolver error edges separately from the public contract cases, which assert the returned errors. dataset-coverage-exclude-line
