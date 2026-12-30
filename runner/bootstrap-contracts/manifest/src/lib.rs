use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub version: String,
    pub name: String,
    pub datasets: Vec<DatasetDeclaration>,
    pub implementation: Implementation,
    #[serde(skip)]
    pub coverage_sources: Vec<String>,
    #[serde(default = "default_minimum_coverage_percent")]
    pub minimum_coverage_percent: f64,
    #[serde(default)]
    pub metadata: Option<BTreeMap<String, serde_json::Value>>,
    #[serde(default)]
    pub supplemental_tests: Vec<String>,
    #[serde(default)]
    pub nested_contracts: Vec<String>,
    #[serde(default)]
    pub directories: BTreeMap<String, String>,
    #[serde(default)]
    pub execution: Option<ExecutionCommand>,
    /// Contract-owned environment values for setup and execution. Values may
    /// reference other declared or external environment values at runtime.
    #[serde(default)]
    pub environment: BTreeMap<String, String>,
    #[serde(default)]
    pub language_adapter: Option<String>,
    pub filesystem: FileSystem,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Implementation {
    pub sources: Vec<String>,
    pub interface: Option<Vec<String>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum DatasetDeclaration {
    Path(String),
    Definition(DatasetDefinition),
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatasetDefinition {
    pub path: String,
    #[serde(default)]
    pub schema: Option<String>,
}

impl DatasetDeclaration {
    pub fn path(&self) -> &str {
        match self {
            Self::Path(path) => path,
            Self::Definition(definition) => &definition.path,
        }
    }

    pub fn schema(&self) -> Option<&str> {
        match self {
            Self::Path(_) => None,
            Self::Definition(definition) => definition.schema.as_deref(),
        }
    }

    fn resolve_aliases(&mut self, aliases: &BTreeMap<String, String>) -> Result<(), String> {
        match self {
            Self::Path(path) => *path = resolve_directory_alias(path, aliases)?,
            Self::Definition(definition) => {
                definition.path = resolve_directory_alias(&definition.path, aliases)?;
                if let Some(path) = &mut definition.schema {
                    *path = resolve_directory_alias(path, aliases)?;
                }
            }
        }
        Ok(())
    }
}

fn default_minimum_coverage_percent() -> f64 {
    100.0
}

/// Language adapter command that executes one validator request. Dataset and
/// step iteration remain in the Rust runner.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionCommand {
    #[serde(default)]
    pub setup: Option<Vec<String>>,
    pub command: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileSystem {
    pub read: Vec<String>,
    #[serde(default)]
    pub write: Vec<String>,
}

/// A parsed manifest plus its source location. This layer does not select or
/// configure an isolation backend.
#[derive(Clone, Debug)]
pub struct ManifestPlan {
    pub manifest: Manifest,
    pub manifest_path: PathBuf,
    pub package_root: PathBuf,
    pub language_adapter: Option<PathBuf>,
    pub interfaces: BTreeMap<String, serde_json::Value>,
}

impl ManifestPlan {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::load_path(path.as_ref(), &mut identity_path_resolver)
    }

    /// Load a manifest after the runtime layer resolves its filesystem policy
    /// values. The manifest crate owns validation; interpolation stays with
    /// the caller that assembled the runtime environment.
    pub fn load_with_path_resolver(
        path: &Path,
        resolve_path: &mut dyn FnMut(&str) -> Result<String, String>,
    ) -> Result<Self, String> {
        Self::load_path(path, resolve_path)
    }

    /// Validate paths deferred during planning once the declared setup has run.
    /// The manifest itself is not read again; this checks the paths retained by
    /// the original parsed plan.
    // dataset-coverage-exclude: post-setup path validation is runner lifecycle behavior, covered by unit tests
    pub fn validate_setup_paths(&self) -> Result<(), String> {
        for raw in &self.manifest.filesystem.read {
            resolve_filesystem_path(&self.package_root, raw, true)?;
        }
        if let Some(raw) = &self.manifest.language_adapter {
            let path = resolve_filesystem_path(&self.package_root, raw, true)?;
            if !path.is_file() {
                return Err(format!(
                    "language_adapter is not a regular file: {}",
                    path.display()
                ));
            }
        }
        Ok(())
    }

    fn load_path(
        path: &Path,
        resolve_path: &mut dyn FnMut(&str) -> Result<String, String>,
    ) -> Result<Self, String> {
        let manifest_path = canonicalize_path(path)?;
        let mut package_root = manifest_path.clone();
        package_root.pop();
        let manifest_bytes = fs::read(&manifest_path).map_err(|e| e.to_string())?;
        let raw_manifest: serde_yaml::Value = serde_yaml::from_slice(&manifest_bytes)
            .map_err(|e| format!("invalid manifest: {e}"))?;
        if raw_manifest.get("coverage_sources").is_some() {
            return Err("coverage_sources is no longer supported; declare implementation.sources directories".into());
        }
        let mut manifest: Manifest =
            serde_yaml::from_value(raw_manifest).map_err(|e| format!("invalid manifest: {e}"))?;
        if manifest.version != "1" {
            return Err("manifest version must be '1'".into());
        }
        if manifest.name.trim().is_empty() {
            return Err("manifest name must be non-empty".into());
        }
        for path in &mut manifest.filesystem.read {
            match resolve_path(path) {
                Ok(resolved) => *path = resolved,
                Err(error) => return Err(error), // dataset-coverage-exclude-line: resolver rejection is exercised by rejects-filesystem-read-path-resolver-error
            }
        }
        for path in &mut manifest.filesystem.write {
            match resolve_path(path) {
                Ok(resolved) => *path = resolved,
                Err(error) => return Err(error), // dataset-coverage-exclude-line: resolver rejection is exercised by rejects-filesystem-write-path-resolver-error
            }
        }
        validate_directory_aliases(&package_root, &manifest.directories)?;
        for dataset in &mut manifest.datasets {
            dataset.resolve_aliases(&manifest.directories)?;
        }
        for path in &mut manifest.supplemental_tests {
            *path = resolve_directory_alias(path, &manifest.directories)?;
        }
        for path in &mut manifest.nested_contracts {
            *path = resolve_directory_alias(path, &manifest.directories)?;
        }
        for path in &mut manifest.filesystem.read {
            *path = resolve_directory_alias(path, &manifest.directories)?;
        }
        for path in &mut manifest.filesystem.write {
            *path = resolve_directory_alias(path, &manifest.directories)?;
        }
        let allow_missing_setup_paths = manifest
            .execution
            .as_ref()
            .and_then(|execution| execution.setup.as_ref())
            .is_some();
        let resolved_read_paths = remove_dataset_files_from_filesystem_policy(
            &package_root,
            &manifest.datasets,
            &mut manifest.filesystem,
            allow_missing_setup_paths,
        )?;
        manifest.coverage_sources =
            resolve_implementation_sources(&package_root, &manifest.implementation.sources)?;
        let interfaces = match &manifest.implementation.interface {
            Some(declarations) => load_interfaces(&package_root, declarations)?,
            None => BTreeMap::new(),
        };
        if !manifest.minimum_coverage_percent.is_finite()
            || !(0.0..=100.0).contains(&manifest.minimum_coverage_percent)
        {
            return Err("minimum_coverage_percent must be between 0 and 100".into());
        }
        if let Some(execution) = &manifest.execution {
            if execution
                .setup
                .as_ref()
                .is_some_and(|setup| setup.is_empty() || setup[0].trim().is_empty())
            {
                return Err("manifest execution setup command must not be empty".into());
            }
            if execution.command.is_empty() || execution.command[0].trim().is_empty() {
                return Err("manifest execution command must not be empty".into());
            }
        }
        let language_adapter = manifest
            .language_adapter
            .as_deref()
            .map(|path| resolve_filesystem_path(&package_root, path, !allow_missing_setup_paths))
            .transpose()?;
        if let Some(path) = &language_adapter {
            if !path.is_file() && !allow_missing_setup_paths {
                return Err(format!(
                    "language_adapter is not a regular file: {}",
                    path.display()
                ));
            }
        }
        if manifest.datasets.is_empty() {
            return Err("manifest datasets must include at least one path".into());
        }
        let mut declared_files = manifest
            .coverage_sources
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        declared_files.extend(manifest.supplemental_tests.iter().map(String::as_str));
        for nested_manifest in &manifest.nested_contracts {
            resolve_nested_manifest_path(&package_root, nested_manifest)?;
        }
        for path in declared_files {
            let resolved = resolve_filesystem_path(&package_root, path, true)?;
            if !resolved.is_file() {
                return Err(format!("manifest file is not a regular file: {path}"));
            }
            if !resolved_read_paths
                .iter()
                .any(|read_path| resolved.starts_with(read_path))
            {
                return Err(format!("manifest file is not readable: {path}"));
            }
        }
        Ok(Self {
            manifest,
            manifest_path,
            package_root,
            language_adapter,
            interfaces,
        })
    }
}

/// Dataset files are inputs to the Rust runner, not resources exposed to the
/// isolated command. Exact dataset entries are stripped from the command's
/// read/write policy; broader entries are rejected because they would still
/// expose a dataset through its parent directory.
fn remove_dataset_files_from_filesystem_policy(
    package_root: &Path,
    datasets: &[DatasetDeclaration],
    filesystem: &mut FileSystem,
    allow_missing_setup_paths: bool,
) -> Result<Vec<PathBuf>, String> {
    let dataset_paths = datasets
        .iter()
        .flat_map(|dataset| {
            [Some(dataset.path()), dataset.schema()]
                .into_iter()
                .flatten()
        })
        .map(|path| {
            let resolved = resolve_filesystem_path(package_root, path, true)?;
            if !resolved.is_file() {
                return Err(format!("manifest file is not a regular file: {path}"));
            }
            Ok(resolved)
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut resolved_read_paths = Vec::new();
    for (permission, entries) in [
        ("read", &mut filesystem.read),
        ("write", &mut filesystem.write),
    ] {
        let mut retained = Vec::new();
        for entry in entries.drain(..) {
            let must_exist = permission == "read" && !allow_missing_setup_paths;
            let resolved = resolve_filesystem_path(package_root, &entry, must_exist)?;
            let exact_dataset = dataset_paths.iter().any(|dataset| dataset == &resolved);
            let overlaps_dataset = dataset_paths
                .iter()
                .any(|dataset| resolved.starts_with(dataset) || dataset.starts_with(&resolved));
            if exact_dataset {
                continue;
            }
            if overlaps_dataset {
                return Err(format!(
                    "filesystem.{permission} path exposes a declared dataset: {entry}"
                ));
            }
            if permission == "read" {
                resolved_read_paths.push(resolved);
            }
            retained.push(entry);
        }
        *entries = retained;
    }
    Ok(resolved_read_paths)
}

/// Resolve a nested contract manifest relative to the manifest that declares it.
/// Nested contracts may live beside or above the declaring package, but the
/// reference itself must remain relative and identify a regular file.
pub fn resolve_nested_manifest_path(package_root: &Path, raw: &str) -> Result<PathBuf, String> {
    let path = Path::new(raw);
    if raw.is_empty()
        || raw.contains('\0')
        || raw.contains('\\')
        || raw.as_bytes().get(1) == Some(&b':')
    {
        return Err(format!(
            "nested contract manifest path must be relative: {raw:?}"
        ));
    }
    let leading_root_component = usize::from(raw.starts_with('/'));
    if raw
        .split('/')
        .skip(leading_root_component)
        .any(|component| component.is_empty())
    {
        return Err(format!(
            "nested contract manifest path has an empty component: {raw:?}"
        ));
    }
    let mut candidate = package_root.to_path_buf();
    for component in path.components() {
        match component {
            Component::Normal(name) => {
                candidate.push(name);
                match fs::symlink_metadata(&candidate) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return Err(format!(
                            "nested contract manifest path traverses a symlink: {raw}"
                        ));
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        return Err(format!(
                            "cannot inspect nested contract manifest {raw:?}: {error}"
                        ));
                    }
                }
            }
            Component::ParentDir => {
                candidate.pop();
            }
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => {
                return Err(format!(
                    "nested contract manifest path must be relative: {raw:?}"
                ));
            }
        }
    }
    let resolved = resolve_filesystem_path(package_root, raw, true)
        .map_err(|error| format!("cannot resolve nested contract manifest {raw:?}: {error}"))?;
    if !resolved.is_file() {
        return Err(format!(
            "nested contract manifest is not a regular file: {raw}"
        ));
    }
    Ok(resolved)
}

fn identity_path_resolver(value: &str) -> Result<String, String> {
    Ok(value.to_owned())
}

fn validate_directory_aliases(
    package_root: &Path,
    aliases: &BTreeMap<String, String>,
) -> Result<(), String> {
    for (name, raw_path) in aliases {
        let mut characters = name.chars();
        let valid_name = characters
            .next()
            .is_some_and(|first| first.is_ascii_alphabetic())
            && characters.all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '_' | '-')
            });
        if !valid_name {
            return Err(format!("invalid directory alias name: {name:?}"));
        }
        let resolved = resolve_filesystem_path(package_root, raw_path, true)?;
        if !resolved.is_dir() {
            return Err(format!(
                "directory alias @{name} does not name a directory: {raw_path}"
            ));
        }
    }
    Ok(())
}

