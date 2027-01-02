//! Rust implementation of the Open Contract language batch protocol.
//!
//! The runner owns isolation, dataset flattening, expected-value comparison,
//! and predicates. A Rust contract calls [`run_dataset`] from its own command
//! and supplies the validator function it wants invoked for every request.

use serde_json::{json, Value};
use std::collections::HashMap;
#[cfg(coverage)]
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[cfg(any(coverage, test))]
fn resolve_tool_path(
    configured: Option<&std::ffi::OsStr>,
    fallback: &str,
    package_root: &std::path::Path,
    search_path: Option<&std::ffi::OsStr>,
) -> std::path::PathBuf {
    let configured_path = configured.map(std::path::Path::new);
    if let Some(path) = configured_path {
        if path.is_absolute() || path.components().count() > 1 {
            return if path.is_absolute() {
                path.to_path_buf()
            } else {
                package_root.join(path)
            };
        }
        if let Some(found) = find_tool_on_path(path, search_path) {
            return found;
        }
        return package_root.join(path);
    }

    let fallback_path = std::path::Path::new(fallback);
    find_tool_on_path(fallback_path, search_path)
        .unwrap_or_else(|| package_root.join(fallback_path))
}

#[cfg(any(coverage, test))]
fn find_tool_on_path(
    executable: &std::path::Path,
    search_path: Option<&std::ffi::OsStr>,
) -> Option<std::path::PathBuf> {
    if executable.is_absolute() || executable.components().count() > 1 {
        return executable.is_file().then(|| executable.to_path_buf());
    }
    std::env::split_paths(search_path?)
        .map(|directory| directory.join(executable))
        .find(|candidate| candidate.is_file())
}

/// LLVM profile snapshots shared with Rust bootstrap dataset coverage.
#[cfg(coverage)]
pub mod coverage_snapshot;

/// Mutable state shared by calls in one dataset case. It is isolated from all
/// other cases and can be safely shared by adjacent parallel calls.
#[derive(Clone)]
pub struct CallContext {
    pub dataset_id: Option<String>,
    pub case_id: String,
    pub step_id: Option<String>,
    pub fixture: Option<String>,
    pub case_fixture: Option<String>,
    pub parallel: bool,
    pub input: Value,
    pub state: Arc<Mutex<Value>>,
}

pub type Transform = dyn Fn(Value) -> Result<Value, String> + Sync;
pub type FunctionWrapper =
    dyn Fn(&str, &Value, &Transform, &CallContext) -> Result<Value, String> + Sync;
pub type FixtureRunner = dyn Fn(&str, &CallContext) -> Result<(), String> + Sync;

/// Invoke a Rust validator for each flattened request and return the adapter
/// protocol object expected by the Open Contract runner. The callback receives
/// the real input and a context containing case/step identity and optional
/// setup metadata. Parallel steps in one adjacent group run concurrently.
pub fn run_dataset(
    request: &Value,
    validate: impl Fn(&Value, &Value) -> Result<Value, String> + Sync,
) -> Result<Value, String> {
    run_interface_dataset(request, |_, input, _, context| {
        validate(
            input,
            &json!({
                "dataset_id": context.dataset_id,
                "case_id": context.case_id,
                "step_id": context.step_id,
                "setup": context.fixture,
                "parallel": context.parallel,
            }),
        )
    })
}

/// Execute callable-interface requests with caller-provided dispatch.
pub fn run_interface_dataset(
    request: &Value,
    function_wrapper: impl Fn(&str, &Value, &Transform, &CallContext) -> Result<Value, String> + Sync,
) -> Result<Value, String> {
    run_dataset_with_fixtures(request, function_wrapper, None, &|value| Ok(value), None)
}

