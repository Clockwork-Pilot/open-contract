use super::ContractError;
use runner_batch::{BatchReport, CoverageLineFile, CoverageRecord};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const METRICS: [&str; 6] = [
    "line",
    "statement",
    "function",
    "branch",
    "region",
    "instantiation",
];

pub(super) fn write_report(
    output: &Path,
    source_root: &Path,
    report: &BatchReport,
) -> Result<(), ContractError> {
    fs::create_dir_all(output).map_err(|error| {
        ContractError::from((
            2,
            format!(
                "cannot create HTML coverage directory {}: {error}",
                output.display()
            ),
        ))
    })?;
    for (index, contract) in report.coverage.iter().enumerate() {
        let filename = contract_filename(index);
        let html = contract_page(contract, index);
        fs::write(output.join(filename), html).map_err(|error| {
            ContractError::from((
                2,
                format!(
                    "cannot write HTML coverage report for {}: {error}",
                    contract.contract
                ),
            ))
        })?;
        for (file_index, path) in source_paths(contract).into_iter().enumerate() {
            let filename = source_filename(index, file_index);
            let html = source_page(contract, index, file_index, &path, source_root);
            fs::write(output.join(filename), html).map_err(|error| {
                ContractError::from((
                    2,
                    format!("cannot write HTML coverage source page for {path}: {error}"),
                ))
            })?;
        }
    }
    fs::write(output.join("index.html"), index_page(&report.coverage)).map_err(|error| {
        ContractError::from((
            2,
            format!(
                "cannot write HTML coverage index {}: {error}",
                output.display()
            ),
        ))
    })
}

fn index_page(contracts: &[CoverageRecord]) -> String {
    let mut body = String::from("<h1>Open Contract coverage</h1><p>Coverage is reported from language adapter data. File rows link to annotated source pages; dataset coverage is shown as each contract's adapter-reported union.</p>");
    for (index, contract) in contracts.iter().enumerate() {
        let line = contract.aggregate_metrics.get("line");
        let line_summary = metric_summary(
            line.map(|metric| metric.status.as_str()),
            line.and_then(|metric| metric.covered),
            line.and_then(|metric| metric.total),
            line.and_then(|metric| metric.percent),
        );
        let metrics = METRICS;
        body.push_str(&format!(
            "<section class=\"contract\"><h2><a href=\"{}\">{}</a></h2><p class=\"muted\">Line coverage: {} · contract coverage union</p><table><thead><tr><th>Source file</th>",
            contract_filename(index), escape(&contract.contract), line_summary
        ));
        for metric in &metrics {
            body.push_str(&format!("<th>{}</th>", escape(metric)));
        }
        body.push_str("</tr></thead><tbody class=\"source-files\">");
        let paths = source_paths(contract);
        for (file_index, path) in paths.into_iter().enumerate() {
            body.push_str(&format!(
                "<tr><td><a href=\"{}\">{}</a>",
                source_filename(index, file_index),
                escape(&path)
            ));
            for metric in &metrics {
                body.push_str(&format!(
                    "<td>{}</td>",
                    file_metric_summary(contract, metric, &path)
                ));
            }
            body.push_str("</tr>");
        }
        body.push_str("</tbody></table><p class=\"muted\">Declared datasets: ");
        body.push_str(&escape(&contract.datasets.join(", ")));
        body.push_str(" · entity detail is the contract coverage union</p></section>");
    }
    document("Open Contract coverage", body)
}

