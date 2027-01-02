# Contract runner

The runner validates a contract manifest, loads its JSON or YAML dataset, and
executes the root contract and any declared nested contracts in one run. Each
contract gets its own invocation and isolation boundary. Results and coverage
remain grouped by contract in the root report.

The runner reads every manifest-declared dataset before creating isolated
commands, flattens cases and sequence steps, and invokes each contract's
`execution.command` once with that contract's complete batch. An optional
`execution.setup` command runs from the package directory before staging and
isolation. The runner sends one
contract-local JSON document on stdin, with case and step identities,
optional setup IDs, and no expected outputs or predicates:

```json
{"contract":"example","package":".","validator":"src/validator.py","coverage_sources":["src/validator.py"],"requests":[{"key":{"case_id":"case-1","step_id":null,"dataset_id":"0"},"input":{"value":1},"setup":null,"parallel":false}]}
```

The contract-owned command imports its language support package and validator,
then returns one JSON document on stdout. Its `results` preserve request keys
and contain either `output` or `error`; `coverage` carries the native report
and exercised source paths. The support package is an importable interface, not
a second CLI or runner. The runner handles dataset and step traversal,
expected-output matching, predicate evaluation, coverage enforcement, and
reporting. Adjacent
steps marked `parallel: true` are grouped into one concurrent adapter request;
other steps run sequentially.

## CLI capabilities and configuration

The executable supports two commands:

```sh
contract-runner run-manifest <manifest-path> [options]
contract-runner show-isolation-plan <manifest-path> [options]
```

For `run-manifest`, every manifest loaded for execution, including nested
manifests, must have a filename whose stem contains an exact dot-delimited
`open-contract` segment and ends in `.yaml` or `.yml`. With
`--no-nested-contracts`, only the root manifest is loaded for execution.

`run-manifest` executes the dataset and writes its coverage report. It accepts
all options in the table below. `show-isolation-plan` only resolves and prints
the isolation plan; it accepts `--isolation` and `--isolation-runtime`, but not
coverage or fingerprint options.

| Option | Command | Purpose |
| --- | --- | --- |
| `--isolation <auto\|tempdir\|none\|bwrap\|landlock>` | Both | Select the execution boundary. Defaults to `OPEN_CONTRACT_ISOLATION`, then `auto` if unset. |
| `--isolation-runtime <path>` | Both | Replace the bundled runtime YAML for `bwrap` or `landlock`. Invalid with `none` and `tempdir`. |
| `--coverage-report <path>` | `run-manifest` | Write the coverage report. Defaults to `.coverage/latest.json`. |
| `--coverage-html <directory>` | `run-manifest` | Ask each coverage-capable language adapter to write its conventional HTML report in a contract-specific subdirectory. |
| `--no-nested-contracts` | `run-manifest` | Run only the root manifest; nested contracts are not planned or included in results and coverage. Nested execution is the default. |
| `--disable-fingerprints` | `run-manifest` | Skip per-case fingerprint checks while retaining output and aggregate coverage checks. Equivalent to `OPEN_CONTRACT_DISABLE_FINGERPRINTS=1`. |
| `--update-fingerprints` | `run-manifest` | Rewrite fingerprints after all cases and coverage requirements pass. Cannot be combined with `--disable-fingerprints` or `OPEN_CONTRACT_DISABLE_FINGERPRINTS=1`. |

With `--coverage-html`, each contract adapter receives the optional
`coverage_html_directory` field in its existing batch request and writes its
native report at `<directory>/contract-<contract-name>/index.html`. The runner
prints those entrypoints and grants the adapter write access only to that
contract's report directory. HTML generation uses coverage already collected
by the adapter; it does not start another adapter invocation.

Each nested contract runs with the selected backend in its own isolation
boundary and filesystem policy. The parent can read the child's declared
`implementation.sources` and `implementation.interface`; it cannot read the
child manifest, datasets, tests, or setup inputs. A manifest may declare an
optional `execution.setup` command next to its required `execution.command`.
Setup runs from the contract package before its staged tree and isolation
boundary are created. Its artifacts are available to the isolated invocation
only through the manifest's declared filesystem policy.

The runner reads these environment variables from its own process:

| Variable | Used by | Meaning |
| --- | --- | --- |
| `OPEN_CONTRACT_ISOLATION` | Both commands | Default isolation choice: `auto`, `tempdir`, `none`, `bwrap`, or `landlock`. An explicit `--isolation` takes precedence. |
| `OPEN_CONTRACT_DISABLE_FINGERPRINTS` | `run-manifest` | Disable per-case fingerprints when set to `1`, `true`, `yes`, or `on`; `0`, `false`, `no`, or `off` leaves them enabled. Other values are errors. |

