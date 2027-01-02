![Open Contract cover](open-contract.svg)

# Open Contract

Open Contract has one generic runner, written in Rust. It plans a manifest,
starts one filesystem isolation boundary, runs the dataset batch and declared
nested contracts, then verifies outputs and predicates after execution.

## Repository layout

```text
runner/rust/                         Generic runner and application composition
runner/tools/                        Developer tooling for bootstrap dataset coverage
contract-languages/python/           Python validator adapter and support
contract-languages/javascript/        JavaScript validator adapter and support
runner/bootstrap-contracts/          Open Contract's own contract packages
  manifest/                          Manifest planning contract and Rust code
  isolation/                         Filesystem isolation contract and Rust code
  batch-execution/                    Dataset, step, and nested execution contract
  verification/                      Expected output and predicate matching contract
  predicates/                        Predicate semantics and conformance corpus
bin/                                  Low-level isolation launch helpers
```

The Python and JavaScript directories provide language-specific validator
execution and native coverage collection. They do not select isolation, plan
contracts, traverse datasets, match expectations, or evaluate predicates.

Each Rust bootstrap package is stored next to the contract dataset that
exercises it. The Rust application depends on those packages; the bootstrap
contracts are not placeholder copies of code hidden in the application.

## Why contracts

A consumer dataset case describes one call to the contract's public
interface. Its `input` is passed unchanged to the public validator; sibling
`expected` and optional `predicate` describe the result the validator actually
returns. The language adapter invokes the validator with that input and
returns its result. The Rust runner checks the result against `expected` and
then evaluates the optional predicate. A returned error is part of that
observable result and is checked in the same way.

Dataset cases do not define fixtures, harness operations, or alternate
execution layers. When a test harness needs to prepare an external condition,
keep setup in validator-side code selected by the case ID and run it before
the public call. Then make the same public call with the dataset's actual
input and check the result it produces. Setup must not fabricate the result
or bypass the public interface. Open Contract runs each contract inside the
filesystem boundary declared by its manifest.

Dataset cases are the primary behavior checks because they describe what a
contract user can provide and observe. Use ordinary unit tests for internal
conditions the public interface cannot expose; those tests do not add dataset
coverage. Unit tests may reuse dataset inputs as regression examples.

Organize datasets to help a reader see the behavior a contract implements.
Keep a small contract in one dataset when that is already clear; split larger
sets when each group gives a useful view, such as normal use, meaningful
boundaries, or failures. Use clear dataset names and representative cases as
the guide. Descriptions and categories are optional and are not required by
the dataset schema. Do not split cases only to sort them by size or code path.

For example, a manifest may list `datasets/happy-path.yaml`,
`datasets/boundaries.yaml`, and `datasets/failures.yaml` when those groups help
explain the public behavior. This organization is for reading and maintenance:
the runner executes every declared dataset together, applies the manifest's
shared coverage threshold to their union, and retains each case's own coverage
fingerprint. Dataset grouping does not provide selective execution.

## Run contracts

Select the isolation backend when invoking the Rust runner:

```sh
cargo run --manifest-path runner/rust/Cargo.toml -- \
  run-manifest examples/javascript/open-contract.yaml \
  --isolation auto
```

The manifest declares datasets and an `implementation` object. Its `sources`
list contains contract-local implementation directories, and its `interface`
list contains JSON interface schema files. The runner recursively expands each
source directory in sorted order and passes the resolved file list to the
language adapter, so adding a file under that directory includes it in
coverage. Source directories and interface files cannot escape the contract
package or contain symlinks. `implementation.sources` measures only public
production code exercised by datasets. Dataset validators, interface dispatch
wrappers, command entrypoints, fixtures, and test helpers are harness code and
belong under the contract package's `tests/` directory. Dataset data files stay
at the contract package root. Other contract paths are resolved from the
manifest's package directory; relative paths may use `..` where that field
permits it. Files needed by the isolated command must also be readable under
`filesystem.read`.

Use `directories` to define named directory roots relative to the package and
refer to them as `@name/path` in path fields. Roots may use `..` to reach parent
directories. Implementation source directories and datasets use their declared
paths directly. For example:

```yaml
datasets: [dataset.yaml]
implementation:
  sources: [src]
  interface: [public-interface.json]
filesystem:
  read: [src, public-interface.json]
  write: []
```

Aliases resolve from the contract package, in declaration order independent of
their YAML key order. Unknown aliases fail manifest loading. Aliases abbreviate
paths only; they do not grant filesystem permissions by themselves.

The Rust runner reads declared dataset and value-schema files before starting
the isolated command, then sends the complete request batch to that command as
JSON on standard input. Dataset files are runner inputs and are not available
to the command: exact dataset entries are removed from its filesystem policy,
and broader read or write paths that would include a dataset are rejected.
This keeps the command from rereading or changing the dataset while preserving
runner-side execution.

`filesystem.read` and `filesystem.write` entries are host paths: relative
entries resolve from the contract directory, and absolute entries are
accepted. They may refer to shared files outside the contract directory.

`--isolation tempdir` preserves the original staged-copy behavior: declared
contract files are copied into a fresh temporary package tree before execution.
It accepts package-relative filesystem entries only. `none`, `landlock`, and
`bwrap` use the checkout directly. `none` applies no filesystem restrictions;
Landlock and bubblewrap apply the manifest's read/write paths to their native
filesystem views. Contract code should use relative paths for files inside its
package; external relative paths resolve from the source contract directory.

Each contract invocation starts its own isolation boundary. The root and each
declared nested contract receive separate invocations and batches. Results and
coverage are reported per contract in the root report.

### Nested contract filesystem access

The runner reads nested manifests before starting contract invocations. The
parent invocation receives only the nested contract's declared
`implementation.sources` and `implementation.interface` files. Child
manifests, datasets, tests, and setup files are not exposed to the parent.
Each child invocation receives the filesystem policy declared by that child's
own manifest.

A manifest may also declare `execution.setup` beside its required
`execution.command`. After collecting and validating the root and nested
manifests, the runner runs setup once for each contract that declares it,
before reading or validating any declared dataset. Setup runs from that
contract's package outside the isolation boundary. If setup is absent, no setup
process is launched; if setup fails, dataset loading does not begin. Setup
artifacts are available to the isolated command only when the filesystem policy
declares them. Setup therefore runs even when a dataset is later found to be
missing or invalid.

### Contract commands and language adapters

The contract owns the command that receives the batch. When a manifest declares
`language_adapter`, the runner loads that adapter's SandboxPolicy and combines
its filesystem and environment grants with the backend policy. The adapter
policy sets `OPEN_CONTRACT_LANGUAGE_ENTRYPOINT` through an
`environment.assignments` entry with `package_path`; the adapter file must also
be covered by `filesystem.read`. The contract's command wrapper reads that
variable, loads the adapter, and calls it. The runner does not launch the
adapter as a second command. When `execution.setup` is declared, it runs before
dataset loading, then the runner stages the contract tree and creates
isolation, allowing setup artifacts to be staged under the contract's
filesystem policy.

```mermaid
flowchart TD
    M[Collect and validate manifest tree] --> S{execution.setup declared?}
    S -->|yes, once per contract| Q[Run setup in each package]
    S -->|no| D[Read and validate datasets]
    Q -->|all setup completes first| D
    M --> R[Runner]
    D --> R
    M -->|execution.command| R
    M -->|language_adapter| L[Adapter SandboxPolicy]
    L -->|entrypoint and files| R
    R -->|stages declared filesystem and runtime files| I[Isolated contract]
    R -->|sets OPEN_CONTRACT_LANGUAGE_ENTRYPOINT| C[Contract command wrapper]
    R -->|runs execution.command with batch on stdin| C
    C -->|loads adapter at environment path| A[Language adapter]
    C -->|supplies validator wrapper| A
    A -->|returns outputs and coverage| C
    C -->|writes serialized report| R
```

The environment variable carries the configured entrypoint path from the
runner to the contract-owned wrapper. For example, the Python wrapper loads it
with `importlib`, while the JavaScript wrapper uses `require()` for its
CommonJS adapter; each then calls its adapter's dataset function and returns
the report on standard output.