fn contract_page(contract: &CoverageRecord, index: usize) -> String {
    let mut body = format!(
        "<nav><a href=\"index.html\">Coverage index</a></nav><h1>{}</h1><p class=\"note\">Entity data below is the coverage union for this contract across its declared datasets.</p><h2 id=\"summary\">Metric summary</h2><div class=\"cards\">",
        escape(&contract.contract)
    );
    for metric in METRICS {
        let outcome = contract.aggregate_metrics.get(metric);
        let status = outcome.map(|value| value.status.as_str());
        let summary = metric_summary(
            status,
            outcome.and_then(|value| value.covered),
            outcome.and_then(|value| value.total),
            outcome.and_then(|value| value.percent),
        );
        let entity_count = contract
            .coverage_entities
            .iter()
            .filter(|entity| entity.get("metric").and_then(Value::as_str) == Some(metric))
            .count();
        let location_note = if status == Some("available") && entity_count == 0 {
            "<small>Totals available; individual locations unavailable from adapter data.</small>"
        } else {
            ""
        };
        body.push_str(&format!(
            "<section class=\"card\"><h3>{}</h3><p>{}</p>{}</section>",
            escape(metric),
            summary,
            location_note,
        ));
    }
    body.push_str("</div><h2>Declared datasets</h2><ul>");
    for (dataset_index, dataset) in contract.datasets.iter().enumerate() {
        body.push_str(&format!(
            "<li id=\"dataset-{dataset_index}\">{} <span class=\"muted\">contract coverage union</span></li>",
            escape(dataset)
        ));
    }
    body.push_str("</ul><h2 id=\"files\">Source files</h2><ul class=\"source-files\">");
    let paths = source_paths(contract);
    for (file_index, path) in paths.into_iter().enumerate() {
        body.push_str(&format!(
            "<li><a href=\"{}\">{}</a> <span class=\"muted\">lines {}</span></li>",
            source_filename(index, file_index),
            escape(&path),
            file_metric_summary(contract, "line", &path),
        ));
    }
    body.push_str(&format!("<footer>Contract report {}</footer>", index + 1));
    document(&format!("{} coverage", contract.contract), body)
}

fn source_page(
    contract: &CoverageRecord,
    contract_index: usize,
    file_index: usize,
    path: &str,
    source_root: &Path,
) -> String {
    let mut body = format!(
        "<nav><a href=\"index.html\">All source files</a> · <a href=\"{}\">{}</a></nav><h1>{}</h1><p class=\"note\">Coverage is the adapter-reported union for contract {} across its declared datasets.</p><p>Coverage adapter: {}</p><h2>File summary</h2><div class=\"cards\">",
        contract_filename(contract_index), escape(&contract.contract), escape(path),
        escape(&contract.contract), escape(native_format(&contract.native_report)),
    );
    for metric in METRICS {
        body.push_str(&format!(
            "<section class=\"card\"><h3>{}</h3><p>{}</p></section>",
            escape(metric),
            file_metric_summary(contract, metric, path),
        ));
    }
    body.push_str("</div>");
    let line_files = merge_lines(&contract.line_coverage, &contract.additional_line_coverage);
    body.push_str(&render_source_file(
        path,
        &line_files,
        &contract.coverage_entities,
        source_root,
    ));
    body.push_str(&render_native_details(&contract.native_report, path));
    body.push_str(&format!(
        "<footer>Source page {}.{}</footer>",
        contract_index + 1,
        file_index + 1
    ));
    document(&format!("{} · {} coverage", contract.contract, path), body)
}