Each contract may name its adapter with a scalar `language_adapter` path to
one `runtime.yaml`. The runner loads only that explicit path; it does not infer
an adapter from a language name or search a built-in catalog. The shared
`SandboxPolicy` declares adapter package files and environment assignments
needed by `execution.command`. An assignment has exactly `name` and `value`;
`inherit` is a separate list. Adapter-owned values belong in the adapter's
`runtime.yaml`, not in a contract manifest. Runtime filesystem paths are
relative to the directory containing `runtime.yaml`.

Each manifest `datasets` entry may be a legacy path string or a mapping with a
`path` and optional `schema` reference. The runner reads the YAML schema file
along with its dataset before isolation.
The Rust runner validates every call input and each present expected value,
including sequence steps, before it invokes the adapter. The schema dialect is documented in
[`schemas/README.md`](../../schemas/README.md#per-dataset-value-schemas).

For example, the command may launch a contract-owned Python wrapper that imports
the resolved adapter entrypoint from the injected environment variable:

```yaml
execution:
  setup: [python3, -m, pip, install, -r, requirements.txt]
  command: [python3, contract_command.py]
language_adapter: ../../adapters/python/runtime.yaml
coverage_sources:
  - src/
filesystem:
  read: [contract_command.py, src]
  write: []
```

The adapter policy uses the same `SandboxPolicy` schema as backend runtime
files:

```yaml
version: 1
filesystem:
  read: [src]
environment:
  assignments:
    - name: OPEN_CONTRACT_LANGUAGE_ENTRYPOINT
      value: src/open_contract_language/batch_adapter.py
```

After environment layers are resolved, the runner requires
`OPEN_CONTRACT_LANGUAGE_ENTRYPOINT` and checks its final value at runtime
against the adapter's `filesystem.read` resources. It supplies the resolved
file path to the command wrapper.
The adapter policy does not select a Python dependency directory or modify
`PYTHONPATH`; the command's selected Python environment resolves its own
dependencies.

Run the Rust executor with runtime-selected isolation:

```sh
cargo run --manifest-path runner/rust/Cargo.toml -- run-manifest open-contract.yaml \
  --isolation auto \
  --coverage-report /tmp/contract-coverage.json
```

`OPEN_CONTRACT_ISOLATION` supplies the isolation mode when `--isolation` is
omitted. An explicit command-line value takes precedence. This also applies to
`show-isolation-plan`:

```sh
OPEN_CONTRACT_ISOLATION=auto cargo run --manifest-path runner/rust/Cargo.toml -- \
  run-manifest open-contract.yaml
```

`tempdir`, `none`, `bwrap`, and `landlock` are runtime execution choices.
`tempdir` preserves the copied-workspace behavior: it copies declared contract
files to a fresh temporary tree and accepts package-relative read/write paths.
`none`, `bwrap`, and `landlock` execute from the checkout without copying
contract files. In those modes, `filesystem.read` and `filesystem.write` paths
may be relative to the contract directory (including paths leaving it) or
absolute host paths. `none` applies no filesystem policy; bubblewrap and
Landlock enforce the declared paths using their native mechanisms.

Nested contracts in a `tempdir` run share one randomized temporary tree. In
the direct modes, nested contracts remain at their source paths in the
checkout. For every invocation of a contract's `execution.command`, Rust
creates a unique temporary directory under the standard OS temporary root and
sets `TMPDIR`, `TMP`, and `TEMP` to that path. The directory is removed by the
runner after the command exits, including when it returns a failure status.
Bubblewrap exposes that directory inside its private `/tmp`; Landlock grants
the command write access to only that temporary directory. Contract commands
should use these variables or their language's standard temporary-file API
instead of creating static scratch directories without a specific need. Rust
invokes each contract's declared command once for its full batch. The runner
uses only the runtime manifest named by `language_adapter`; it does not infer
adapter dependencies from a language name.

For `bwrap` and `landlock`, the runner loads the same bundled
`SandboxPolicy` from `runner/isolation-runtime.yaml`. Adapter
`runtime.yaml` files use the same `SandboxPolicy` schema. The shared runtime and adapter
policies use `filesystem.read` and `filesystem.write`, matching contract
manifests. Absolute paths resolve from the host; relative paths resolve from
the policy file. Adapter policies set `OPEN_CONTRACT_LANGUAGE_ENTRYPOINT` with
a regular `name`/`value` assignment. Each policy has a `strict` boolean
that defaults to `true`. A non-strict policy skips only its own unavailable
paths; present paths keep their declared access, and another layer's strictness
is unaffected.

The shared isolation runtime declares `bubblewrap.args` using
`${BUBBLEWRAP_ISOLATION_ARGS:---share-net}`. When set, the environment variable's
whitespace-separated values replace the default. The runner expands it for
Bubblewrap without passing it into the contract environment or invoking a
shell. Values are applied after the default namespace flags; Landlock ignores
the variable.

For example:

```sh
cargo run --manifest-path runner/rust/Cargo.toml -- run-manifest open-contract.yaml \
  --isolation bwrap \
  --isolation-runtime ./runtime/custom.yaml
```

Bubblewrap mounts listed host paths read-only. Landlock grants read and execute
access to listed host paths. Both backends resolve the command executable and
add its containing directory and parent, including those roots for a resolved
symlink target. This is backend behavior, not a policy field.
`--isolation-runtime` is only accepted with `bwrap` and `landlock`; it is not
accepted with `none` or `tempdir`. Runtime YAML describes host runtime
dependencies such as system libraries and executables. Contract-owned or
shared contract files belong in `filesystem.read`/`filesystem.write`.

A policy explicitly allowlists host variables. Present inherited values pass
unchanged to the child and can also be used in ordered assignments. Missing
allowlisted values stay absent; ambient variables not listed are cleared. For
example:

```yaml
version: 1
environment:
  inherit: [PATH, LANG]
  assignments:
    - name: PATH
      value: "${PATH:-/usr/local/bin:/usr/bin:/bin}"
    - name: LANG
      value: "${LANG:-C.UTF-8}"
    - name: TOOL_BIN
      value: /opt/tool/bin
    - name: PATH
      value: "${TOOL_BIN}:${PATH}"
```

For an adapter command, `OPEN_CONTRACT_LANGUAGE_ENTRYPOINT` is owned by the
adapter runtime. The runner checks the final environment value at runtime and
requires its file to be within the adapter's declared `filesystem.read` paths.
The variable can come from an assignment or an explicitly inherited value; a
contract manifest should not set it.

Host variables used by contract environment substitutions or passed directly
to contract commands must appear in `environment.inherit` on the selected
backend or adapter policy. A custom backend policy can provide extra inherited
names with `--isolation-runtime`; adapter policies can declare them directly.

`--coverage-report <path>` writes a version 1 JSON artifact. Each contract entry
includes its coverage status, declared/covered/missing sources, dataset and
aggregate line totals, and executable, covered, and uncovered line numbers per
file. The adapter's native report is retained under `native_report`. The
artifact format is defined by `schemas/coverage-report.v1.schema.json`; adapter
line data follows `schemas/adapter-coverage.v1.schema.json`. The runner validates
both formats and reports the contract and schema field when data is invalid.
Language adapters translate their native coverage into this shared line format;
Rust does not parse language-specific coverage reports. Only dataset execution
contributes to contract coverage.
When enabled, the runner also prints a compact per-file line summary to stderr,
including uncovered line ranges, so the gaps are visible without opening the
JSON artifact. Dataset coverage is always reported independently. A manifest may
explicitly list rare supplemental test files; adapters run them only after the
dataset reaches 90% line coverage and report their results and line coverage in a
separate section. Ordinary language test suites are never included. Supplemental
coverage does not change dataset fingerprints or dataset coverage percentages.
Runtime-specific per-case covered-line baselines live separately under the
nearest project `.coverage` directory in one JSON sidecar per opaque adapter
profile. Each sidecar mirrors contract, dataset, case, and step IDs and stores
only source paths and covered line numbers. `--update-fingerprints` updates
these sidecars without rewriting dataset files; legacy `coverage_fingerprint`
values remain supported for the default profile.
Each declared file must also appear in `filesystem.read`; Python modules and
JavaScript modules export a `run()` function, which may throw or return `false`
to report failure. For example:

```yaml
supplemental_tests: [tests/edge_cases.py]
filesystem:
  read: [dataset.yaml, validator.py, tests/edge_cases.py]
```

Per-entry fingerprints can be disabled for a diagnostic run with
`--disable-fingerprints` or `OPEN_CONTRACT_DISABLE_FINGERPRINTS=1`. The runner
passes this choice to the language adapter, which skips per-entry coverage
scopes. The runner then skips fingerprint presence, format, and match checks;
aggregate dataset line coverage and expected-output checks remain active. No
dataset fields need to be changed. The environment value accepts `1`, `true`,
`yes`, or `on` to disable, and `0`, `false`, `no`, or `off` to leave checks on.

Bootstrap contract checks default to aggregate-only coverage: `make
check-bootstrap-contracts` skips the per-case LLVM exports and fingerprint
comparisons while still running each dataset's cases and enforcing aggregate
coverage. Use `make check-bootstrap-contracts-with-fingerprints` to enable those
per-case checks. This Makefile choice applies only to bootstrap checks and does
not alter `run-manifest` behavior.

Adapters return the normalized per-case line data with the batch; the runner
does not parse language-specific native report formats. The artifact is written
even when case or coverage checks fail.

The shared `runner-errors` package preserves the CLI exit code and adds
runner context to errors returned by contract execution. Its bootstrap contract
exercises rendering and propagation from its dataset.
