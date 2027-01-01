# Rust runner CLI bootstrap contract

This bootstrap package owns the command-line interface used by
`runner/rust`. The Rust runner binary delegates its arguments to the public
`runner_cli::execute` entry point; the dataset invokes that same function.

The dataset shows complete CLI invocations: each case gives its real argument
input and complete exit code, stdout, and stderr result. A setup fixture ID
resolves external files and environment values in the test fixture registry;
the validator then passes the case's input unchanged to the CLI.

`run-manifest` prints a `Contracts executed` section before the aggregate
dataset summary. The section lists each contract in recursive traversal order
with that contract's passed and total dataset-case counts. The aggregate line
and any per-case failure details follow.

Nested manifests run by default. Pass `--no-nested-contracts` to execute only
the root manifest; nested contracts are omitted from the execution and coverage
reports.

`run-manifest` keeps failure output concise by default: it prints the failed
case, its verification error, and actual result. Add `--verbose` to also print
expected and observed coverage fingerprints and covered source lines for
fingerprint mismatches, including failed sequence steps. Coverage checking
and the machine-readable coverage report are unchanged by this display option.

## Inspect contract interfaces

`show-interface-map` is a read-only command that follows the selected root
manifest's `nested_contracts` declarations and reads each contract's declared
implementation interface files. Select `tree` to show manifest nesting or
`class` to show the public API declarations as UML classes. Each contract's
`interface.functions` appear in a class named from the manifest, while each
`interface.classes` export appears as its own named class with its declared
constructor, properties, and methods. Nesting edges connect each contract's
representative class and are labeled `nests`. The output follows declarations;
it does not infer calls from implementation code.

Print a Mermaid tree to the terminal:

```sh
cargo run --manifest-path runner/rust/Cargo.toml -- \
  show-interface-map runner/bootstrap-contracts/cli/open-contract.yaml \
  --format tree
```

Write a UML class diagram's Mermaid source to a file:

```sh
cargo run --manifest-path runner/rust/Cargo.toml -- \
  show-interface-map runner/bootstrap-contracts/cli/open-contract.yaml \
  --format class --output docs/contract-interfaces.mmd
```

The command writes Mermaid source, not a rendered image. Paste it into a
Mermaid code fence in a Markdown document, or render the `.mmd` file with a
Mermaid-compatible viewer. A contract without declared interface files is
shown without methods and marked as having no interface declared.

Run the checks from the `open-contract` repository root:

```sh
make check-cli-contract
```

Generate an offline HTML coverage report from the language adapters' coverage
data with:

```sh
cargo run --manifest-path runner/rust/Cargo.toml -- run-manifest \
  runner/bootstrap-contracts/cli/open-contract.yaml \
  --coverage-html .coverage/cli-html
```

Each contract adapter writes its conventional native report to a dedicated
subdirectory of `.coverage/cli-html`. The command prints each report's
`index.html` path; open that file in a browser. Python uses coverage.py HTML,
JavaScript uses Istanbul HTML, and Rust uses `llvm-cov show --format=html`.
Those reports include the tool's own file summary and annotated source pages,
so their appearance follows the language's coverage tool. The runner passes
the output directory during the existing adapter invocation and grants write
access only to that directory. It does not parse native report formats, render
coverage pages, or run contract tests a second time. A new language adapter can
support HTML by honoring the same optional `coverage_html_directory` request
field; the runner's language-neutral protocol does not need another language
specific renderer. Machine-readable coverage JSON, metrics, entities, and
thresholds remain separate and unchanged. The CLI prints adapter HTML rendering
time separately, without claiming that this makes test execution or coverage
collection faster.

Every manifest loaded for execution by `run-manifest`, including nested
manifests, must have a filename whose stem contains an exact dot-delimited
`open-contract` segment and ends in `.yaml` or `.yml`. When
`--no-nested-contracts` is used, only the root manifest is loaded for execution.
`show-isolation-plan` remains a read-only inspection command and accepts any
root manifest filename.

## Inspect an isolation plan

`show-isolation-plan` prints the report as plain text by default. Pass
`--format json` to render the same report model as JSON:

```sh
cargo run --manifest-path runner/rust/Cargo.toml -- \
  show-isolation-plan examples/python/greeting/open-contract.yaml \
  --format json
```

Both formats follow [`schemas/isolation-plan.v1.schema.json`](../../../schemas/isolation-plan.v1.schema.json).
The report contains `format_version`, the requested and selected backend, the
root manifest with its source `path`, and the `contract-runtime`,
`isolation-runtime`, and `language-runtime` policy layers. Each direct nested
contract is listed under `policy_layers.contract-runtime.sandbox_policy.nested_isolations`
with its manifest filename and the implementation source and interface paths it
contributes to that parent. It does not expose the child’s private files or
transitively combine child grants.