fn render_source_file(
    path: &str,
    line_files: &BTreeMap<String, (BTreeSet<u32>, BTreeSet<u32>)>,
    entities: &[Value],
    source_root: &Path,
) -> String {
    let file_entities = entities
        .iter()
        .filter(|entity| entity.get("path").and_then(Value::as_str) == Some(path))
        .collect::<Vec<_>>();
    let mut html = format!("<section class=\"file\"><h2>{}</h2>", escape(path));
    let source = source_contents(source_root, path);
    let source_lines = source.unwrap_or_default();
    let line_file = line_files.get(path);
    let executable = line_file.map(|(executable, _)| executable);
    let covered = line_file.map(|(_, covered)| covered);
    html.push_str("<h3>Annotated source</h3>");
    if source_lines.is_empty() {
        html.push_str("<p class=\"unavailable\">Source text unavailable.</p>");
    } else {
        html.push_str("<table class=\"source\"><thead><tr><th>Line</th><th>Coverage</th><th>Count</th><th>Source</th></tr></thead><tbody>");
        for (index, content) in source_lines.iter().enumerate() {
            let line = index as u32 + 1;
            let executable_line = executable.is_some_and(|lines| lines.contains(&line));
            let status = if line_file.is_none() {
                "unavailable"
            } else if !executable_line {
                "not-executable"
            } else if covered.is_some_and(|lines| lines.contains(&line)) {
                "covered"
            } else {
                "uncovered"
            };
            let count = entities.iter().find_map(|entity| {
                (entity.get("path").and_then(Value::as_str) == Some(path)
                    && entity.get("metric").and_then(Value::as_str) == Some("line")
                    && entity
                        .get("location")
                        .and_then(|location| location.get("start_line"))
                        .and_then(Value::as_u64)
                        == Some(line as u64))
                .then(|| entity.get("count").and_then(Value::as_u64))
                .flatten()
            });
            let count_text = count.map(|count| count.to_string()).unwrap_or_else(|| {
                if executable_line {
                    "Not reported"
                } else {
                    "—"
                }
                .into()
            });
            html.push_str(&format!(
                "<tr id=\"L{line}\" class=\"{status}\"><td><a href=\"#L{line}\">{line}</a></td><td>{}</td><td>{}</td><td><code>{}</code></td></tr>",
                escape(status_label(status)), escape(&count_text), escape(content),
            ));
        }
        html.push_str("</tbody></table>");
    }
    html.push_str("<h4>Adapter entities</h4>");
    if file_entities.is_empty() {
        html.push_str("<p class=\"muted\">No per-entity locations were supplied for this source. Metric totals remain available above where supported.</p>");
    } else {
        html.push_str("<table><thead><tr><th>Metric</th><th>Entity</th><th>Location</th><th>Status</th><th>Count</th></tr></thead><tbody>");
        for entity in file_entities {
            let metric = entity
                .get("metric")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let name = entity
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("(unnamed)");
            let status = entity
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("unavailable");
            let location_value = entity.get("location").unwrap_or(&Value::Null);
            let location = location_text(location_value);
            let location_link = location_value
                .get("start_line")
                .and_then(Value::as_u64)
                .map(|line| format!("<a href=\"#L{line}\">{}</a>", escape(&location)))
                .unwrap_or_else(|| escape(&location));
            let count = entity
                .get("count")
                .and_then(Value::as_u64)
                .map(|value| value.to_string())
                .unwrap_or_else(|| "Not reported".into());
            html.push_str(&format!(
                "<tr class=\"{}\"><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                escape(status),
                escape(metric),
                escape(name),
                location_link,
                escape(status),
                escape(&count)
            ));
        }
        html.push_str("</tbody></table>");
    }
    html.push_str("</section>");
    html
}

fn source_paths(contract: &CoverageRecord) -> BTreeSet<String> {
    let mut paths = contract
        .declared_sources
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>();
    paths.extend(contract.line_coverage.iter().map(|file| file.path.clone()));
    paths.extend(
        contract
            .additional_line_coverage
            .iter()
            .map(|file| file.path.clone()),
    );
    paths.extend(contract.coverage_entities.iter().filter_map(|entity| {
        entity
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_owned)
    }));
    for metric in contract.aggregate_metrics.values() {
        paths.extend(metric.files.iter().map(|file| file.path.clone()));
    }
    paths
}

fn native_format(report: &Value) -> &str {
    report
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or("adapter coverage")
}

