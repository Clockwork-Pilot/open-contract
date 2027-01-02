# Rust contract-language adapter

This crate is linked into a contract-owned Rust executable. It provides
`run_dataset`, which invokes the contract validator once for each flattened
request and returns keyed outputs or errors. The callback receives the real
input and a context object with `case_id`, optional `step_id`, optional `setup`
fixture ID, and `parallel`. Adjacent parallel steps normally run concurrently.
In a coverage-instrumented build with fingerprint collection enabled, the Rust
adapter runs those groups sequentially so each call gets a separate LLVM
counter snapshot. With fingerprint collection disabled, groups remain
concurrent. The adapter does not evaluate expected values or predicates.

With Rust coverage instrumentation and fingerprint collection enabled, the
adapter resets and snapshots LLVM counters around each call, then uses
`llvm-profdata` and `llvm-cov` to return per-call line scopes, aggregate
executable and covered lines, and the native LLVM export. Profile merges and
exports run in parallel with up to four workers by default;
`OPEN_CONTRACT_COVERAGE_WORKERS` sets a positive worker limit. Results retain
request order. The aggregate profile is still exported once after the per-call
reports are collected. The crate exposes the `OCOVCASE` raw-profile bundle
format used by Rust dataset fingerprint tooling. The Rust runner hashes the
returned case scopes against manifest fingerprints.
Its `coverage_profile` identifies the LLVM tool versions used to normalize the
coverage data, so baselines from incompatible LLVM toolchains remain separate.

The adapter also normalizes supported entity data from the LLVM export: line,
function, and region locations with hit counts. Branch and individual
instantiation locations are not available in this adapter's export and are not
synthesized. When the adapter request includes `coverage_html_directory`, this
adapter uses `llvm-cov show --format=html` to write its native annotated source
report there, using the aggregate profile already collected for normalized
coverage.

Build the contract executable with the same compiler instrumentation flags
used by the bootstrap coverage checker:

```sh
RUSTFLAGS="-Cinstrument-coverage --cfg=coverage --check-cfg=cfg(coverage)" cargo build
```

Install the LLVM tools matching the compiler:

```sh
rustup component add llvm-tools-preview
```

The adapter resolves matching `llvm-profdata` and `llvm-cov` tools from `PATH`,
or from explicitly inherited `LLVM_PROFDATA` and `LLVM_COV` values. It does not
copy toolchain files into an adapter-local dependency directory. The selected
Open Contract runtime must make the chosen toolchain readable. Its static
runtime policy inherits `OPEN_CONTRACT_WORKDIR`, places Cargo's home and target
directory there, and writes LLVM profiles there. The caller supplies that
directory; the runtime grants it as writable. No package-local build directory
is required in the contract manifest.

The runtime policy sets `OPEN_CONTRACT_LANGUAGE_ENTRYPOINT` to `src/lib.rs` so
the runner can validate the selected adapter's declared readable resource. The
contract's executable is still selected by its own `execution.command`.

When used outside the runner, the adapter also accepts `LLVM_PROFDATA` and
`LLVM_COV`, falling back to tools on `PATH`. They must match the compiler's LLVM
version. Set `OPEN_CONTRACT_WORKDIR` to an existing writable directory for
Cargo output and short-lived profiles.

The contract-owned command reads the request from stdin and writes one adapter
JSON object to stdout. A minimal entrypoint looks like this:

```rust
use open_contract_language_rust::run_dataset;
use serde_json::{json, Value};
use std::io::{self, Read};

fn validate(input: &Value, _context: &Value) -> Result<Value, String> {
    Ok(json!({"accepted": input["value"].is_number()}))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text)?;
    let request: Value = serde_json::from_str(&text)?;
    let report = run_dataset(&request, validate)
        .map_err(io::Error::other)?;
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
```

See [`examples/rust`](../../examples/rust/README.md) for parent and child Rust
contracts using the adapter.

Run the adapter protocol tests from the `open-contract` directory with:

```sh
make check-rust-language-adapter
```