fn resolve_directory_alias(
    raw: &str,
    aliases: &BTreeMap<String, String>,
) -> Result<String, String> {
    if !raw.starts_with('@') {
        return Ok(raw.to_owned());
    }
    let reference = &raw[1..];
    let (name, suffix) = reference.split_once('/').unwrap_or((reference, ""));
    let root = aliases
        .get(name)
        .ok_or_else(|| format!("unknown directory alias: @{name}"))?;
    if suffix.is_empty() {
        Ok(root.clone())
    } else {
        Ok(format!("{root}/{suffix}"))
    }
}

fn resolve_implementation_sources(
    package_root: &Path,
    declarations: &[String],
) -> Result<Vec<String>, String> {
    if declarations.is_empty() {
        return Err("implementation.sources must declare at least one directory".into());
    }
    let mut resolved = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for declaration in declarations {
        validate_package_path(declaration).map_err(|error| {
            format!("implementation.sources entry must be package-relative: {error}")
        })?;
        if declaration.contains(['*', '?', '[', ']']) || declaration.starts_with('@') {
            return Err(format!(
                "implementation.sources entry must be a literal contract-local directory: {declaration}"
            ));
        }
        let directory = package_root.join(declaration);
        if coverage_path_uses_symlink(package_root, &directory) {
            return Err(format!(
                "implementation.sources directory contains a symlink: {declaration}"
            ));
        }
        if !directory.is_dir() {
            return Err(format!(
                "implementation.sources entry is not a directory: {declaration}"
            ));
        }
        let before = resolved.len();
        let mut files = Vec::new();
        collect_coverage_directory_files(&directory, Path::new(declaration), &mut files).map_err(
            |error| {
                error
                    .to_string()
                    .replace("coverage_sources", "implementation.sources")
            },
        )?;
        files.sort();
        for file in files {
            let relative = file.to_string_lossy().replace('\\', "/");
            if seen.insert(relative.clone()) {
                resolved.push(relative);
            }
        }
        if resolved.len() == before {
            return Err(format!(
                "implementation.sources directory contains no files: {declaration}"
            ));
        }
    }
    resolved.sort();
    Ok(resolved)
}