fn render_native_details(report: &Value, path: &str) -> String {
    let format = native_format(report);
    let file_filtered = matches!(format, "v8-inspector" | "coverage.py" | "llvm-cov-export");
    let selected = match format {
        "v8-inspector" => report
            .get("result")
            .and_then(Value::as_array)
            .map(|entries| {
                Value::Array(
                    entries
                        .iter()
                        .filter(|entry| entry.get("url").and_then(Value::as_str) == Some(path))
                        .cloned()
                        .collect(),
                )
            }),
        "coverage.py" => report
            .get("files")
            .and_then(|files| files.get(path))
            .cloned(),
        "llvm-cov-export" => report.get("report").and_then(|native| {
            let mut filtered = native.clone();
            if let Some(data) = filtered.get_mut("data").and_then(Value::as_array_mut) {
                for item in data {
                    if let Some(files) = item.get_mut("files").and_then(Value::as_array_mut) {
                        files.retain(|file| {
                            file.get("filename")
                                .and_then(Value::as_str)
                                .is_some_and(|filename| {
                                    filename == path || filename.ends_with(&format!("/{path}"))
                                })
                        });
                    }
                }
            }
            Some(filtered)
        }),
        _ => Some(report.clone()),
    };
    let Some(selected) = selected else {
        return String::new();
    };
    let pretty = serde_json::to_string_pretty(&selected)
        .expect("serde_json::Value serialization cannot fail");
    let summary = if file_filtered {
        format!("Native {format} data for this file")
    } else {
        "Native adapter payload (unfiltered; no file selector for this format)".into()
    };
    format!(
        "<details class=\"native-data\"><summary>{}</summary><pre><code>{}</code></pre></details>",
        escape(&summary),
        escape(&pretty)
    )
}

fn file_metric_summary(contract: &CoverageRecord, metric: &str, path: &str) -> String {
    // The batch runner always supplies every standard metric used by this renderer.
    let outcome = &contract.aggregate_metrics[metric];
    if outcome.status != "available" {
        return "Unavailable".into();
    }
    let Some(file) = outcome.files.iter().find(|file| file.path == path) else {
        return "No file-level data".into();
    };
    let percent = if file.total == 0 {
        100.0
    } else {
        file.covered as f64 * 100.0 / file.total as f64
    };
    format!("{}/{} · {:.1}%", file.covered, file.total, percent)
}

fn status_label(status: &str) -> &str {
    match status {
        "covered" => "Covered",
        "uncovered" => "Uncovered",
        "unavailable" => "Coverage unavailable",
        _ => "Not executable",
    }
}

fn location_text(location: &Value) -> String {
    if location.get("precision").and_then(Value::as_str) == Some("unavailable") {
        return "Location unavailable".into();
    }
    let start = location.get("start_line").and_then(Value::as_u64);
    let end = location.get("end_line").and_then(Value::as_u64);
    let Some(start) = start else {
        return "Location unavailable".into();
    };
    let mut value = match end.filter(|end| *end != start) {
        Some(end) => format!("{start}–{end}"),
        None => start.to_string(),
    };
    if let Some(column) = location.get("start_column").and_then(Value::as_u64) {
        value.push_str(&format!(":{}", column + 1));
    }
    value
}

fn merge_lines(
    dataset: &[CoverageLineFile],
    supplemental: &[CoverageLineFile],
) -> BTreeMap<String, (BTreeSet<u32>, BTreeSet<u32>)> {
    let mut files = BTreeMap::new();
    for file in dataset.iter().chain(supplemental) {
        let (executable, covered) = files
            .entry(file.path.clone())
            .or_insert_with(|| (BTreeSet::new(), BTreeSet::new()));
        executable.extend(file.executable_lines.iter().copied());
        covered.extend(file.covered_lines.iter().copied());
    }
    files
}

fn source_contents(root: &Path, path: &str) -> Option<Vec<String>> {
    // The runner validates adapter paths against the manifest's package-relative source whitelist.
    fs::read_to_string(root.join(path))
        .ok()
        .map(|source| source.lines().map(str::to_owned).collect())
}

fn metric_summary(
    status: Option<&str>,
    covered: Option<u64>,
    total: Option<u64>,
    percent: Option<f64>,
) -> String {
    match (status, covered, total, percent) {
        (Some("available"), Some(covered), Some(total), Some(percent)) => {
            format!("{covered}/{total} · {percent:.1}%")
        }
        _ => "Unavailable: adapter does not report this metric or its totals".into(),
    }
}

fn contract_filename(index: usize) -> String {
    format!("contract-{index:03}.html")
}