If a contract uses another contract's files without listing its manifest under
`nested_contracts`, the runner treats those files as ordinary dependencies and
does not execute that contract's dataset. The using contract must declare the
required paths in its own filesystem policy.

Use the read-only `show-interface-map` CLI command to inspect a root contract's
declared structure and public interfaces. `--format tree` renders the
`nested_contracts` hierarchy; `--format class` renders the declared functions,
constructors, properties, and methods as Mermaid UML class diagram source. Both formats
follow manifest declarations and do not infer relationships or operations from
implementation code. In class format, each manifest's functions and each declared
class export appear as separate named UML classes; parent-child manifest relations
are labeled `nests`. See the
[CLI guide](runner/bootstrap-contracts/cli/README.md#inspect-contract-interfaces)
for stdout and file-output examples. The command emits Mermaid source rather
than rendering an image.

## Isolation backends

- **Bubblewrap** provides a restricted filesystem view and namespace
  isolation. The shared runtime enables host network access by default and
  mounts declared host paths and required runtime resources.
- **Landlock** restricts filesystem access to allowed paths. Paths remain
  at their host locations, and Landlock does not restrict networking.

Isolation startup failures are reported; the runner does not continue the
contract outside the requested boundary. `none` is available for trusted
checks and debugging only. `tempdir` provides a disposable copied workspace,
not an operating-system access boundary.

## Verification and coverage

Runner JSON and YAML datasets use the shared
[`dataset.v1.schema.json`](schemas/dataset.v1.schema.json) schema. The runner
validates each dataset against this root-level Open Contracts schema before
loading it; runner-specific checks then enforce unique IDs, valid setup
fixtures, and observed coverage fingerprints.
See [`schemas/README.md`](schemas/README.md) for how the dataset schema
differs from the bundle schema. A manifest dataset entry may additionally
reference YAML schemas for that dataset's call `input` and `expected` values.
The Rust runner validates those values for standalone cases and sequence steps
before adapter execution. See
[`schemas/README.md`](schemas/README.md#per-dataset-value-schemas) for the
manifest syntax and compact YAML dialect.

Language adapters receive batches of inputs and return serialized outputs,
errors, and native coverage. The Rust verifier compares outputs with exact
expected values or evaluates the shared predicate language after the batch
returns. Contracts are not assumed to be network services.

Bootstrap Rust packages run their dataset executable with
`runner/tools/check_bootstrap_contract_coverage.py`. The dataset must cover
100% of implementation lines and LLVM regions. Unit-test coverage is excluded
from this requirement; use unit tests for implementation details the public
dataset interface cannot exercise.

Generate adapter-native HTML coverage with one goal per language:

```sh
make coverage-python-html
make coverage-javascript-html
make coverage-rust-html
```

Each goal invokes the Open Contract runner with `--coverage-html` for that
language's contract manifests. `make coverage-html` depends on all three goals.
Reports are written under `.coverage/html/`, one directory per contract,
including nested Rust contracts. The runner uses coverage collected during each
invocation; there is no profile merge or HTML postprocessing step. Bootstrap
contract checks report their dataset coverage directly in the check output.

Every Open Contract dataset case and step must have a matching coverage
baseline for the active adapter profile. Existing `coverage_fingerprint`
values remain supported for the default profile. Profile-specific baselines
live in `.coverage` sidecars and store package-relative source paths with their
covered line numbers. Inserting unrelated lines above covered code does not
invalidate a legacy fingerprint; changing the covered line set does. Missing
or stale baselines fail the case and must be refreshed when observed coverage
changes.
Coverage checks use the repository-pinned Rust toolchain because LLVM versions
can map source coverage to lines differently. Rustup installs the configured
toolchain and `llvm-tools-preview` component when they are missing.

For runner-executed datasets, run
`cargo run --manifest-path runner/rust/Cargo.toml -- run-manifest <open-contract.yaml> --update-fingerprints`
to write observed covered-line sets to a profile-specific sidecar under
`.coverage/`. The sidecar mirrors contract, dataset, case, and step identities
and contains only source paths and covered line numbers. Dataset files keep
their existing format. The adapter supplies the runtime profile name, so each
language adapter can define a stable identifier for its own runtime and
coverage tooling. The runner prints changed cases or steps and their covered
files and lines. It writes updates only when all dataset outputs pass and
coverage requirements are met. Normal runs remain read only and fail when the
current profile has no matching baseline or its line set changed; the update
option cannot be combined with `--disable-fingerprints`.

Repeated fingerprints are allowed: those entries cover the same source text,
though they may assert different behavior. Fingerprints therefore provide a
dataset coverage duplication metric: repeated values identify cases that
reveal the same covered paths and lines. Treat repeats as a signal to review
whether cases are redundant and could be deduplicated; matching fingerprints
alone do not show that their inputs or assertions are interchangeable. A
repeated fingerprint adds no new line coverage by itself.

The runner prints a concise case and coverage summary, including uncovered line
ranges. It always writes the full report to
`.coverage/latest.json`; `--coverage-report <path>` selects a
different location. A run exits nonzero when cases fail, a required fingerprint
is missing or mismatched, or the manifest's coverage threshold is not met.

Set `minimum_coverage_percent` once at the top level of the Open Contract
manifest. This one percentage applies to every supported coverage metric the
runner reports, including lines, statements, functions, branches, regions, and
instantiations. A metric passes only when its measured coverage meets that
shared minimum. Coverage from all datasets declared by a contract is unioned
before this threshold is enforced, while each case keeps its own independent
coverage fingerprint. There are no separate per-metric thresholds. The old
nested `coverage` configuration is rejected; manifests must use the top-level
key.

Run the runner, bootstrap-contract coverage checks, and language support checks
with the conventional `all` goal:

```sh
make all
```

`make all`, the default `make` goal, and `make check-contracts` run the same
complete check suite.

Choose the isolation mode for every Open Contract example run by this goal with
`OPEN_CONTRACT_ISOLATION`. `auto` tries Bubblewrap, then Landlock, then a
temporary copied package, and finally unrestricted `none`. It reports the
selected mode and why stronger modes were skipped. The fallback checks whether
the backend can start a minimal command; failures from the actual contract do
not trigger a weaker retry. Explicit values `tempdir`, `none`, `landlock`, and
`bwrap` continue to select one mode without fallback:

```sh
OPEN_CONTRACT_ISOLATION=auto make check-contracts
```

This setting applies to the Python, JavaScript, and nested Rust examples that
invoke the Rust runner. Bootstrap component checks call their Rust APIs
directly, so they do not use runner isolation. If unset, the Makefile uses
`auto`.

Each `run-manifest` invocation prints the selected backend before its dataset
summary. Explicit selections print `Isolation mode: <backend>`; automatic
selection prints `Isolation auto selected: <backend>` followed by fallback
details when applicable.

Nested contracts run by default. Pass `--no-nested-contracts` to execute only
the root manifest and omit nested contracts from result and coverage reports.

For a diagnostic runner invocation, set
`OPEN_CONTRACT_DISABLE_FINGERPRINTS=1` or pass `--disable-fingerprints` to the
Rust runner. This skips per-entry fingerprint collection and matching while
retaining expected-output checks and aggregate dataset coverage requirements.
Fingerprint checks remain enabled by default.

Cargo artifacts and Rust coverage reports are written under the user's home
cache directories rather than into the checkout.

## Troubleshooting

### Where runtime files are declared

Access requirements belong in versioned YAML at the layer that owns them:

| Resource | Declaration |
| --- | --- |
| Shared OS resources, such as access to `/dev/null` | `runner/isolation-runtime.yaml` |
| Language adapter tools, libraries, and installed dependencies | The language adapter's `runtime.yaml`, selected by the contract manifest |
| Contract inputs, implementation, executable, and writable outputs | The contract manifest's top-level path fields and filesystem declarations |

The runner combines the shared isolation runtime policy, each contract's filesystem
policy, and the adapter policy explicitly named by `language_adapter`.
`language_adapter` still points directly to one `runtime.yaml`; the runner does
not infer a language or search for packages. Runtime and adapter
policies use the same `SandboxPolicy` schema and resolver. Their `filesystem`
objects use the contract manifest's `read` and `write` keys. Relative paths
resolve from the policy file, absolute paths from the host. `--isolation-runtime
<file>` replaces the OS-backend default; it does not replace adapter policy
data. Keep intentional overrides in maintained YAML files. Do not generate
permission manifests or add hidden access grants in example scripts or Make
recipes.

The shared runtime declares Bubblewrap arguments in `bubblewrap.args`. Its
default uses `${BUBBLEWRAP_ISOLATION_ARGS:---share-net}`. When that environment
variable is set, its whitespace-separated values replace the default. The
runner expands it for Bubblewrap without passing the variable into the
contract's environment or invoking a shell. Landlock and other backends ignore
it. These arguments can change Bubblewrap's isolation behavior, so review
overrides as security policy changes.

Each SandboxPolicy layer defaults to `strict: true`, so every path it declares
must exist. Set `strict: false` when a generic runtime lists paths that may be
absent on some hosts; missing paths from that layer are skipped, while present
paths retain their declared access. This setting does not weaken another
policy layer.

Manifests may declare a top-level `environment` map for setup and execution:

```yaml
environment:
  API_ROOT: "${SERVICE_ROOT}/v1"
  API_TOKEN: "${SERVICE_TOKEN}"
```

`${NAME}` references resolve at runtime across inherited values, policy
assignments, and the contract environment. A policy's `environment.inherit`
explicitly allowlists host variables: each present value is passed unchanged
to the isolated command and is available to substitutions; missing values stay
absent and other host variables are cleared. For example, a contract using
`SERVICE_ROOT` and `SERVICE_TOKEN` must run with a backend or adapter policy
that lists both names in `inherit`. Contract values override same-named policy
assignments. Unset
or invalid references and reference cycles fail before the command starts.
Values remain one environment value or argv element; the runner does not invoke
a shell or split interpolated values. `execution.setup` receives the same
resolved policy and contract environment values as `execution.command`.

For `run-manifest` and `show-isolation-plan`, repeat
`--isolation-read-path <path>` or `--isolation-write-path <path>` to append
host path grants to the root contract's filesystem policy. Relative paths are
resolved from the root contract package. Paths must exist unless
`--isolation-ignore-missing-paths` is supplied; that option skips absent paths
and does not suppress other path errors. CLI grants cannot expose declared
dataset files. These options do not alter nested contracts' own policies.

Language adapters do not impose a dependency directory or virtualenv layout.
Python adapter requirements use the selected Python interpreter environment;
Rust LLVM coverage tools come from the selected compiler toolchain, `PATH`, or
explicitly inherited tool paths. Adapter policies declare only the adapter
files and external inputs they need. Contract projects keep control of their
own dependency installation and import configuration.

### Permission denied (`EACCES`) under isolation

For a one-time diagnosis on Linux, use `strace` to record filesystem calls and
child-process startup. Install it with your system package manager if needed.
Run from the Open Contract root with the normal automatic backend selection:

```sh
mkdir -p .coverage/debug
strace -f -yy -s 256 -e trace=%file,%process \
  -o .coverage/debug/rust-nested.strace \
  make check-rust-nested-contracts OPEN_CONTRACT_ISOLATION=auto
grep -n -E 'EACCES|EPERM' .coverage/debug/rust-nested.strace
```

Replace the Make goal with the failing check. `-f` follows child processes;
`-yy` annotates file descriptors with paths. Inspect the denied syscall's path,
open flags, and nearby process calls to identify the required access. See the
[strace manual](https://man7.org/linux/man-pages/man1/strace.1.html) for options.

For example, the Rust adapter previously failed while starting `llvm-profdata`.
The trace showed `openat(..., "/dev/null", O_RDONLY...) = -1 EACCES`: opening
the child's stdin failed before the executable started. The Landlock runtime
policy declares `/dev/null` in `filesystem.read`. Bubblewrap supplies its
device directory with `--dev /dev`.

Declare contract-owned data access in the contract manifest and runtime/tool
access in the appropriate runtime manifest. Check ordinary filesystem permissions
as well: `EACCES` alone does not establish that Landlock caused the denial.
Rerun the same check without tracing after the correction. `strace` is an
optional debugging tool, not a runner dependency or part of normal execution.