fn load_interfaces(
    package_root: &Path,
    declarations: &[String],
) -> Result<BTreeMap<String, serde_json::Value>, String> {
    load_interfaces_with_schema(
        package_root,
        declarations,
        include_str!("../../../../schemas/public-interface.v1.schema.json"),
    )
}

fn load_interfaces_with_schema(
    package_root: &Path,
    declarations: &[String],
    schema_source: &str,
) -> Result<BTreeMap<String, serde_json::Value>, String> {
    if declarations.is_empty() {
        return Err("implementation.interface must declare at least one schema file".into());
    }
    let validator = compile_public_interface_schema(schema_source)?; // dataset-coverage-exclude: error is only possible if the embedded schema changes; unit tested
    let mut interfaces = BTreeMap::new();
    for declaration in declarations {
        validate_package_path(declaration).map_err(|error| {
            format!("implementation.interface path must stay inside the contract: {error}")
        })?;
        let path = package_root.join(declaration);
        if coverage_path_uses_symlink(package_root, &path) {
            return Err(format!(
                "implementation.interface path contains a symlink: {declaration}"
            ));
        }
        if !path.is_file() || path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            return Err(format!(
                "implementation.interface must name a JSON file: {declaration}"
            ));
        }
        let bytes = fs::read(&path).map_err(|error| {
            format!("cannot read implementation interface {declaration}: {error}")
        })?;
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
            format!("invalid JSON in implementation interface {declaration}: {error}")
        })?;
        validator.validate(&value).map_err(|error| {
            format!("implementation interface {declaration} does not match schema: {error}")
        })?;
        interfaces.insert(declaration.clone(), value);
    }
    Ok(interfaces)
}