fn source_filename(contract_index: usize, file_index: usize) -> String {
    format!("contract-{contract_index:03}-file-{file_index:03}.html")
}

fn document(title: &str, body: String) -> String {
    format!("<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{}</title><style>{}</style></head><body><main>{}</main></body></html>", escape(title), STYLE, body)
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

const STYLE: &str = "body{font:14px system-ui,sans-serif;margin:0;background:#f6f8fa;color:#24292f}main{max-width:1200px;margin:2rem auto;padding:0 1.5rem}a{color:#0969da}.cards{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:.75rem}.card,.file,.contract{background:white;border:1px solid #d0d7de;border-radius:6px;padding:1rem;margin:1rem 0}.card h3{margin:.1rem 0 .6rem;text-transform:capitalize}table{border-collapse:collapse;width:100%;background:white;margin:1rem 0}th,td{border:1px solid #d8dee4;padding:.45rem;text-align:left;vertical-align:top}th{background:#f6f8fa}.covered{background:#dafbe1}.uncovered{background:#ffebe9}.unavailable{background:#fff8c5}.not-executable{background:#f6f8fa;color:#57606a}.muted,.note,footer{color:#57606a}.note{padding:.75rem;background:#fff8c5;border-left:4px solid #bf8700}code{white-space:pre-wrap;font-family:ui-monospace,monospace}.native-data{background:white;border:1px solid #d0d7de;border-radius:6px;padding:1rem;margin:1rem 0}.native-data pre{overflow:auto;max-height:32rem}tbody.source-files:empty::after{content:'No declared source files';display:block;padding:.45rem;color:#57606a}ul.source-files:empty::after{content:'No declared source files';display:block;color:#57606a}footer{margin:2rem 0}nav{margin-bottom:1rem}";

#[cfg(test)]
mod tests {
    use super::write_report;
    use runner_batch::{BatchReport, CoverageLineFile, CoverageMetricOutcome, CoverageRecord};
    use serde_json::{json, Value};
    use std::collections::BTreeMap;

    fn metrics(available: &[&str]) -> BTreeMap<String, CoverageMetricOutcome> {
        [
            "line",
            "statement",
            "function",
            "branch",
            "region",
            "instantiation",
        ]
        .into_iter()
        .map(|name| {
            let is_available = available.contains(&name);
            (
                name.to_owned(),
                CoverageMetricOutcome {
                    status: if is_available {
                        "available"
                    } else {
                        "unavailable"
                    }
                    .into(),
                    covered: is_available.then_some(1),
                    total: is_available.then_some(2),
                    percent: is_available.then_some(50.0),
                    minimum_percent: Some(80.0),
                    threshold_met: is_available.then_some(false),
                    files: Vec::new(),
                },
            )
        })
        .collect()
    }

    fn entity(
        path: &str,
        metric: &str,
        name: &str,
        line: u64,
        status: &str,
        count: Option<u64>,
    ) -> Value {
        json!({
            "path": path,
            "metric": metric,
            "name": name,
            "location": {
                "precision": "line",
                "start_line": line,
                "start_column": null,
                "end_line": line,
                "end_column": null,
            },
            "status": status,
            "count": count,
        })
    }

    fn contract(
        name: &str,
        dataset: &str,
        source: &str,
        native: Value,
        available: &[&str],
        entities: Vec<Value>,
    ) -> CoverageRecord {
        let mut metrics = metrics(available);
        for metric in metrics.values_mut() {
            if metric.status == "available" {
                metric.files = vec![runner_batch::CoverageMetricFile {
                    path: source.into(),
                    covered: 1,
                    total: 2,
                }];
            }
        }
        CoverageRecord {
            contract: name.into(),
            dataset_paths: Vec::new(),
            datasets: vec![dataset.into()],
            minimum_coverage_percent: 80.0,
            dataset_covered_lines: 1,
            dataset_executable_lines: 2,
            combined_covered_lines: 1,
            combined_executable_lines: 2,
            line_threshold_met: false,
            coverage_threshold_met: false,
            dataset_metrics: metrics.clone(),
            aggregate_metrics: metrics,
            coverage_entities: entities,
            native_report: native,
            declared_sources: vec![source.into()],
            covered_sources: vec![source.into()],
            missing_sources: Vec::new(),
            line_coverage: vec![CoverageLineFile {
                path: source.into(),
                executable_lines: vec![1, 2],
                covered_lines: vec![1],
            }],
            additional_test_coverage: Value::Null,
            additional_line_coverage: Vec::new(),
        }
    }

    #[test]
    fn renders_file_index_and_annotated_pages_from_js_python_and_rust_adapter_data() {
        let root = tempfile::tempdir().unwrap();
        for (path, source) in [
            (
                "js/validator.js",
                "export function validate() {\n  return true;\n}\n",
            ),
            (
                "py/validator.py",
                "def validate(value):\n    if value:\n        return True\n    return False\n",
            ),
            (
                "rust/src/lib.rs",
                "pub fn validate(value: bool) -> bool {\n    value\n}\n",
            ),
        ] {
            let file = root.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, source).unwrap();
        }

        let report = BatchReport {
            results: Vec::new(),
            coverage: vec![
                contract(
                    "javascript",
                    "dataset.yml",
                    "js/validator.js",
                    json!({"format":"v8-inspector","sources":["js/validator.js"],"result":[]}),
                    &["line", "statement", "function", "branch"],
                    vec![
                        entity("js/validator.js", "line", "line 1", 1, "covered", None),
                        entity(
                            "js/validator.js",
                            "function",
                            "validate",
                            1,
                            "covered",
                            Some(2),
                        ),
                        entity(
                            "js/validator.js",
                            "branch",
                            "branch 1.2",
                            2,
                            "uncovered",
                            Some(0),
                        ),
                    ],
                ),
                contract(
                    "python",
                    "nested/dataset.yml",
                    "py/validator.py",
                    json!({"format":"coverage.py","sources":["py/validator.py"],"files":{"py/validator.py":{"lines":[1,2],"arcs":[[1,2],[2,3]]}}}),
                    &["line", "statement", "branch"],
                    vec![
                        entity(
                            "py/validator.py",
                            "branch",
                            "branch 2 → 3",
                            2,
                            "covered",
                            None,
                        ),
                        entity(
                            "py/validator.py",
                            "branch",
                            "branch 2 → 4",
                            2,
                            "uncovered",
                            None,
                        ),
                    ],
                ),
                contract(
                    "rust",
                    "dataset.json",
                    "rust/src/lib.rs",
                    json!({"format":"llvm-cov-export","report":{"data":[{"files":[],"functions":[]}]}}),
                    &["line", "function", "region", "instantiation"],
                    vec![
                        entity(
                            "rust/src/lib.rs",
                            "function",
                            "validate",
                            1,
                            "covered",
                            Some(3),
                        ),
                        entity(
                            "rust/src/lib.rs",
                            "region",
                            "validate region 2",
                            2,
                            "uncovered",
                            Some(0),
                        ),
                    ],
                ),
            ],
        };
        let output = root.path().join("html");
        write_report(&output, root.path(), &report).unwrap();

        let index = std::fs::read_to_string(output.join("index.html")).unwrap();
        assert!(index.contains("dataset.yml"));
        assert!(index.contains("nested/dataset.yml"));
        assert!(index.contains("contract-000-file-000.html"));
        assert!(index.contains("js/validator.js"));
        assert!(index.contains("1/2 · 50.0%"));

        let javascript =
            std::fs::read_to_string(output.join("contract-000-file-000.html")).unwrap();
        assert!(javascript.contains("Coverage adapter: v8-inspector"));
        assert!(javascript.contains("id=\"L1\" class=\"covered\""));
        assert!(javascript.contains("id=\"L2\" class=\"uncovered\""));
        assert!(javascript.contains("export function validate()"));
        assert!(javascript.contains("branch 1.2"));
        assert!(javascript.contains("uncovered"));
        assert!(javascript.contains("Native v8-inspector data for this file"));
        assert!(javascript.contains("export function"));

        let python = std::fs::read_to_string(output.join("contract-001-file-000.html")).unwrap();
        assert!(python.contains("Coverage adapter: coverage.py"));
        assert!(python.contains("Unavailable"));
        assert!(python.contains("branch 2 → 4"));
        assert!(python.contains("Not reported"));
        assert!(python.contains("Native coverage.py data for this file"));
        assert!(python.contains("&quot;arcs&quot;"));

        let rust = std::fs::read_to_string(output.join("contract-002-file-000.html")).unwrap();
        assert!(rust.contains("Coverage adapter: llvm-cov-export"));
        assert!(rust.contains("validate region 2"));
        assert!(rust.contains("uncovered"));
        assert!(rust.contains("Native llvm-cov-export data for this file"));
        assert!(rust.contains("&quot;data&quot;"));
    }

    #[test]
    fn includes_declared_source_without_coverage_as_unavailable() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("no-data.rs"),
            "fn uncovered_by_adapter() {}\n",
        )
        .unwrap();
        let mut record = contract(
            "rust",
            "dataset.json",
            "no-data.rs",
            json!({"format":"llvm-cov-export"}),
            &[],
            vec![],
        );
        record.line_coverage.clear();
        record.declared_sources = vec!["no-data.rs".into()];
        let report = BatchReport {
            results: Vec::new(),
            coverage: vec![record],
        };
        let output = root.path().join("html");
        write_report(&output, root.path(), &report).unwrap();
        let index = std::fs::read_to_string(output.join("index.html")).unwrap();
        assert!(index.contains("contract-000-file-000.html"));
        assert!(index.contains("Unavailable"));
        let page = std::fs::read_to_string(output.join("contract-000-file-000.html")).unwrap();
        assert!(page.contains("Coverage unavailable"));
        assert!(page.contains("fn uncovered_by_adapter() {}"));
    }

    #[test]
    fn escapes_source_and_native_adapter_text() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("unsafe.js"),
            "const text = \"<script>&\";\n",
        )
        .unwrap();
        let record = contract(
            "javascript",
            "dataset.json",
            "unsafe.js",
            json!({"format":"v8-inspector","result":[{"url":"unsafe.js","functions":[],"source":"<adapter>&"}]}),
            &["line"],
            vec![],
        );
        let report = BatchReport {
            results: Vec::new(),
            coverage: vec![record],
        };
        let output = root.path().join("html");
        write_report(&output, root.path(), &report).unwrap();
        let page = std::fs::read_to_string(output.join("contract-000-file-000.html")).unwrap();
        assert!(page.contains("&quot;&lt;script&gt;&amp;&quot;"));
        assert!(page.contains("&quot;&lt;adapter&gt;&amp;"));
        assert!(!page.contains("<script>&"));
    }

    #[test]
    fn renders_unknown_adapter_native_payload_without_language_specific_handling() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("validator.new"), "validate(input)\n").unwrap();
        let mut line = entity("validator.new", "line", "line 1", 1, "covered", Some(7));
        line["location"]["start_column"] = json!(0);
        let record = contract(
            "new-language",
            "dataset.json",
            "validator.new",
            json!({
                "format": "new-language-native-v1",
                "report": {"functions": [{"name": "validate", "hits": 7}]}
            }),
            &["line", "function"],
            vec![line],
        );
        let report = BatchReport {
            results: Vec::new(),
            coverage: vec![record],
        };
        let output = root.path().join("html");
        write_report(&output, root.path(), &report).unwrap();

        let index = std::fs::read_to_string(output.join("index.html")).unwrap();
        assert!(index.contains("validator.new"));
        let page = std::fs::read_to_string(output.join("contract-000-file-000.html")).unwrap();
        assert!(page.contains("Coverage adapter: new-language-native-v1"));
        assert!(
            page.contains("Native adapter payload (unfiltered; no file selector for this format)")
        );
        assert!(page.contains("validate"));
        assert!(page.contains("<td>7</td>"));
        assert!(page.contains("1:1"));
    }
}
