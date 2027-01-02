# Open Contract

Open Contract provides a generic runner and isolation for portable contracts.
Each contract package has a manifest listing its dataset, validator, and other
contract files. This repository may contain Open Contract's own contracts, but
not consumer-specific contracts.

Treat the manifest, schemas, runner behavior, and consumer examples as the
Open Contract product surface. Bootstrap contracts are internal tests of the
implementation; their package layout is not a template or requirement for
consumer Open Contract packages.

## Goals

- Keep contract data versioned, portable, and language-neutral.
- Allow a contract to include or reference nested contracts.
- Let parent contracts declare nested-contract invocations as data; use manifests
  to identify contract files rather than shell commands.
- Run every nested contract as its own invocation with its own isolation
  boundary. A parent may read only a nested contract's declared implementation
  sources and interface files; child manifests, datasets, tests, and setup
  files remain runner-only or child-only inputs.
- Keep runners consistent across supported languages.
- Open Contract provides isolation and language-adapter interfaces. Contract
  code implements its validators or evaluators in its chosen language.
- Keep execution and verification separate. Inside isolation, contract logic
  receives input and produces output or artifacts. Open Contract checks those
  outputs outside isolation with the Open Contract verifier. Predicate
  evaluation belongs to Open Contract, not to contract languages or individual
  validator runtimes. Do not assume contracts are network services or require
  a network-style protocol.
- Keep the Rust core in four layers: manifest planning, isolation, batch
  execution, and output verification. Each contract invocation gets a fresh
  isolation boundary and its declared command receives that contract's
  complete batch. Verify outputs and evaluate predicates after the batch
  returns, outside isolation.
- Let a contract identify its language adapter with one explicit
  `language_adapter` path to the adapter's `runtime.yaml`. The runner loads only
  that file; it does not map language names to packages. Adapter runtime files
  and environment come from that manifest, not duplicated contract
  `filesystem.read` entries. Keep contract-owned resources in the contract's
  filesystem policy.
- A language support package is an importable interface used by the
  contract-owned command. It iterates the supplied batch and invokes the
  contract validator, returning raw outputs/errors and coverage data. It does
  not parse manifests, isolate processes, compare expected values, or evaluate
  predicates. Rust treats each command as opaque and performs verification
  after all batch commands finish.
- Isolate each contract to its implementation source and runner resources. The
  Rust runner reads declared datasets and value schemas before isolation and
  sends all cases to the adapter command as JSON on stdin. Dataset files are
  never readable or writable by the isolated command: strip exact dataset-file
  grants and reject broader read/write paths that include a dataset.
- Define the contract implementation as the public production code whose
  behavior the datasets exercise. `implementation.sources` names only
  contract-local directories containing that code (for example, `src/`); it
  must not include dataset validators, test wrappers, `function_wrapper`
  dispatch, command entrypoints, fixtures, or other test-harness code. Keep all
  test-related code in the contract package's `tests/` directory, including
  validators and the command that drives dataset execution. Wrappers in
  `tests/` dispatch interface IDs to public functions in the implementation.
  Keep dataset data files at the contract package root, outside `tests/` and
  outside `implementation.sources`; datasets are contract inputs owned and
  read by the runner, not implementation or test-harness files.
  Declare those root-level dataset files in the manifest's `datasets` list.
- Declare `implementation.interface` as one or more contract-local JSON
  interface schema files. Resolve no source or interface path above the
  contract package. The manifest planner recursively expands each source
  directory in sorted order before sending the source allowlist to adapters, so
  adding a public implementation file below that directory cannot silently
  omit it from coverage. Reject symlinks in declared directories, their
  contents, and interface files.
- Keep manifests isolation-backend agnostic: describe logical read and write
  paths, while the runner selects the backend at runtime and maps those paths to
  fresh per-check locations.
- Contract file paths are package-relative. Each execution stages or mounts the
  contract at a fresh randomized root, so contracts must not rely on stable
  absolute paths.