// The only production input is an embedded, version-controlled schema. Its
// parse/compile failures cannot be produced by dataset entries, so keep these
// defensive errors out of dataset coverage and verify them in unit tests.
fn compile_public_interface_schema(source: &str) -> Result<jsonschema::Validator, String> {
    let schema: serde_json::Value = serde_json::from_str(source)
        .map_err(|error| format!("cannot parse public interface schema: {error}"))?; // dataset-coverage-exclude: consumer input cannot replace the embedded schema; dataset-coverage-exclude-line
    let validator = jsonschema::validator_for(&schema)
        .map_err(|error| format!("cannot compile public interface schema: {error}"))?; // dataset-coverage-exclude: consumer input cannot replace the embedded schema; dataset-coverage-exclude-line
    Ok(validator)
}

fn coverage_path_uses_symlink(package_root: &Path, candidate: &Path) -> bool {
    let relative = candidate.strip_prefix(package_root).unwrap_or(candidate);
    let mut current = package_root.to_path_buf();
    for component in relative.components() {
        current.push(component);
        if fs::symlink_metadata(&current).is_ok_and(|metadata| metadata.file_type().is_symlink()) {
            return true;
        }
    }
    false
}

fn collect_coverage_directory_files(
    directory: &Path,
    relative_directory: &Path,
    files: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    let entries = read_coverage_directory_entries(directory)?; // dataset-coverage-exclude: host read errors are not reliably triggerable through the manifest API
    for entry in entries {
        let path = entry.path();
        let relative_path = relative_directory.join(entry.file_name());
        if path.is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!(
                    "implementation.sources directory contains a symlink: {}",
                    path.display()
                ),
            ));
        } else if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "__pycache__") {
                continue;
            }
            collect_coverage_directory_files(&path, &relative_path, files)?;
        } else if path.is_file() {
            let is_python_bytecode = path
                .extension()
                .is_some_and(|extension| matches!(extension.to_str(), Some("pyc" | "pyo")));
            if !is_python_bytecode {
                files.push(relative_path);
            }
        }
    }
    files.sort();
    files.dedup();
    Ok(())
}

