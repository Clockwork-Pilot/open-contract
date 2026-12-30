# Nested Rust contracts

`examples/rust` is the parent Open Contract and Cargo package. Its independent
child contract and Cargo package live directly in `examples/rust/child`. Each
owns its root-level dataset, test wrapper, and Rust command. Both commands call
`open-contract-language-rust::run_interface_dataset`; the runner executes each
contract's complete dataset batch and verifies the returned values and coverage.

From the `open-contract` directory, run the parent contract tree:

```sh
make check-rust-nested-contracts
```

The runner defaults to `auto` isolation. The root `make check-contracts` goal
uses the same automatic selection for runner-backed examples.

The datasets pin the observed 32-character fingerprints; code changes that
alter exercised lines will make the runner print the replacement values. Each
contract's `execution.command` runs one `cargo run` inside its own isolation
boundary. Cargo compiles that package when sources change, then runs the
contract command. The check requires `llvm-profdata` and `llvm-cov` matching the
compiler version; install them with `rustup component add llvm-tools-preview`
and make them available through `PATH`, or set `LLVM_PROFDATA` and `LLVM_COV`.
The Makefile passes a persistent work directory to the Rust runtime. Its
default is `$(HOME)/.cache/open-contract/rust-work`; override it with
`RUST_WORK_DIR=...` when invoking `make check-rust-nested-contracts`. Cargo's
cache, target, and profile files stay in that directory, outside the contract
manifests. Cargo builds and runs both contract commands through the Open
Contract runner. No adapter-local dependency directory is used.

Each package's `tests/contract_command.rs` reads the runner's batch request and
calls `tests/validator.rs` as the test wrapper. That wrapper calls the public
function in `src/implementation.rs`. Only `src/` is declared in
`implementation.sources`, so coverage measures the implementation and excludes
command and wrapper code. Dataset files stay at each package root. The root
parent and child compile independently inside their own contract invocations;
there is no extra workspace or root-only contract layer.