- Consumer Open Contract datasets have a version and one root `cases` list.
  Each case is either one call (`id`, `interface_id`, `input`, `expected`,
  optional sibling `predicate`, optional `fixture`, and
  `coverage_fingerprint`) or an ordered `steps` list containing those call
  fields. `interface_id` selects a public function, constructor, property, or
  method declared in the manifest's interface files. `input` is passed
  unchanged to the language adapter's function wrapper. A call fixture runs
  before its call; a sequence fixture runs once before the first step, and
  step fixtures run before their own calls. Adapters isolate state by dataset
  and case, share it across sequence steps, and dispose it after the case.
  Fixtures must not replace or change dataset input or fabricate results.
  Adjacent steps marked `parallel: true` form a concurrent group; other steps
  execute in order. The Rust adapter serializes those groups only in its
  coverage-instrumented fingerprint-collection path to capture a separate
  counter snapshot per call; ordinary execution and fingerprint-disabled
  coverage keep the calls concurrent. There is no sequence-level input, expected result,
  predicate, or fingerprint. The runner checks each call's returned result
  against its sibling `expected` and optional `predicate`.
- Organize consumer datasets to help readers understand the contract's behavior:
  keep one dataset when it is clear enough, and split a larger set when focused
  groups such as normal use, meaningful boundaries, or failures provide a useful
  view. Use clear names and representative cases. Descriptions and semantic
  categories remain optional; do not add schema requirements to police whether a
  grouping is meaningful. Dataset grouping is for readers and maintenance, not
  selective execution: all declared datasets run together, their coverage is
  unioned before the shared manifest threshold is enforced, and case fingerprints
  remain independent.
- Keep the runner generic; consumer projects provide their own contracts and
  project-specific dependencies.
- Keep bootstrap predicate contracts as the dataset predicate semantics and
  conformance source, not as a runtime dependency of contract execution. Rust
  implementations may reuse their evaluator as a separately tested component.
- Treat the Rust core's prerequisite contracts as bootstrap contracts under
  `runner/bootstrap-contracts`: one each for manifest parsing and planning, filesystem
  isolation, batch dataset and step execution with coverage collection, and
  post-batch expected-output and predicate verification. Use these to exercise
  the corresponding Rust layers as the core develops.
- Treat dataset execution as the primary coverage source. Run the full contract
  dataset first and report its covered files and line numbers separately from
  any supplemental test coverage.
- Apply that dataset-first model to every Rust bootstrap package, including
  shared dependencies such as `dataset-harness` and `manifest`. Each package
  owns a JSON or YAML dataset that passes real inputs to its public API, and
  its Makefile check runs the package-scoped dataset coverage checker. Require
  100% dataset function, instantiation, line, and region coverage and an exact
  32-character lowercase hexadecimal fingerprint on every case. Unit-test
  coverage cannot make up for a dataset gap. Keep raw LLVM profiles and other
  generated coverage artifacts under the Open Contract root `.coverage/`,
  never inside a bootstrap package.
- For bootstrap datasets that support the `setup` marker, it is the only
  dataset-level harness control: `setup: true` and the case ID select setup
  that runs before the public call. Setup must not replace that call, invent a
  result, or call implementation internals to claim dataset coverage. Keep
  bootstrap setup controls outside `input`; do not add harness-only
  operations or placeholder inputs.
- When developing a contract toward 100% coverage, run its dataset with the
  coverage report, inspect uncovered files and lines, and map each gap to a
  behavior. If LLVM reports missing lines but its LCOV file has no line entries,
  inspect the zero-count region locations (line and column) to find uncovered
  expressions within partially covered lines. Group gaps by behavior and use
  package-scoped coverage while iterating; add meaningful dataset cases that
  exercise related paths and fix implementation defects those cases expose.
  Do not add cases solely to touch
  lines, and measure contract implementation files rather than dataset harness
  code. Once a contract reports a coverage failure, focus on that contract:
  inspect its uncovered files and lines, make the smallest meaningful dataset
  or implementation change, and rerun only that contract while iterating. Do
  not rerun contracts that already pass or the full suite until the focused
  coverage gate passes. Then confirm the repaired contract's report reaches
  100% for its implementation before moving on.