// An individual directory iteration error is a host I/O failure that cannot
// be triggered reliably by a dataset. It is covered by dedicated unit tests;
// directory traversal and its observable errors remain part of dataset
// coverage in collect_coverage_directory_files.
fn read_coverage_directory_entries(directory: &Path) -> std::io::Result<Vec<fs::DirEntry>> {
    fs::read_dir(directory)?.collect() // dataset-coverage-exclude: host read errors are covered by unit tests
}

pub fn validate_package_path(raw: &str) -> Result<(), String> {
    if raw.contains('\\') || Path::new(raw).is_absolute() {
        return Err(format!("manifest path must be package-relative: {raw:?}"));
    }
    let mut parts = Path::new(raw).components();
    let first = parts
        .next()
        .ok_or_else(|| format!("manifest path has no components: {raw:?}"))?;
    if !matches!(first, Component::Normal(_))
        || raw
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err(format!("manifest path must stay within the package: {raw}"));
    }
    if raw.split('/').next().is_some_and(|part| part.contains(':')) {
        return Err(format!(
            "manifest path must not contain a drive prefix: {raw}"
        ));
    }
    Ok(())
}

/// Resolve a filesystem policy entry relative to a contract's source directory,
/// or accept an absolute host path. Unlike files named by `files`, filesystem
/// entries may intentionally refer to shared files outside the contract.
pub fn resolve_filesystem_path(
    package_root: &Path,
    raw: &str,
    must_exist: bool,
) -> Result<PathBuf, String> {
    if raw.is_empty() || raw.contains('\0') {
        return Err(format!("invalid filesystem path: {raw:?}"));
    }
    let path = Path::new(raw);
    let explicitly_external = path.is_absolute() || relative_path_leaves_package(path);
    if must_exist {
        let candidate = if path.is_absolute() {
            path.to_path_buf()
        } else {
            package_root.join(path)
        };
        let resolved = candidate
            .canonicalize()
            .map_err(|error| format!("cannot resolve filesystem path {raw:?}: {error}"))?;
        if !explicitly_external && !resolved.starts_with(package_root) {
            return Err(format!(
                "filesystem path escapes its package through a symlink: {raw}"
            ));
        }
        return Ok(resolved);
    }

    let mut ancestor = if path.is_absolute() {
        PathBuf::new()
    } else {
        package_root.to_path_buf()
    };
    let mut missing_components = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir | Component::Prefix(_) => ancestor.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if missing_components.pop().is_none() {
                    ancestor.pop();
                }
            }
            Component::Normal(name) => {
                if !missing_components.is_empty() {
                    missing_components.push(name.to_os_string());
                    continue;
                }
                let next = ancestor.join(name);
                match fs::symlink_metadata(&next) {
                    Ok(_) => {
                        ancestor = next.canonicalize().map_err(|error| {
                            format!("cannot resolve filesystem path {raw:?}: {error}")
                        })?;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        missing_components.push(name.to_os_string());
                    }
                    Err(error) => {
                        return Err(format!("cannot inspect filesystem path {raw:?}: {error}"));
                    }
                }
            }
        }
    }
    let mut resolved = ancestor;
    for component in missing_components {
        resolved.push(component);
    }
    if !explicitly_external && !resolved.starts_with(package_root) {
        return Err(format!(
            "filesystem path escapes its package through a symlink: {raw}"
        ));
    }
    Ok(resolved)
}