pub fn run_dataset_with_fixtures(
    request: &Value,
    function_wrapper: impl Fn(&str, &Value, &Transform, &CallContext) -> Result<Value, String> + Sync,
    fixture_runner: Option<&FixtureRunner>,
    transform: &Transform,
    dispose_case: Option<&(dyn Fn(&CallContext) -> Result<(), String> + Sync)>,
) -> Result<Value, String> {
    let requests = request
        .get("requests")
        .and_then(Value::as_array)
        .ok_or_else(|| "batch request must contain a requests array".to_string())?;
    let invocation_root = std::env::current_dir()
        .map_err(|error| format!("cannot read contract working directory: {error}"))?;
    let package = request
        .get("package")
        .and_then(Value::as_str)
        .unwrap_or(".");
    let package_root = invocation_root
        .join(package)
        .canonicalize()
        .map_err(|error| format!("cannot resolve contract package {package:?}: {error}"))?;
    if !package_root.starts_with(&invocation_root) {
        return Err("contract package path escaped the staged root".into());
    }
    let coverage_sources: Vec<String> = request
        .get("coverage_sources")
        .and_then(Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    #[cfg(not(coverage))]
    if request.get("coverage_html_directory").is_some() {
        return Err(
            "Rust adapter coverage HTML requires -Cinstrument-coverage and --cfg coverage".into(),
        );
    }
    #[cfg(coverage)]
    let coverage_html_directory = request
        .get("coverage_html_directory")
        .and_then(Value::as_str)
        .map(PathBuf::from);

    let mut results = Vec::with_capacity(requests.len());
    let collect_fingerprints = request
        .get("coverage_fingerprints")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    #[cfg(coverage)]
    let mut snapshots = Vec::with_capacity(if collect_fingerprints {
        requests.len()
    } else {
        1
    });
    for item in requests {
        item.get("key")
            .ok_or_else(|| "batch request entry is missing key".to_string())?;
        item.get("input")
            .ok_or_else(|| "batch request entry is missing input".to_string())?;
    }
    let mut index = 0;
    let mut states: HashMap<(Option<String>, String), Arc<Mutex<Value>>> = HashMap::new();
    let mut initialized = std::collections::HashSet::new();
    let mut remaining = HashMap::new();
    for item in requests {
        let identity = (
            item["key"]["dataset_id"].as_str().map(str::to_owned),
            item["key"]["case_id"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
        );
        *remaining.entry(identity).or_insert(0usize) += 1;
    }
    while index < requests.len() {
        let first = &requests[index];
        let case_id = first["key"]["case_id"]
            .as_str()
            .ok_or_else(|| "batch request key is missing case_id".to_string())?;
        let mut end = index + 1;
        if first["parallel"].as_bool() == Some(true) {
            while end < requests.len()
                && requests[end]["key"]["dataset_id"] == first["key"]["dataset_id"]
                && requests[end]["key"]["case_id"].as_str() == Some(case_id)
                && requests[end]["parallel"].as_bool() == Some(true)
            {
                end += 1;
            }
        }
        let identity = (
            first["key"]["dataset_id"].as_str().map(str::to_owned),
            case_id.to_owned(),
        );
        let shared_state = states
            .entry(identity.clone())
            .or_insert_with(|| Arc::new(Mutex::new(json!({}))))
            .clone();
        let initialize_case = initialized.insert(identity.clone());
        #[cfg(coverage)]
        let group_results = if collect_fingerprints {
            let mut group_results = Vec::with_capacity(end - index);
            for (offset, item) in requests[index..end].iter().enumerate() {
                unsafe { coverage_snapshot::reset_counters() };
                if offset == 0 && initialize_case {
                    if let (Some(name), Some(runner)) =
                        (first["case_fixture"].as_str(), fixture_runner)
                    {
                        runner(name, &context_for(first, shared_state.clone()))?;
                    }
                }
                group_results.push(invoke_wrapper(
                    &function_wrapper,
                    transform,
                    fixture_runner,
                    item,
                    shared_state.clone(),
                ));
                let snapshot = coverage_snapshot::snapshot()?;
                snapshots.push((
                    serde_json::to_string(&item["key"]).map_err(|error| error.to_string())?,
                    snapshot,
                ));
            }
            group_results
        } else {
            if initialize_case {
                if let (Some(name), Some(runner)) = (first["case_fixture"].as_str(), fixture_runner)
                {
                    runner(name, &context_for(first, shared_state.clone()))?;
                }
            }
            if end - index > 1 {
                std::thread::scope(|scope| {
                    let handles = requests[index..end]
                        .iter()
                        .map(|item| {
                            scope.spawn(|| {
                                invoke_wrapper(
                                    &function_wrapper,
                                    transform,
                                    fixture_runner,
                                    item,
                                    shared_state.clone(),
                                )
                            })
                        })
                        .collect::<Vec<_>>();
                    handles
                        .into_iter()
                        .map(|handle| {
                            handle
                                .join()
                                .map_err(|_| "parallel validator call panicked".to_string())
                        })
                        .collect::<Result<Vec<_>, _>>()
                })?
            } else {
                vec![invoke_wrapper(
                    &function_wrapper,
                    transform,
                    fixture_runner,
                    first,
                    shared_state.clone(),
                )]
            }
        };
        #[cfg(not(coverage))]
        let group_results = {
            if initialize_case {
                if let (Some(name), Some(runner)) = (first["case_fixture"].as_str(), fixture_runner)
                {
                    runner(name, &context_for(first, shared_state.clone()))?;
                }
            }
            if end - index > 1 {
                std::thread::scope(|scope| {
                    let handles = requests[index..end]
                        .iter()
                        .map(|item| {
                            scope.spawn(|| {
                                invoke_wrapper(
                                    &function_wrapper,
                                    transform,
                                    fixture_runner,
                                    item,
                                    shared_state.clone(),
                                )
                            })
                        })
                        .collect::<Vec<_>>();
                    handles
                        .into_iter()
                        .map(|handle| {
                            handle
                                .join()
                                .map_err(|_| "parallel validator call panicked".to_string())
                        })
                        .collect::<Result<Vec<_>, _>>()
                })?
            } else {
                vec![invoke_wrapper(
                    &function_wrapper,
                    transform,
                    fixture_runner,
                    first,
                    shared_state.clone(),
                )]
            }
        };
        results.extend(group_results);
        for item in &requests[index..end] {
            let count = remaining.entry(identity.clone()).or_insert(1);
            *count = count.saturating_sub(1);
            if *count == 0 {
                if let Some(dispose) = dispose_case {
                    dispose(&context_for(item, shared_state.clone()))?;
                }
                states.remove(&identity);
                initialized.remove(&identity);
            }
        }
        index = end;
    }

    #[cfg(coverage)]
    if !collect_fingerprints {
        snapshots.push(("aggregate".to_string(), coverage_snapshot::snapshot()?));
    }
    #[cfg(coverage)]
    let coverage = llvm_coverage::report(
        &snapshots,
        &package_root,
        &coverage_sources,
        collect_fingerprints,
        coverage_html_directory.as_deref(),
    )?;
    #[cfg(not(coverage))]
    let _ = (&package_root, &coverage_sources, collect_fingerprints);
    #[cfg(not(coverage))]
    let coverage = unavailable_coverage(&coverage_sources);

    Ok(json!({
        "results": results,
        "coverage_profile": coverage.coverage_profile,
        "coverage": coverage.native_report,
        "coverage_scopes": coverage.scopes,
        "coverage_lines": coverage.lines,
        "coverage_metrics": coverage.metrics,
        "coverage_entities": coverage.entities,
        "coverage_html_seconds": coverage.coverage_html_seconds,
    }))
}

fn context_for(item: &Value, state: Arc<Mutex<Value>>) -> CallContext {
    CallContext {
        dataset_id: item["key"]["dataset_id"].as_str().map(str::to_owned),
        case_id: item["key"]["case_id"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        step_id: item["key"]["step_id"].as_str().map(str::to_owned),
        fixture: item["fixture"]
            .as_str()
            .or_else(|| item["setup"].as_str())
            .map(str::to_owned),
        case_fixture: item["case_fixture"].as_str().map(str::to_owned),
        parallel: item["parallel"].as_bool().unwrap_or(false),
        input: item["input"].clone(),
        state,
    }
}

fn invoke_wrapper(
    function_wrapper: &(impl Fn(&str, &Value, &Transform, &CallContext) -> Result<Value, String> + Sync),
    transform: &Transform,
    fixture_runner: Option<&FixtureRunner>,
    item: &Value,
    state: Arc<Mutex<Value>>,
) -> Value {
    let context = context_for(item, state);
    if let (Some(name), Some(runner)) = (context.fixture.as_deref(), fixture_runner) {
        if let Err(error) = runner(name, &context) {
            return json!({ "key": item["key"], "error": error });
        }
    }
    let interface_id = item["interface_id"].as_str().unwrap_or_default();
    match function_wrapper(interface_id, &item["input"], transform, &context) {
        Ok(output) => json!({ "key": item["key"], "output": output }),
        Err(error) => json!({ "key": item["key"], "error": error }),
    }
}

#[cfg(not(coverage))]
fn unavailable_coverage(sources: &[String]) -> CoverageReport {
    let _ = sources;
    CoverageReport {
        coverage_profile: "rust-coverage-unavailable".into(),
        native_report: json!({
            "format": "llvm-instrprof",
            "sources": [],
            "error": "Rust adapter was not compiled with -Cinstrument-coverage and --cfg coverage"
        }),
        scopes: Vec::new(),
        lines: Vec::new(),
        metrics: json!({}),
        entities: Vec::new(),
        coverage_html_seconds: None,
    }
}

struct CoverageReport {
    coverage_profile: String,
    native_report: Value,
    scopes: Vec<Value>,
    lines: Vec<Value>,
    metrics: Value,
    entities: Vec<Value>,
    coverage_html_seconds: Option<f64>,
}

#[cfg(coverage)]
mod llvm_coverage {
    use super::{CoverageReport, Path, PathBuf, Value};
    use serde_json::json;
    use std::fs;
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    fn coverage_worker_count() -> Result<usize, String> {
        if let Some(value) = std::env::var_os("OPEN_CONTRACT_COVERAGE_WORKERS") {
            let workers = value
                .to_string_lossy()
                .parse::<usize>()
                .map_err(|_| "OPEN_CONTRACT_COVERAGE_WORKERS must be a positive integer")?;
            if workers == 0 {
                return Err("OPEN_CONTRACT_COVERAGE_WORKERS must be a positive integer".into());
            }
            return Ok(workers);
        }
        Ok(std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(1)
            .min(4))
    }

    fn parallel_map_ordered<T, R>(
        items: &[T],
        workers: usize,
        operation: impl Fn(usize, &T) -> Result<R, String> + Sync,
    ) -> Result<Vec<R>, String>
    where
        T: Sync,
        R: Send,
    {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let workers = workers.max(1).min(items.len());
        let chunk_size = items.len().div_ceil(workers);
        std::thread::scope(|scope| {
            let handles = items
                .chunks(chunk_size)
                .enumerate()
                .map(|(chunk_index, chunk)| {
                    let start = chunk_index * chunk_size;
                    let operation = &operation;
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .enumerate()
                            .map(|(offset, item)| operation(start + offset, item))
                            .collect::<Result<Vec<_>, _>>()
                    })
                })
                .collect::<Vec<_>>();
            let mut results = Vec::with_capacity(items.len());
            for handle in handles {
                let mut chunk_results = handle
                    .join()
                    .map_err(|_| "parallel coverage export worker panicked".to_string())??;
                results.append(&mut chunk_results);
            }
            Ok(results)
        })
    }

    pub(super) fn report(
        snapshots: &[(String, Vec<u8>)],
        package_root: &Path,
        declared_sources: &[String],
        collect_fingerprints: bool,
        html_directory: Option<&Path>,
    ) -> Result<CoverageReport, String> {
        if snapshots.is_empty() {
            return Err("Rust adapter received an empty request batch".into());
        }
        let temp = TempDirectory::create()?;
        let binary = std::env::current_exe()
            .map_err(|error| format!("cannot resolve Rust contract executable: {error}"))?;
        let llvm_profdata = tool("LLVM_PROFDATA", "llvm-profdata", package_root);
        let llvm_cov = tool("LLVM_COV", "llvm-cov", package_root);
        let coverage_profile = format!(
            "rust-llvm-profdata-{}/llvm-cov-{}",
            tool_version(&llvm_profdata)?,
            tool_version(&llvm_cov)?
        );
        let source_paths = declared_sources
            .iter()
            .map(|source| {
                let path = package_root.join(source);
                if !path.starts_with(package_root) || !path.is_file() {
                    return Err(format!(
                        "declared Rust coverage source is unavailable: {source}"
                    ));
                }
                Ok(path)
            })
            .collect::<Result<Vec<_>, _>>()?;
        if source_paths.is_empty() {
            return Err("Rust adapter requires declared coverage sources".into());
        }

        let mut coverage_scopes = Vec::with_capacity(if collect_fingerprints {
            snapshots.len()
        } else {
            0
        });
        if collect_fingerprints {
            coverage_scopes = parallel_map_ordered(
                snapshots,
                coverage_worker_count()?,
                |index, (key, bytes)| {
                    let profile = temp.path.join(format!("case-{index}.profraw"));
                    fs::write(&profile, bytes)
                        .map_err(|error| format!("cannot write Rust case profile: {error}"))?;
                    let report = export(
                        &llvm_profdata,
                        &llvm_cov,
                        &profile,
                        &binary,
                        package_root,
                        &source_paths,
                        &temp.path,
                        index,
                        true,
                    )?;
                    let files = coverage_files(&report, package_root, declared_sources);
                    let key: Value = serde_json::from_str(key)
                        .map_err(|error| format!("cannot decode saved request key: {error}"))?;
                    Ok(json!({ "key": key, "files": files }))
                },
            )?;
        }

        let aggregate = temp.path.join("aggregate.profraw");
        let aggregate_bytes = if collect_fingerprints {
            super::coverage_snapshot::restore_aggregate(snapshots)?;
            super::coverage_snapshot::snapshot()?
        } else {
            snapshots[0].1.clone()
        };
        fs::write(&aggregate, aggregate_bytes)
            .map_err(|error| format!("cannot write aggregate Rust profile: {error}"))?;
        let mut aggregate_report = export(
            &llvm_profdata,
            &llvm_cov,
            &aggregate,
            &binary,
            package_root,
            &source_paths,
            &temp.path,
            snapshots.len(),
            false,
        )?;
        let coverage_html_seconds = if let Some(directory) = html_directory {
            let started = std::time::Instant::now();
            render_html(
                &llvm_cov,
                &temp
                    .path
                    .join(format!("profile-{}.profdata", snapshots.len())),
                &binary,
                &source_paths,
                package_root,
                directory,
            )?;
            Some(started.elapsed().as_secs_f64())
        } else {
            None
        };
        filter_export_to_declared_sources(&mut aggregate_report, package_root, declared_sources);
        let lines = coverage_line_files(&aggregate_report, package_root, declared_sources);
        let sources = lines
            .iter()
            .filter_map(|item| item.get("path").and_then(Value::as_str))
            .collect::<Vec<_>>();
        let metrics =
            normalized_coverage_metrics(&aggregate_report, package_root, declared_sources, &lines);
        let entities = coverage_entities(&aggregate_report, package_root, declared_sources, &lines);
        Ok(CoverageReport {
            coverage_profile,
            native_report: json!({ "format": "llvm-cov-export", "sources": sources, "report": aggregate_report }),
            scopes: coverage_scopes,
            lines,
            metrics,
            entities,
            coverage_html_seconds,
        })
    }

    fn tool_version(tool: &Path) -> Result<String, String> {
        let output = Command::new(tool)
            .arg("--version")
            .output()
            .map_err(|error| {
                format!(
                    "cannot identify LLVM coverage tool at {}: {error}",
                    tool.display()
                )
            })?;
        if !output.status.success() {
            return Err(format!(
                "cannot identify LLVM coverage tool at {}: --version exited with {}",
                tool.display(),
                output.status
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let version = text
            .lines()
            .map(str::trim)
            .find_map(|line| line.strip_prefix("LLVM version "))
            .or_else(|| text.lines().map(str::trim).find(|line| !line.is_empty()))
            .unwrap_or_default();
        if version.is_empty() {
            return Err(format!(
                "LLVM coverage tool at {} returned an empty version",
                tool.display()
            ));
        }
        Ok(version
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_') {
                    character
                } else {
                    '-'
                }
            })
            .collect())
    }

    fn normalized_coverage_metrics(
        report: &Value,
        package_root: &Path,
        declared: &[String],
        line_files: &[Value],
    ) -> Value {
        let categories = [
            ("function", "functions"),
            ("branch", "branches"),
            ("region", "regions"),
            ("instantiation", "instantiations"),
        ];
        let mut metrics = serde_json::Map::new();
        let line_files = line_files
            .iter()
            .filter_map(|file| {
                let path = file.get("path")?.as_str()?;
                let covered = file.get("covered_lines")?.as_array()?.len() as u64;
                let total = file.get("executable_lines")?.as_array()?.len() as u64;
                Some(json!({ "path": path, "covered": covered, "total": total }))
            })
            .collect::<Vec<_>>();
        let line_covered = line_files
            .iter()
            .map(|file| file["covered"].as_u64().unwrap_or(0))
            .sum::<u64>();
        let line_total = line_files
            .iter()
            .map(|file| file["total"].as_u64().unwrap_or(0))
            .sum::<u64>();
        if line_total > 0 {
            metrics.insert(
                "line".into(),
                json!({ "covered": line_covered, "total": line_total, "files": line_files }),
            );
        }
        for (name, category) in categories {
            let mut covered = 0_u64;
            let mut total = 0_u64;
            let mut files = Vec::new();
            for data in report
                .get("data")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                for file in data
                    .get("files")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let Some(summary) = file.get("summary").and_then(|value| value.get(category))
                    else {
                        continue;
                    };
                    let Some(count) = summary.get("count").and_then(Value::as_u64) else {
                        continue;
                    };
                    let Some(file_covered) = summary.get("covered").and_then(Value::as_u64) else {
                        continue;
                    };
                    let Some(filename) = file.get("filename").and_then(Value::as_str) else {
                        continue;
                    };
                    let Some(path) = package_relative(filename, package_root, declared) else {
                        continue;
                    };
                    total += count;
                    covered += file_covered;
                    files.push(json!({ "path": path, "covered": file_covered, "total": count }));
                }
            }
            if total > 0 {
                files.sort_by(|left, right| left["path"].as_str().cmp(&right["path"].as_str()));
                metrics.insert(
                    name.to_owned(),
                    json!({
                        "covered": covered,
                        "total": total,
                        "files": files,
                    }),
                );
            }
        }
        Value::Object(metrics)
    }

    fn coverage_entities(
        report: &Value,
        package_root: &Path,
        declared: &[String],
        line_files: &[Value],
    ) -> Vec<Value> {
        let mut entities = Vec::new();
        for file in line_files {
            let Some(path) = file.get("path").and_then(Value::as_str) else {
                continue;
            };
            let executable = file["executable_lines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .collect::<std::collections::BTreeSet<_>>();
            let covered = file["covered_lines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .collect::<std::collections::BTreeSet<_>>();
            for line in executable {
                let line_number = u32::try_from(line).ok();
                entities.push(entity(
                    path,
                    "line",
                    None,
                    line_number,
                    None,
                    line_number,
                    None,
                    "line",
                    covered.contains(&line),
                    None,
                ));
            }
        }

        let functions = report
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|data| {
                data.get("functions")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
            });
        for function in functions {
            let Some(filename) = function
                .get("filenames")
                .and_then(Value::as_array)
                .and_then(|files| files.first())
                .and_then(Value::as_str)
            else {
                continue;
            };
            let Some(path) = package_relative(filename, package_root, declared) else {
                continue;
            };
            let Some(count) = function.get("count").and_then(Value::as_u64) else {
                continue;
            };
            let name = function.get("name").and_then(Value::as_str);
            let first_region = function
                .get("regions")
                .and_then(Value::as_array)
                .and_then(|regions| regions.first())
                .and_then(Value::as_array);
            let (start_line, start_column, end_line, end_column, precision) =
                region_location(first_region);
            entities.push(entity(
                &path,
                "function",
                name,
                start_line,
                start_column,
                end_line,
                end_column,
                precision,
                count > 0,
                Some(count),
            ));
            for (index, region) in function
                .get("regions")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .enumerate()
            {
                let Some(values) = region.as_array() else {
                    continue;
                };
                if values.len() < 5 {
                    continue;
                }
                let (start_line, start_column, end_line, end_column, precision) =
                    region_location(Some(values));
                let region_count = values[4].as_u64();
                entities.push(entity(
                    &path,
                    "region",
                    Some(&format!(
                        "{} region {}",
                        name.unwrap_or("function"),
                        index + 1
                    )),
                    start_line,
                    start_column,
                    end_line,
                    end_column,
                    precision,
                    region_count.is_some_and(|count| count > 0),
                    region_count,
                ));
            }
        }
        entities.sort_by(|left, right| {
            left["path"]
                .as_str()
                .cmp(&right["path"].as_str())
                .then_with(|| left["metric"].as_str().cmp(&right["metric"].as_str()))
                .then_with(|| {
                    left["location"]["start_line"]
                        .as_u64()
                        .cmp(&right["location"]["start_line"].as_u64())
                })
                .then_with(|| left["name"].as_str().cmp(&right["name"].as_str()))
        });
        entities
    }

    fn region_location(
        values: Option<&Vec<Value>>,
    ) -> (
        Option<u32>,
        Option<u32>,
        Option<u32>,
        Option<u32>,
        &'static str,
    ) {
        let Some(values) = values.filter(|values| values.len() >= 4) else {
            return (None, None, None, None, "unavailable");
        };
        let start_line = values[0]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok());
        let start_column = values[1]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok());
        let end_line = values[2]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok());
        let end_column = values[3]
            .as_u64()
            .and_then(|value| u32::try_from(value).ok());
        if start_line.is_some()
            && start_column.is_some()
            && end_line.is_some()
            && end_column.is_some()
        {
            (start_line, start_column, end_line, end_column, "region")
        } else {
            (
                start_line,
                start_column,
                end_line,
                end_column,
                "unavailable",
            )
        }
    }

    fn entity(
        path: &str,
        metric: &str,
        name: Option<&str>,
        start_line: Option<u32>,
        start_column: Option<u32>,
        end_line: Option<u32>,
        end_column: Option<u32>,
        precision: &str,
        covered: bool,
        count: Option<u64>,
    ) -> Value {
        json!({
            "path": path,
            "metric": metric,
            "name": name,
            "location": {
                "precision": precision,
                "start_line": start_line,
                "start_column": start_column,
                "end_line": end_line,
                "end_column": end_column,
            },
            "status": if covered { "covered" } else { "uncovered" },
            "count": count,
        })
    }

    fn tool(variable: &str, fallback: &str, package_root: &Path) -> PathBuf {
        super::resolve_tool_path(
            std::env::var_os(variable).as_deref(),
            fallback,
            package_root,
            std::env::var_os("PATH").as_deref(),
        )
    }

    fn render_html(
        llvm_cov: &Path,
        profile: &Path,
        binary: &Path,
        sources: &[PathBuf],
        package_root: &Path,
        directory: &Path,
    ) -> Result<(), String> {
        if !directory.is_absolute() || !directory.is_dir() {
            return Err("coverage_html_directory must be an existing absolute directory".into());
        }
        let mut command = Command::new(llvm_cov);
        command
            .arg("show")
            .arg("--format=html")
            .arg(format!("--output-dir={}", directory.display()))
            .arg(format!("-instr-profile={}", profile.display()))
            .arg(format!("-path-equivalence=.,{}", package_root.display()));
        let output = command
            .arg(binary)
            .args(sources)
            .output()
            .map_err(|error| format!("cannot start llvm-cov HTML report: {error}"))?;
        if !output.status.success() {
            return Err(format!(
                "llvm-cov HTML report failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        if !directory.join("index.html").is_file() {
            return Err("llvm-cov HTML report did not create index.html".into());
        }
        Ok(())
    }

    fn export(
        llvm_profdata: &Path,
        llvm_cov: &Path,
        profile: &Path,
        binary: &Path,
        package_root: &Path,
        sources: &[PathBuf],
        temporary: &Path,
        index: usize,
        skip_functions_and_expansions: bool,
    ) -> Result<Value, String> {
        let indexed = temporary.join(format!("profile-{index}.profdata"));
        let merge = Command::new(llvm_profdata)
            .args(["merge", "-sparse"])
            .arg(profile)
            .arg("-o")
            .arg(&indexed)
            .output()
            .map_err(|error| {
                format!(
                    "cannot run llvm-profdata at {} (set LLVM_PROFDATA): {error}",
                    llvm_profdata.display()
                )
            })?;
        if !merge.status.success() {
            return Err(format!(
                "llvm-profdata failed: {}",
                String::from_utf8_lossy(&merge.stderr).trim()
            ));
        }
        let mut command = Command::new(llvm_cov);
        command
            .arg("export")
            .arg(format!("-instr-profile={}", indexed.display()))
            .arg(format!("-path-equivalence=.,{}", package_root.display()));
        if skip_functions_and_expansions {
            command.args(["--skip-functions", "--skip-expansions"]);
        }
        command.arg(binary);
        command.args(sources);
        let output = command.output().map_err(|error| {
            format!(
                "cannot run llvm-cov at {} (set LLVM_COV): {error}",
                llvm_cov.display()
            )
        })?;
        if !output.status.success() {
            return Err(format!(
                "llvm-cov export failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        serde_json::from_slice(&output.stdout)
            .map_err(|error| format!("llvm-cov returned invalid JSON: {error}"))
    }

    fn files(report: &Value) -> impl Iterator<Item = &Value> {
        report
            .get("data")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .flat_map(|data| {
                data.get("files")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
            })
    }

    fn filter_export_to_declared_sources(
        report: &mut Value,
        package_root: &Path,
        declared: &[String],
    ) {
        let Some(data) = report.get_mut("data").and_then(Value::as_array_mut) else {
            return;
        };
        for item in data {
            let (public_filenames, filtered_totals) = {
                let Some(files) = item.get_mut("files").and_then(Value::as_array_mut) else {
                    continue;
                };
                files.retain(|file| {
                    file.get("filename")
                        .and_then(Value::as_str)
                        .and_then(|filename| package_relative(filename, package_root, declared))
                        .is_some_and(|path| declared.iter().any(|source| source == &path))
                });
                let filenames = files
                    .iter()
                    .filter_map(|file| file.get("filename").and_then(Value::as_str))
                    .map(str::to_owned)
                    .collect::<std::collections::HashSet<_>>();
                (filenames, summarize_files(files))
            };
            if let Some(functions) = item.get_mut("functions").and_then(Value::as_array_mut) {
                functions.retain(|function| {
                    function
                        .get("filenames")
                        .and_then(Value::as_array)
                        .is_some_and(|filenames| {
                            !filenames.is_empty()
                                && filenames.iter().all(|filename| {
                                    filename
                                        .as_str()
                                        .is_some_and(|filename| public_filenames.contains(filename))
                                })
                        })
                });
            }
            if let Some(totals) = item.get_mut("totals") {
                *totals = filtered_totals;
            }
        }
    }

    fn summarize_files(files: &[Value]) -> Value {
        let mut totals = serde_json::Map::new();
        let categories = files
            .iter()
            .filter_map(|file| file.get("summary").and_then(Value::as_object))
            .flat_map(|summary| summary.keys().cloned())
            .collect::<std::collections::BTreeSet<_>>();
        for category in categories {
            let mut count = 0_u64;
            let mut covered = 0_u64;
            for summary in files
                .iter()
                .filter_map(|file| file.get("summary").and_then(|s| s.get(&category)))
            {
                count += summary.get("count").and_then(Value::as_u64).unwrap_or(0);
                covered += summary.get("covered").and_then(Value::as_u64).unwrap_or(0);
            }
            let percent = if count == 0 {
                100.0
            } else {
                covered as f64 * 100.0 / count as f64
            };
            totals.insert(
                category,
                json!({ "count": count, "covered": covered, "percent": percent }),
            );
        }
        Value::Object(totals)
    }

    fn package_relative(
        filename: &str,
        package_root: &Path,
        declared: &[String],
    ) -> Option<String> {
        let candidate = Path::new(filename);
        if let Ok(relative) = candidate.strip_prefix(package_root) {
            return Some(relative.to_string_lossy().replace('\\', "/"));
        }
        declared
            .iter()
            .find(|source| {
                candidate.canonicalize().ok().as_ref()
                    == package_root.join(source).canonicalize().ok().as_ref()
            })
            .cloned()
    }

    fn covered_lines(file: &Value) -> Vec<u32> {
        let mut lines = std::collections::BTreeSet::new();
        for segment in file
            .get("segments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(values) = segment.as_array() else {
                continue;
            };
            if values.len() < 4 {
                continue;
            }
            let Some(line) = values[0].as_u64().and_then(|n| u32::try_from(n).ok()) else {
                continue;
            };
            let count = values[2].as_u64().unwrap_or(0);
            let has_count = values[3].as_bool().unwrap_or(false);
            if count > 0 && has_count {
                lines.insert(line);
            }
        }
        lines.into_iter().collect()
    }

    fn coverage_files(report: &Value, root: &Path, declared: &[String]) -> Vec<Value> {
        let mut result = files(report)
            .filter_map(|file| {
                let filename = file.get("filename")?.as_str()?;
                let path = package_relative(filename, root, declared)?;
                if !declared.iter().any(|source| {
                    path == *source
                        || path.starts_with(&format!("{}/", source.trim_end_matches('/')))
                }) {
                    return None;
                }
                let lines = covered_lines(file);
                (!lines.is_empty()).then(|| json!({ "path": path, "lines": lines }))
            })
            .collect::<Vec<_>>();
        result.sort_by(|left, right| left["path"].as_str().cmp(&right["path"].as_str()));
        result
    }

    fn coverage_line_files(report: &Value, root: &Path, declared: &[String]) -> Vec<Value> {
        let mut result = files(report)
            .filter_map(|file| {
                let filename = file.get("filename")?.as_str()?;
                let path = package_relative(filename, root, declared)?;
                if !declared.iter().any(|source| {
                    path == *source
                        || path.starts_with(&format!("{}/", source.trim_end_matches('/')))
                }) {
                    return None;
                }
                let mut line_counts = std::collections::BTreeMap::<u32, Vec<u64>>::new();
                for segment in file
                    .get("segments")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    let Some(values) = segment.as_array() else {
                        continue;
                    };
                    if values.len() < 4 {
                        continue;
                    }
                    let Some(line) = values[0].as_u64().and_then(|n| u32::try_from(n).ok()) else {
                        continue;
                    };
                    if values[3].as_bool().unwrap_or(false) {
                        line_counts
                            .entry(line)
                            .or_default()
                            .push(values[2].as_u64().unwrap_or(0));
                    }
                }
                let executable = line_counts.keys().copied().collect::<Vec<_>>();
                // LLVM emits multiple executable segments for a line when it has
                // multiple regions. Count that source line as covered only when
                // all executable regions on it ran; otherwise line coverage is
                // overstated compared with llvm-cov's own summary.
                let covered = line_counts
                    .iter()
                    .filter_map(|(line, counts)| {
                        counts.iter().all(|count| *count > 0).then_some(*line)
                    })
                    .collect::<Vec<_>>();
                Some(json!({
                    "path": path,
                    "executable_lines": executable,
                    "covered_lines": covered
                }))
            })
            .collect::<Vec<_>>();
        result.sort_by(|left, right| left["path"].as_str().cmp(&right["path"].as_str()));
        result
    }

    struct TempDirectory {
        path: PathBuf,
    }
    impl TempDirectory {
        fn create() -> Result<Self, String> {
            let base = std::env::temp_dir();
            let id = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!(
                "open-contract-rust-coverage-{}-{id}",
                std::process::id()
            ));
            fs::create_dir(&path).map_err(|error| {
                format!(
                    "cannot create Rust coverage scratch directory {}: {error}",
                    path.display()
                )
            })?;
            Ok(Self { path })
        }
    }
    impl Drop for TempDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{
            filter_export_to_declared_sources, normalized_coverage_metrics, parallel_map_ordered,
        };
        use serde_json::json;
        use std::fs;

        #[test]
        fn llvm_native_report_contains_only_declared_sources_and_totals() {
            let root = std::env::temp_dir().join(format!(
                "open-contract-coverage-filter-test-{}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(root.join("src/public.rs"), "pub fn api() {}\n").unwrap();
            fs::write(root.join("src/helper.rs"), "fn helper() {}\n").unwrap();
            let public = root.join("src/public.rs").to_string_lossy().into_owned();
            let private = root.join("src/helper.rs").to_string_lossy().into_owned();
            let mut report = json!({"data": [{
                "files": [
                    {"filename": public, "summary": {"lines": {"count": 2, "covered": 1, "percent": 50.0}}},
                    {"filename": private, "summary": {"lines": {"count": 20, "covered": 0, "percent": 0.0}}}
                ],
                "functions": [
                    {"name": "api", "filenames": [root.join("src/public.rs").to_string_lossy()]},
                    {"name": "helper", "filenames": [root.join("src/helper.rs").to_string_lossy()]}
                ],
                "totals": {"lines": {"count": 22, "covered": 1, "percent": 4.5}}
            }]});

            filter_export_to_declared_sources(&mut report, &root, &["src/public.rs".into()]);

            let data = &report["data"][0];
            assert_eq!(data["files"].as_array().unwrap().len(), 1);
            assert_eq!(
                data["files"][0]["filename"],
                root.join("src/public.rs").to_string_lossy().as_ref()
            );
            assert_eq!(data["functions"].as_array().unwrap().len(), 1);
            assert_eq!(data["totals"]["lines"]["count"], 2);
            assert_eq!(data["totals"]["lines"]["covered"], 1);

            fs::remove_dir_all(root).unwrap();
        }

        #[test]
        fn llvm_metrics_preserve_every_native_total_and_file_count() {
            let root = std::env::temp_dir().join(format!(
                "open-contract-coverage-metrics-test-{}",
                std::process::id()
            ));
            let public = root.join("src/public.rs").to_string_lossy().into_owned();
            let report = json!({"data": [{"files": [{
                "filename": public,
                "summary": {
                    "lines": {"count": 8, "covered": 7, "percent": 87.5},
                    "functions": {"count": 3, "covered": 2, "percent": 66.7},
                    "branches": {"count": 4, "covered": 3, "percent": 75.0},
                    "regions": {"count": 10, "covered": 9, "percent": 90.0},
                    "instantiations": {"count": 5, "covered": 4, "percent": 80.0}
                }
            }]}]});

            let line_files = vec![json!({
                "path": "src/public.rs",
                "executable_lines": [1, 2],
                "covered_lines": [1],
            })];
            let metrics =
                normalized_coverage_metrics(&report, &root, &["src/public.rs".into()], &line_files);
            for (name, covered, total) in [
                ("line", 1, 2),
                ("function", 2, 3),
                ("branch", 3, 4),
                ("region", 9, 10),
                ("instantiation", 4, 5),
            ] {
                assert_eq!(metrics[name]["covered"], covered);
                assert_eq!(metrics[name]["total"], total);
                assert_eq!(metrics[name]["files"][0]["path"], "src/public.rs");
            }
            fs::remove_dir_all(root).ok();
        }

        #[test]
        fn parallel_case_results_keep_snapshot_order() {
            let barrier = std::sync::Barrier::new(2);
            let snapshots = ["first", "second", "third", "fourth"];
            let results = parallel_map_ordered(&snapshots, 2, |index, snapshot| {
                barrier.wait();
                Ok(format!("{index}:{snapshot}"))
            })
            .expect("parallel coverage results should be collected");

            assert_eq!(results, ["0:first", "1:second", "2:third", "3:fourth"]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        resolve_tool_path, run_dataset, run_dataset_with_fixtures, CallContext, FixtureRunner,
        Transform,
    };
    use serde_json::{json, Value};

    #[test]
    fn coverage_tools_resolve_from_path_without_adapter_dependency_paths() {
        let root = std::env::temp_dir().join(format!(
            "open-contract-tool-path-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let profdata = root.join("llvm-profdata");
        let configured_cov = root.join("custom-llvm-cov");
        std::fs::write(&profdata, "tool").unwrap();
        std::fs::write(&configured_cov, "tool").unwrap();
        let search_path = root.to_string_lossy().into_owned();

        assert_eq!(
            resolve_tool_path(
                None,
                "llvm-profdata",
                &root.join("contract"),
                Some(std::ffi::OsStr::new(&search_path)),
            ),
            profdata
        );
        assert_eq!(
            resolve_tool_path(
                Some(configured_cov.as_os_str()),
                "llvm-cov",
                &root.join("contract"),
                Some(std::ffi::OsStr::new(&search_path)),
            ),
            configured_cov
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn returns_normalized_coverage_line_records() {
        let request = json!({
            "coverage_sources": ["src/lib.rs"],
            "requests": [{"key":{"case_id":"one","step_id":null},"input":{"value":1}}]
        });
        let report = run_dataset(&request, |input, _| Ok(input.clone())).unwrap();
        assert!(report["coverage_profile"].as_str().is_some_and(|profile| {
            #[cfg(coverage)]
            {
                profile.starts_with("rust-llvm-profdata-") && profile.contains("/llvm-cov-")
            }
            #[cfg(not(coverage))]
            {
                profile == "rust-coverage-unavailable"
            }
        }));
        let lines = report["coverage_lines"]
            .as_array()
            .expect("coverage_lines is an array");
        #[cfg(coverage)]
        assert!(
            !lines.is_empty(),
            "instrumented Rust coverage must include the declared source"
        );
        #[cfg(not(coverage))]
        assert_eq!(lines, &Vec::<Value>::new());
        let entities = report["coverage_entities"]
            .as_array()
            .expect("coverage_entities is an array");
        #[cfg(coverage)]
        assert!(
            entities.iter().any(|entity| {
                entity["metric"] == "function"
                    && entity["path"] == "src/lib.rs"
                    && entity["location"]["start_line"].is_number()
            }),
            "LLVM function locations should reach the adapter entity payload"
        );
        #[cfg(not(coverage))]
        assert!(entities.is_empty());
        for file in lines {
            assert!(file["path"].as_str().is_some_and(|path| !path.is_empty()));
            #[cfg(coverage)]
            assert_eq!(file["path"], "src/lib.rs");
            let executable = file["executable_lines"]
                .as_array()
                .expect("executable_lines is an array");
            let covered = file["covered_lines"]
                .as_array()
                .expect("covered_lines is an array");
            assert!(executable
                .windows(2)
                .all(|pair| pair[0].as_u64() < pair[1].as_u64()));
            assert!(covered
                .windows(2)
                .all(|pair| pair[0].as_u64() < pair[1].as_u64()));
            assert!(covered.iter().all(|line| executable.contains(line)));
        }
        #[cfg(not(coverage))]
        assert!(report["coverage"]["error"]
            .as_str()
            .is_some_and(|message| message.contains("not compiled with")));
    }

    #[test]
    fn invokes_sequential_requests_with_public_input_and_setup_context() {
        let request = json!({
            "coverage_sources": ["src/lib.rs"],
            "requests": [
                {"key":{"case_id":"one","step_id":null},"input":{"value":1},"setup":"fixture-one","parallel":false},
                {"key":{"case_id":"two","step_id":"check"},"input":{"value":2},"setup":null,"parallel":false}
            ]
        });
        let visited = std::sync::Mutex::new(Vec::new());
        let report = run_dataset(&request, |input, context| {
            visited
                .lock()
                .unwrap()
                .push(context["case_id"].as_str().unwrap().to_owned());
            if context["case_id"] == "one" {
                assert_eq!(context["setup"], "fixture-one");
                assert_eq!(input, &json!({"value":1}));
            }
            Ok(input.clone())
        })
        .unwrap();

        assert_eq!(*visited.lock().unwrap(), ["one", "two"]);
        assert_eq!(report["results"][0]["key"]["case_id"], "one");
        assert_eq!(report["results"][0]["output"], json!({"value":1}));
        assert_eq!(report["results"][1]["key"]["step_id"], "check");
        assert_eq!(report["results"][1]["output"], json!({"value":2}));
    }

    #[test]
    fn invokes_marked_steps_concurrently_and_keeps_result_keys() {
        let request = json!({"requests":[
            {"key":{"case_id":"flow","step_id":"left"},"input":{"value":1},"parallel":true},
            {"key":{"case_id":"flow","step_id":"right"},"input":{"value":2},"parallel":true}
        ], "coverage_sources":["src/lib.rs"]});
        #[cfg(not(coverage))]
        let barrier = std::sync::Barrier::new(2);
        #[cfg(coverage)]
        let active = std::sync::atomic::AtomicUsize::new(0);
        #[cfg(coverage)]
        let max_active = std::sync::atomic::AtomicUsize::new(0);
        let report = run_dataset(&request, |input, context| {
            assert_eq!(context["parallel"], true);
            #[cfg(not(coverage))]
            barrier.wait();
            #[cfg(coverage)]
            {
                use std::sync::atomic::Ordering;
                let now_active = active.fetch_add(1, Ordering::SeqCst) + 1;
                max_active.fetch_max(now_active, Ordering::SeqCst);
                if input["value"] == 1 {
                    left_coverage_marker();
                } else {
                    right_coverage_marker();
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
                active.fetch_sub(1, Ordering::SeqCst);
            }
            Ok(input.clone())
        })
        .unwrap();

        assert_eq!(report["results"].as_array().unwrap().len(), 2);
        assert_eq!(report["results"][0]["key"]["step_id"], "left");
        assert_eq!(report["results"][1]["key"]["step_id"], "right");
        #[cfg(coverage)]
        {
            let scopes = report["coverage_scopes"].as_array().unwrap();
            assert_eq!(scopes.len(), 2, "fingerprints are collected for every call");
            assert_eq!(scopes[0]["key"]["step_id"], "left");
            assert_eq!(scopes[1]["key"]["step_id"], "right");
            assert_eq!(
                max_active.load(std::sync::atomic::Ordering::SeqCst),
                1,
                "fingerprint-enabled groups run sequentially so each call gets its own counters"
            );
            assert_ne!(
                scopes[0]["files"], scopes[1]["files"],
                "different call paths should produce distinct per-call coverage scopes"
            );
        }
    }

    #[cfg(coverage)]
    #[inline(never)]
    fn left_coverage_marker() {
        std::hint::black_box(11);
    }

    #[cfg(coverage)]
    #[inline(never)]
    fn right_coverage_marker() {
        std::hint::black_box(22);
    }

    #[cfg(coverage)]
    #[test]
    fn fingerprint_disabled_parallel_steps_remain_concurrent() {
        let request = json!({
            "coverage_sources": ["src/lib.rs"],
            "coverage_fingerprints": false,
            "requests": [
                {"key":{"case_id":"flow","step_id":"left"},"input":{"value":1},"parallel":true},
                {"key":{"case_id":"flow","step_id":"right"},"input":{"value":2},"parallel":true}
            ]
        });
        let barrier = std::sync::Barrier::new(2);
        let report = run_dataset(&request, |input, context| {
            assert_eq!(context["parallel"], true);
            barrier.wait();
            Ok(input.clone())
        })
        .unwrap();

        assert_eq!(report["results"].as_array().unwrap().len(), 2);
        assert!(report["coverage_scopes"].as_array().unwrap().is_empty());
    }

    #[test]
    fn interface_wrapper_shares_case_state_and_applies_fixtures_and_transform() {
        let request = json!({"coverage_sources":["src/lib.rs"],"requests":[
            {"key":{"dataset_id":"0","case_id":"calculator","step_id":"construct"},"interface_id":"Calculator.constructor","input":{"initialValue":2},"case_fixture":"seed","parallel":false},
            {"key":{"dataset_id":"0","case_id":"calculator","step_id":"add"},"interface_id":"Calculator.add","input":{"amount":3},"fixture":"increment","parallel":false}
        ]});
        let fixture_calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let fixture_calls_for_hook = fixture_calls.clone();
        let disposed = std::sync::Arc::new(std::sync::Mutex::new(false));
        let disposed_for_hook = disposed.clone();
        let fixture_hook = move |name: &str, context: &CallContext| {
            fixture_calls_for_hook.lock().unwrap().push(name.to_owned());
            let mut state = context.state.lock().map_err(|error| error.to_string())?;
            let delta = if name == "seed" {
                context.input["initialValue"].as_i64().unwrap_or(0)
            } else {
                1
            };
            state["value"] = json!(state["value"].as_i64().unwrap_or(0) + delta);
            Ok(())
        };
        let fixture: &FixtureRunner = &fixture_hook;
        let transform: &Transform = &|value| Ok(json!({"transformed": value}));
        let dispose = move |context: &CallContext| {
            context
                .state
                .lock()
                .map_err(|error| error.to_string())?
                .as_object_mut()
                .map(|state| state.clear());
            *disposed_for_hook
                .lock()
                .map_err(|error| error.to_string())? = true;
            Ok(())
        };
        let report = run_dataset_with_fixtures(
            &request,
            |interface_id, input, transform, context| {
                assert_eq!(context.dataset_id.as_deref(), Some("0"));
                let state = context.state.lock().map_err(|error| error.to_string())?;
                if interface_id == "Calculator.constructor" {
                    assert_eq!(input, &json!({"initialValue":2}));
                } else {
                    assert_eq!(interface_id, "Calculator.add");
                    assert_eq!(state["value"], 3);
                }
                transform(json!(
                    state["value"].as_i64().unwrap_or(0)
                        + input.get("amount").and_then(Value::as_i64).unwrap_or(0)
                ))
            },
            Some(fixture),
            transform,
            Some(&dispose),
        )
        .unwrap();
        assert_eq!(*fixture_calls.lock().unwrap(), ["seed", "increment"]);
        assert_eq!(report["results"][0]["output"], json!({"transformed": 2}));
        assert_eq!(report["results"][1]["output"], json!({"transformed": 6}));
        assert!(*disposed.lock().unwrap());
    }

    #[test]
    fn returns_validator_errors_as_keyed_results_and_continues() {
        let request = json!({"coverage_sources":["src/lib.rs"],"requests":[
            {"key":{"case_id":"bad","step_id":null},"input":{},"parallel":false},
            {"key":{"case_id":"good","step_id":null},"input":{},"parallel":false}
        ]});
        let report = run_dataset(&request, |_, context| {
            if context["case_id"] == "bad" {
                Err("invalid input".into())
            } else {
                Ok(Value::Null)
            }
        })
        .unwrap();

        assert_eq!(report["results"][0]["error"], "invalid input");
        assert_eq!(report["results"][1]["output"], Value::Null);
    }

    #[cfg(coverage)]
    #[test]
    fn adapter_generates_llvm_html_for_the_collected_profile() {
        let report_directory = std::env::temp_dir().join(format!(
            "open-contract-rust-html-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&report_directory);
        std::fs::create_dir_all(&report_directory).unwrap();
        let request = json!({
            "package": ".",
            "coverage_sources": ["src/lib.rs"],
            "coverage_html_directory": report_directory,
            "requests": [{"key": {"case_id": "one", "step_id": null}, "input": {}}]
        });
        let result = run_dataset(&request, |_, _| Ok(json!({"ok": true})))
            .expect("instrumented Rust adapter should generate native HTML");
        assert_eq!(result["results"][0]["output"]["ok"], true);
        assert!(result["coverage_html_seconds"]
            .as_f64()
            .is_some_and(|value| value >= 0.0));
        let index =
            std::fs::read_to_string(report_directory.join("index.html")).expect("llvm-cov index");
        assert!(index.contains("lib.rs"));
        assert!(index.contains("coverage/src/lib.rs.html"));
        let source_link = index
            .split("href='")
            .filter_map(|item| item.split_once('\'').map(|(link, _)| link))
            .find(|link| link.starts_with("coverage/") && link.ends_with(".html"))
            .expect("llvm-cov source-page link");
        let source = std::fs::read_to_string(report_directory.join(source_link)).unwrap();
        assert!(source.contains("run_dataset"));
        std::fs::remove_dir_all(report_directory).unwrap();
    }
}