- Ordinary unit tests never contribute to dataset coverage or fingerprints. A
  contract may use them for internal helper behavior that the public interface
  cannot expose. Keep their setup and calls in the unit-test path; do not invoke
  unit-test helpers from a dataset validator to add implementation lines to a
  case fingerprint. Report unit-test coverage separately from dataset coverage.
  Every supplemental or mock test must document why a public dataset call
  cannot exercise it and identify the exact behavior or branches it checks.
- Rust runtime code must return actionable errors instead of panicking. Do not
  use `assert!`, `panic!`, `unwrap`, `expect`, `todo!`, `unimplemented!`, or
  `unreachable!` in production paths; use `Result`, `?`, and explicit error
  messages. Assertions and panic-prone helpers may appear in test-only code,
  which is never counted as contract coverage. Enforce this with the Rust
  runtime safety check, and include dataset cases for expected
  validator errors so the runner proves they are reported as results rather
  than crashing the contract run.
- Require adapters to report normalized per-file executable and covered lines
  for dataset execution, while preserving native reports as optional debug data.
  Keep explicit supplemental-test results and line coverage in a separate report.
- Keep dataset inputs and expected results independent of runtime coverage
  profiles. Runtime-specific covered-line baselines live in a profile sidecar
  under `.coverage`, keyed by contract, dataset, case, and step IDs. The legacy
  nonzero 32-character lowercase hexadecimal `coverage_fingerprint` remains
  valid for the default profile and compatibility with older datasets. After a
  run, inspect covered files and lines, the selected profile, the baseline
  match, and any added or removed lines in the runner output or
  `--coverage-report`. A mismatch fails that call. Review covered lines before
  running `--update-fingerprints`; updates write sidecars and never rewrite
  datasets. In the Rust adapter's fingerprint-enabled coverage path,
  parallel-marked steps execute serially and each receives its own call scope.
  Without fingerprint collection, the Rust adapter executes them concurrently
  and has no per-call fingerprint scope.
- Treat fingerprints as a dataset coverage duplication metric: repeated
  fingerprints mean cases reveal the same covered paths and lines, so review
  whether those cases are redundant and can be deduplicated. A match alone
  does not prove the inputs or assertions are interchangeable; retain cases
  that cover distinct behavior.
- Implement predicate semantics in the Rust predicate contract and run its
  shared predicate dataset against that Rust implementation.
- Dogfood Open Contract when its Rust core can run and verify a repository
  contract through the same manifest, isolation, and verification path offered
  to consumers. Keep only the minimal bootstrap needed to reach that point.
- Collect nested-contract code coverage for each child invocation and include
  each contract's results and coverage in the root report.

## Isolation

- Declare runtime access in versioned YAML at its owning layer. Shared OS
  resources belong in the single `runner/isolation-runtime.yaml` policy;
  adapter tools, libraries, and dependencies belong in the adapter's
  `runtime.yaml`; contract data, executable files, and writable output paths
  belong in that contract's manifest filesystem policy.
- Do not impose an adapter-local `.deps/` directory or require a virtualenv.
  Use the interpreter or toolchain environment selected by the user, and make
  any required external environment values explicit with `environment.inherit`.
  Adapter runtime policies declare adapter-owned files and only the external
  paths needed by those tools; contract dependency layouts remain contract-owned.
  Do not expose an entire host toolchain to supply a few adapter tools.
- Do not generate runtime permission manifests in shell scripts or Make recipes,
  or hide additional access grants in command wrappers. Use the shared default
  isolation runtime together with each contract's declared filesystem policy.
  An explicit `--isolation-runtime` override must point to a maintained,
  reviewable YAML configuration; it replaces
  the backend default, rather than extending it. Troubleshooting fixes must be
  applied to the owning runtime declaration and checked using normal invocation.

- **Bubblewrap** provides a restricted filesystem view and namespace isolation.
  Keep mounts limited to the contract and required runtime resources.
- **Landlock** limits filesystem access to allowed paths. It does not hide paths
  or restrict network access, so it is filesystem control rather than a complete
  sandbox.

Report isolation failures clearly and describe each mechanism's limits.
