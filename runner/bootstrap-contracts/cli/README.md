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

Open `.coverage/cli-html/index.html` in a browser. The index groups contracts
and links each declared source file to an annotated source page. File pages
show line status and per-file line, statement, function, branch, region, and
instantiation summaries when the adapter supplies them. They also show
normalized entity locations and counts, plus expandable native adapter data
for that file (`v8-inspector`, `coverage.py`, or `llvm-cov-export`). For other
native formats, the complete raw adapter payload is shown as unfiltered detail;
the normalized source and entity view remains file-specific. The runner uses
the coverage returned by the existing adapter call; it does not invoke an
adapter a second time or ask an adapter to generate HTML. Metrics the adapter
does not provide are labeled unavailable. Declared files without coverage
remain visible with unavailable coverage. Since an adapter runs a contract's
datasets as one batch, coverage is labeled as the contract-wide union and is
not attributed to individual datasets.

Every manifest loaded for execution by `run-manifest`, including nested
manifests, must have a filename whose stem contains an exact dot-delimited
`open-contract` segment and ends in `.yaml` or `.yml`. When
`--no-nested-contracts` is used, only the root manifest is loaded for execution.
`show-isolation-plan` remains a read-only inspection command and accepts any
root manifest filename.
