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
    #[serde(default)]
    pub language_adapter: Option<String>,
    pub filesystem: FileSystem,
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
    pub command: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileSystem {
    pub read: Vec<String>,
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
}

impl ManifestPlan {
    pub fn load(path: impl AsRef<Path>) -> Result<Self, String> {
        Self::load_path(path.as_ref())
    }

    fn load_path(path: &Path) -> Result<Self, String> {
        let manifest_path = canonicalize_path(path)?;
        let mut package_root = manifest_path.clone();
        package_root.pop();
        let mut manifest: Manifest =
            serde_yaml::from_slice(&fs::read(&manifest_path).map_err(|e| e.to_string())?)
                .map_err(|e| format!("invalid manifest: {e}"))?;
        if manifest.version != "1" {
            return Err("manifest version must be '1'".into());
        }
        if manifest.name.trim().is_empty() {
            return Err("manifest name must be non-empty".into());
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
        let resolved_read_paths = remove_dataset_files_from_filesystem_policy(
            &package_root,
            &manifest.datasets,
            &mut manifest.filesystem,
        )?;
        manifest.coverage_sources = resolve_coverage_sources(
            &package_root,
            &manifest.coverage_sources,
            &manifest.directories,
        )?;
        if !manifest.minimum_coverage_percent.is_finite()
            || !(0.0..=100.0).contains(&manifest.minimum_coverage_percent)
        {
            return Err("minimum_coverage_percent must be between 0 and 100".into());
        }
        if let Some(execution) = &manifest.execution {
            if execution.command.is_empty() || execution.command[0].trim().is_empty() {
                return Err("manifest execution command must not be empty".into());
            }
        }
        let language_adapter = manifest
            .language_adapter
            .as_deref()
            .map(|path| resolve_filesystem_path(&package_root, path, true))
            .transpose()?;
        if let Some(path) = &language_adapter {
            if !path.is_file() {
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
            let resolved = resolve_nested_manifest_path(&package_root, nested_manifest)?;
            if !resolved_read_paths
                .iter()
                .any(|read_path| resolved.starts_with(read_path))
            {
                return Err(format!(
                    "nested contract manifest is not readable: {nested_manifest}"
                ));
            }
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
            let resolved = resolve_filesystem_path(package_root, &entry, permission == "read")?;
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

fn resolve_coverage_sources(
    package_root: &Path,
    declarations: &[String],
    aliases: &BTreeMap<String, String>,
) -> Result<Vec<String>, String> {
    let mut glob_matches = |absolute_pattern: &str, pattern: &str| {
        let paths = glob::glob(absolute_pattern)
            .map_err(|error| format!("invalid coverage_sources glob {pattern:?}: {error}"))?;
        let mut paths = paths.map(|path| path.map_err(Box::<dyn std::error::Error>::from));
        collect_coverage_glob_matches(&mut paths, pattern)
    };
    resolve_coverage_sources_with_glob_matches(
        package_root,
        declarations,
        aliases,
        &mut glob_matches,
    )
}

fn resolve_coverage_sources_with_glob_matches(
    package_root: &Path,
    declarations: &[String],
    aliases: &BTreeMap<String, String>,
    glob_matches: &mut dyn FnMut(&str, &str) -> Result<Vec<PathBuf>, String>,
) -> Result<Vec<String>, String> {
    let mut resolved = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for declaration in declarations {
        let pattern = resolve_directory_alias(declaration, aliases)?;
        if Path::new(&pattern).is_absolute() {
            return Err(format!(
                "coverage_sources path must be package-relative: {pattern}"
            ));
        }
        let absolute_pattern = package_root.join(&pattern);
        if coverage_path_uses_symlink(package_root, &absolute_pattern) {
            return Err(format!(
                "coverage_sources path contains a symlink: {pattern}"
            ));
        }
        let directory_source = absolute_pattern.is_dir();
        let mut matches = if directory_source {
            let canonical_root = absolute_pattern
                .canonicalize()
                .unwrap_or(absolute_pattern.clone());
            if !canonical_root.starts_with(package_root) {
                return Err(format!(
                    "coverage_sources path escapes its package: {pattern}"
                ));
            }
            let mut files = Vec::new();
            collect_coverage_directory_files(&canonical_root, &mut files)?;
            files
        } else {
            let absolute_pattern = absolute_pattern.to_string_lossy().into_owned();
            glob_matches(&absolute_pattern, &pattern)?
        };
        matches.sort();
        if matches.is_empty() {
            return Err(format!(
                "coverage_sources entry matched no files: {pattern}"
            ));
        }
        for matched in matches {
            let canonical = if directory_source {
                matched.clone()
            } else {
                let raw_match = matched
                    .strip_prefix(package_root)
                    .unwrap_or(&matched)
                    .to_string_lossy();
                resolve_filesystem_path(package_root, &raw_match, true)?
            };
            if coverage_path_uses_symlink(package_root, &matched) {
                return Err(format!(
                    "coverage_sources path contains a symlink: {pattern}"
                ));
            }
            if !canonical.is_file() {
                return Err(format!(
                    "coverage_sources entry is not a regular file: {pattern}"
                ));
            }
            let relative = matched
                .components()
                .skip(package_root.components().count())
                .collect::<PathBuf>()
                .to_string_lossy()
                .replace('\\', "/");
            if seen.insert(relative.clone()) {
                resolved.push(relative);
            }
        }
    }
    Ok(resolved)
}

fn collect_coverage_glob_matches(
    matches: &mut dyn Iterator<Item = Result<PathBuf, Box<dyn std::error::Error>>>,
    pattern: &str,
) -> Result<Vec<PathBuf>, String> {
    matches
        .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()
        .map_err(|error| format!("cannot expand coverage_sources glob {pattern:?}: {error}"))
}

#[cfg(coverage)]
#[doc(hidden)]
pub fn coverage_error_paths_are_rejected(
    package_root: &Path,
    expect_directory_error: bool,
) -> bool {
    let mut matches = std::iter::once(Err(Box::new(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "permission denied",
    )) as Box<dyn std::error::Error>));
    let enumeration_error_rejected =
        collect_coverage_glob_matches(&mut matches, "src/*.rs").is_err();
    let mut glob_matches = |_absolute_pattern: &str, _pattern: &str| {
        Err("synthetic glob enumeration failure".to_string())
    };
    let resolver_error_rejected = resolve_coverage_sources_with_glob_matches(
        package_root,
        &["support/*.py".to_string()],
        &BTreeMap::new(),
        &mut glob_matches,
    )
    .is_err();
    let mut files = Vec::new();
    let directory_result =
        collect_coverage_directory_files(&package_root.join("support"), &mut files);
    let directory_error_handled = if expect_directory_error {
        directory_result.is_err()
    } else {
        directory_result.is_ok() && !files.is_empty()
    };
    enumeration_error_rejected && resolver_error_rejected && directory_error_handled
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
    files: &mut Vec<PathBuf>,
) -> Result<(), String> {
    let entries = fs::read_dir(directory).map_err(|error| {
        format!(
            "cannot read coverage_sources directory {}: {error}",
            directory.display()
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            format!(
                "cannot read coverage_sources directory entry in {}: {error}",
                directory.display()
            )
        })?;
        let path = entry.path();
        if path.is_symlink() {
            return Err(format!(
                "coverage_sources directory contains a symlink: {}",
                path.display()
            ));
        } else if path.is_dir() {
            if path.file_name().is_some_and(|name| name == "__pycache__") {
                continue;
            }
            collect_coverage_directory_files(&path, files)?;
        } else if path.is_file() {
            let is_python_bytecode = path
                .extension()
                .is_some_and(|extension| matches!(extension.to_str(), Some("pyc" | "pyo")));
            if !is_python_bytecode {
                files.push(path);
            }
        }
    }
    files.sort();
    files.dedup();
    Ok(())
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
        canonicalize_path, collect_coverage_glob_matches, is_allowed, validate_package_path,
        ManifestPlan,
    };
    use std::path::Path;

    fn package() -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join("dataset.json"), "{}").unwrap();
        std::fs::write(
            temp.path().join("validator.py"),
            "def validate(x): return x\n",
        )
        .unwrap();
        temp
    }

    fn write_manifest(root: &Path, text: &str) {
        std::fs::write(root.join("contract.yaml"), text).unwrap();
    }

    const VALID: &str = "version: '1'\nname: sample\ndatasets: [dataset.json]\ncoverage_sources: [validator.py]\nfilesystem: {read: [dataset.json, validator.py], write: [reports/deep]}\n";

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
        assert!(canonicalize_path(Path::new("missing-path-for-canonicalization")).is_err());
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
    fn manifest_plan_loads_valid_packages_and_rejects_invalid_boundaries() {
        let temp = package();
        write_manifest(temp.path(), VALID);
        let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        assert_eq!(plan.manifest.name, "sample");
        assert!(plan
            .package_root
            .join("reports/deep")
            .starts_with(&plan.package_root));

        for invalid in [
            VALID.replace("version: '1'", "version: '2'"),
            VALID.replace("name: sample", "name: '  '"),
            VALID.replace("read: [dataset.json, validator.py]", "read: [missing.json]"),
            VALID.replace("read: [dataset.json, validator.py]", "read: [dataset.json]"),
            VALID.replace("datasets: [dataset.json]", "datasets: [missing.json]"),
            VALID
                .replace("datasets: [dataset.json]", "datasets: [../escape]")
                .replace("read: [dataset.json, validator.py]", "read: [validator.py]"),
            "not: [valid: yaml".to_string(),
        ] {
            write_manifest(temp.path(), &invalid);
            assert!(ManifestPlan::load(&temp.path().join("contract.yaml")).is_err());
        }

        let directory = temp.path().join("dataset-dir");
        std::fs::create_dir(&directory).unwrap();
        let directory_manifest = VALID
            .replace("datasets: [dataset.json]", "datasets: [dataset-dir]")
            .replace(
                "read: [dataset.json, validator.py]",
                "read: [dataset-dir, validator.py]",
            );
        write_manifest(temp.path(), &directory_manifest);
        assert!(ManifestPlan::load(&temp.path().join("contract.yaml")).is_err());

        assert!(ManifestPlan::load(&temp.path().join("missing.yaml")).is_err());
        assert!(ManifestPlan::load(temp.path()).is_err());

        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("secret"), "secret").unwrap();
            std::os::unix::fs::symlink(outside.path(), temp.path().join("outside-dir")).unwrap();
            std::os::unix::fs::symlink(outside.path().join("secret"), temp.path().join("escape"))
                .unwrap();
            let symlink_manifest = VALID.replace("dataset.json", "escape");
            write_manifest(temp.path(), &symlink_manifest);
            assert!(ManifestPlan::load(&temp.path().join("contract.yaml")).is_err());

            let write_escape =
                VALID.replace("write: [reports/deep]", "write: [outside-dir/new-file]");
            write_manifest(temp.path(), &write_escape);
            assert!(ManifestPlan::load(&temp.path().join("contract.yaml")).is_err());
        }
    }

    #[test]
    fn manifest_metadata_is_optional_and_preserved_without_interpretation() {
        let temp = package();
        write_manifest(temp.path(), VALID);
        let without_metadata = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        assert_eq!(without_metadata.manifest.metadata, None);

        let with_metadata = VALID.replace(
            "filesystem:",
            "metadata: {schema_sources: [contracts/a/schema, contracts/b/schema], owner: {team: platform, enabled: true, limits: [1, 2]}}\nfilesystem:",
        );
        write_manifest(temp.path(), &with_metadata);
        let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        let metadata = plan.manifest.metadata.unwrap();
        assert_eq!(
            metadata["schema_sources"],
            serde_json::json!(["contracts/a/schema", "contracts/b/schema"])
        );
        assert_eq!(
            metadata["owner"],
            serde_json::json!({"team": "platform", "enabled": true, "limits": [1, 2]})
        );
    }

    #[test]
    fn coverage_threshold_defaults_to_100_and_rejects_out_of_range_values() {
        let temp = package();
        write_manifest(temp.path(), VALID);
        let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        assert_eq!(plan.manifest.minimum_coverage_percent, 100.0);

        write_manifest(
            temp.path(),
            &VALID.replace(
                "datasets: [dataset.json]",
                "datasets: [dataset.json]\nminimum_coverage_percent: 101",
            ),
        );
        assert!(ManifestPlan::load(&temp.path().join("contract.yaml"))
            .unwrap_err()
            .contains("minimum_coverage_percent"));
    }

    #[test]
    fn legacy_nested_coverage_threshold_is_rejected() {
        let temp = package();
        write_manifest(
            temp.path(),
            &VALID.replace(
                "datasets: [dataset.json]",
                "datasets: [dataset.json]\ncoverage: {minimum_line_percent: 100}",
            ),
        );
        let error = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap_err();
        assert!(error.contains("unknown field `coverage`"));
    }

    #[test]
    fn one_coverage_threshold_is_loaded_for_every_metric() {
        let temp = package();
        write_manifest(
            temp.path(),
            &VALID.replace(
                "datasets: [dataset.json]",
                "datasets: [dataset.json]\nminimum_coverage_percent: 90",
            ),
        );
        let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        assert_eq!(plan.manifest.minimum_coverage_percent, 90.0);
    }

    #[test]
    fn coverage_sources_keep_literals_and_expand_globs_in_sorted_order() {
        let temp = package();
        let source_dir = temp.path().join("src");
        std::fs::create_dir_all(source_dir.join("internal")).unwrap();
        std::fs::write(source_dir.join("z.rs"), "pub fn z() {}\n").unwrap();
        std::fs::write(source_dir.join("a.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(source_dir.join("internal/helper.rs"), "fn helper() {}\n").unwrap();
        let manifest = "version: '1'\nname: sources\ndatasets: [dataset.json]\ncoverage_sources: [src/**/*.rs]\nfilesystem: {read: [dataset.json, src], write: []}\n";
        write_manifest(temp.path(), manifest);

        let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        assert_eq!(
            plan.manifest.coverage_sources,
            vec!["src/a.rs", "src/internal/helper.rs", "src/z.rs"]
        );
    }

    #[test]
    fn coverage_glob_enumeration_errors_are_reported() {
        let mut matches = vec![Err(Box::new(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "permission denied",
        )) as Box<dyn std::error::Error>)]
        .into_iter();
        let error = collect_coverage_glob_matches(&mut matches, "src/*.rs").unwrap_err();

        assert!(error.contains("cannot expand coverage_sources glob"));
        assert!(error.contains("permission denied"));
    }

    #[test]
    fn coverage_sources_recursively_expand_directories_in_sorted_order() {
        let temp = package();
        let source_dir = temp.path().join("src");
        std::fs::create_dir_all(source_dir.join("nested")).unwrap();
        std::fs::write(source_dir.join("z.py"), "def z(): return 1\n").unwrap();
        std::fs::write(source_dir.join("nested/a.py"), "def a(): return 1\n").unwrap();
        let manifest = "version: '1'\nname: sources\ndatasets: [dataset.json]\ncoverage_sources: [src]\nfilesystem: {read: [dataset.json, src], write: []}\n";
        write_manifest(temp.path(), manifest);

        let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        assert_eq!(
            plan.manifest.coverage_sources,
            vec!["src/nested/a.py", "src/z.py"]
        );
    }

    #[test]
    fn coverage_directory_read_errors_are_not_silently_ignored() {
        let temp = package();
        let missing = temp.path().join("src/missing");
        let error = super::collect_coverage_directory_files(&missing, &mut Vec::new())
            .expect_err("missing coverage directories must fail closed");

        assert!(error.contains("cannot read coverage_sources directory"));
    }

    #[test]
    fn manifest_dataset_is_removed_from_exact_filesystem_permissions() {
        let temp = package();
        let manifest = "version: '1'\nname: sample\ndatasets: [dataset.json]\ncoverage_sources: [src]\nfilesystem: {read: [dataset.json, validator.py, src], write: [dataset.json]}\n";
        std::fs::create_dir(temp.path().join("src")).unwrap();
        std::fs::write(temp.path().join("src/api.py"), "def api(): return 1\n").unwrap();
        write_manifest(temp.path(), manifest);

        let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        assert_eq!(plan.manifest.filesystem.read, vec!["validator.py", "src"]);
        assert!(plan.manifest.filesystem.write.is_empty());
    }

    #[test]
    fn manifest_dataset_cannot_be_exposed_through_parent_filesystem_paths() {
        let temp = package();
        std::fs::create_dir(temp.path().join("src")).unwrap();
        std::fs::write(temp.path().join("src/api.py"), "def api(): return 1\n").unwrap();
        for (read, write) in [("[.]", "[]"), ("[validator.py]", "[.]"), ("[data]", "[]")] {
            let manifest = format!("version: '1'\nname: sample\ndatasets: [data/dataset.json]\ncoverage_sources: [src]\nfilesystem: {{read: {read}, write: {write}}}\n");
            std::fs::create_dir_all(temp.path().join("data")).unwrap();
            std::fs::write(temp.path().join("data/dataset.json"), "{}\n").unwrap();
            write_manifest(temp.path(), &manifest);
            let error = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap_err();
            assert!(error.contains("exposes a declared dataset"), "{error}");
        }
    }

    #[test]
    fn coverage_sources_include_only_declared_literal_sources() {
        let temp = package();
        let source_dir = temp.path().join("src");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::write(source_dir.join("public.rs"), "pub fn api() {}\n").unwrap();
        std::fs::write(source_dir.join("helper.rs"), "fn helper() {}\n").unwrap();
        let manifest = "version: '1'\nname: sources\ndatasets: [dataset.json]\ncoverage_sources: [src/public.rs]\nfilesystem: {read: [dataset.json, src], write: []}\n";
        write_manifest(temp.path(), manifest);

        let plan = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap();
        assert_eq!(plan.manifest.coverage_sources, vec!["src/public.rs"]);
    }

    #[test]
    fn coverage_source_glob_must_match_at_least_one_file() {
        let temp = package();
        let manifest = "version: '1'\nname: sources\ndatasets: [dataset.json]\ncoverage_sources: [src/**/*.rs]\nfilesystem: {read: [dataset.json, src], write: []}\n";
        std::fs::create_dir(temp.path().join("src")).unwrap();
        write_manifest(temp.path(), manifest);

        let error = ManifestPlan::load(&temp.path().join("contract.yaml")).unwrap_err();
        assert!(error.contains("coverage_sources entry matched no files"));
    }

    #[test]
    fn manifest_contract_dataset_exercises_path_validation() {
        validate_package_path("data/input.json").unwrap();
        assert!(validate_package_path("../outside.json").is_err());
    }
}