fn relative_path_leaves_package(path: &Path) -> bool {
    let mut depth = 0usize;
    for component in path.components() {
        match component {
            Component::Normal(_) => depth += 1,
            Component::ParentDir => {
                if depth == 0 {
                    return true;
                }
                depth -= 1;
            }
            Component::CurDir | Component::RootDir | Component::Prefix(_) => {}
        }
    }
    false
}

pub fn is_allowed(path: &str, allowed: &[String]) -> bool {
    allowed.iter().any(|entry| {
        path == entry
            || path
                .strip_prefix(entry)
                .is_some_and(|suffix| suffix.starts_with('/'))
    })
}

fn canonicalize_path(path: &Path) -> Result<PathBuf, String> {
    path.canonicalize().map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        collect_coverage_directory_files, compile_public_interface_schema, is_allowed,
        read_coverage_directory_entries, resolve_implementation_sources, validate_package_path,
        ManifestPlan,
    };
    use std::path::Path;

    fn package() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("dataset.json"), "{}\n").unwrap();
        std::fs::create_dir_all(temp.path().join("src/nested")).unwrap();
        std::fs::write(temp.path().join("src/z.py"), "def z(): return 1\n").unwrap();
        std::fs::write(temp.path().join("src/nested/a.py"), "def a(): return 1\n").unwrap();
        std::fs::write(temp.path().join("public-interface.json"), r#"{"interface":{"functions":{"add":{"parameters":{"a":"number"},"returns":"number"}}}}"#).unwrap();
        temp
    }

    const VALID: &str = "version: '1'\nname: sample\ndatasets: [dataset.json]\nimplementation: {sources: [src], interface: [public-interface.json]}\nfilesystem: {read: [dataset.json, src], write: [reports/deep]}\n";

    fn write_manifest(root: &Path, text: &str) {
        std::fs::write(root.join("contract.yaml"), text).unwrap();
    }

    #[test]
    fn package_paths_reject_escape_and_absolute_paths() {
        assert!(validate_package_path("nested/data.json").is_ok());
        assert!(validate_package_path("../secret").is_err());
        assert!(validate_package_path("/outside/private.txt").is_err());
        assert!(validate_package_path("").is_err());
        assert!(validate_package_path("a\\b").is_err());
        assert!(validate_package_path("a//b").is_err());
        assert!(validate_package_path("a/./b").is_err());
        assert!(validate_package_path("C:/secret").is_err());
    }

    #[test]
    fn read_allowlist_matches_path_components() {
        let allowed = vec!["data".to_string()];
        assert!(is_allowed("data", &allowed));
        assert!(is_allowed("data/input.json", &allowed));
        assert!(!is_allowed("database/input.json", &allowed));
        assert!(!is_allowed("elsewhere", &allowed));
    }

    #[test]
    fn manifest_resolves_only_contract_local_implementation_directories() {
        let temp = package();
        write_manifest(temp.path(), VALID);
        let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        assert_eq!(plan.manifest.version, "1");
        assert_eq!(
            plan.manifest.coverage_sources,
            vec!["src/nested/a.py", "src/z.py"]
        );
        assert!(plan.interfaces.contains_key("public-interface.json"));

        for invalid_sources in ["[src/a.py]", "[src/*.py]", "[../outside]", "['@source']"] {
            let invalid = VALID.replace("[src]", invalid_sources);
            write_manifest(temp.path(), &invalid);
            assert!(
                ManifestPlan::load(&temp.path().join("contract.yaml")).is_err(),
                "accepted {invalid_sources}"
            );
        }
        let legacy = VALID.replace(
            "implementation: {sources: [src], interface: [public-interface.json]}\n",
            "coverage_sources: [src]\n",
        );
        write_manifest(temp.path(), &legacy);
        assert!(ManifestPlan::load(&temp.path().join("contract.yaml"))
            .unwrap_err()
            .contains("coverage_sources is no longer supported"));
    }

    #[test]
    fn setup_paths_are_validated_on_the_original_manifest_plan() {
        let temp = package();
        let manifest = VALID
            .replace(
                "filesystem: {read: [dataset.json, src], write: [reports/deep]}\n",
                "language_adapter: node_modules/runtime.yaml\nexecution: {setup: [npm, install], command: [node, test.js]}\nfilesystem: {read: [dataset.json, src, node_modules], write: [reports/deep]}\n",
            );
        write_manifest(temp.path(), &manifest);

        let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        assert!(plan.validate_setup_paths().is_err());

        // Validation uses the original parsed plan, not a second manifest read.
        std::fs::write(temp.path().join("contract.yaml"), "not valid YAML: [").unwrap();

        let runtime = temp.path().join("node_modules/runtime.yaml");
        std::fs::create_dir_all(runtime.parent().unwrap()).unwrap();
        std::fs::write(
            &runtime,
            "version: 1\nfilesystem: {read: [adapter.js], write: []}\nenvironment: {assignments: [{name: OPEN_CONTRACT_LANGUAGE_ENTRYPOINT, package_path: adapter.js}]}\n",
        )
        .unwrap();
        assert!(plan.validate_setup_paths().is_ok());
    }

    #[test]
    fn bootstrap_manifest_needs_only_implementation_sources() {
        let temp = package();
        let minimal = VALID.replace(", interface: [public-interface.json]", "");
        write_manifest(temp.path(), &minimal);
        let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        assert_eq!(
            plan.manifest.coverage_sources,
            vec!["src/nested/a.py", "src/z.py"]
        );
        assert!(plan.interfaces.is_empty());

        let explicitly_empty = minimal.replace("sources: [src]", "sources: [src], interface: []");
        write_manifest(temp.path(), &explicitly_empty);
        assert!(ManifestPlan::load(&temp.path().join("contract.yaml"))
            .unwrap_err()
            .contains("implementation.interface must declare at least one schema file"));
    }

    #[test]
    fn manifest_requires_and_validates_interface_json() {
        let temp = package();
        let missing = VALID.replace(
            "interface: [public-interface.json]",
            "interface: [missing.json]",
        );
        write_manifest(temp.path(), &missing);
        assert!(ManifestPlan::load(&temp.path().join("contract.yaml")).is_err());

        std::fs::write(
            temp.path().join("public-interface.json"),
            r#"{"interface":{"functions":{"add":{"parameters":{},"returns":"unknown"}}}}"#,
        )
        .unwrap();
        write_manifest(temp.path(), VALID);
        assert!(ManifestPlan::load(&temp.path().join("contract.yaml"))
            .unwrap_err()
            .contains("does not match schema"));
    }

    #[test]
    fn embedded_interface_schema_compiler_reports_parse_and_schema_errors() {
        assert!(compile_public_interface_schema("{")
            .err()
            .unwrap()
            .contains("cannot parse public interface schema"));
        assert!(
            compile_public_interface_schema(r#"{"type":"not-a-json-schema-type"}"#)
                .err()
                .unwrap()
                .contains("cannot compile public interface schema")
        );
    }

    #[test]
    fn directory_reader_reports_host_io_errors() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("not-a-directory");
        std::fs::write(&file, "content").unwrap();
        assert!(read_coverage_directory_entries(&file).is_err());
    }

    #[test]
    fn private_source_enumeration_rejects_globs_and_unreadable_directories() {
        let temp = package();
        assert!(
            resolve_implementation_sources(temp.path(), &["src/*.py".to_string()])
                .unwrap_err()
                .contains("literal contract-local directory")
        );

        let mut files = Vec::new();
        assert!(collect_coverage_directory_files(
            &temp.path().join("dataset.json"),
            Path::new("dataset.json"),
            &mut files
        )
        .is_err());
    }

    #[test]
    fn manifest_metadata_is_optional_and_preserved() {
        let temp = package();
        write_manifest(temp.path(), VALID);
        assert_eq!(
            ManifestPlan::load(&temp.path().join("contract.yaml"))
                .unwrap()
                .manifest
                .metadata,
            None
        );
        let with_metadata =
            VALID.replace("filesystem:", "metadata: {owner: platform}\nfilesystem:");
        write_manifest(temp.path(), &with_metadata);
        assert_eq!(
            ManifestPlan::load(&temp.path().join("contract.yaml"))
                .unwrap()
                .manifest
                .metadata
                .unwrap()["owner"],
            "platform"
        );
    }

    #[cfg(unix)]
    #[test]
    fn implementation_directories_reject_symlinks() {
        let temp = package();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.py"), "x = 1\n").unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("secret.py"),
            temp.path().join("src/linked.py"),
        )
        .unwrap();
        write_manifest(temp.path(), VALID);
        assert!(ManifestPlan::load(&temp.path().join("contract.yaml"))
            .unwrap_err()
            .contains("symlink"));
    }
}
