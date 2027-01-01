# Python contract example

This example uses the Python language adapter to pass a small dataset of real
inputs to a contract-owned greeting validator. The Rust runner checks both the
successful result and the validator's input error, and enforces the manifest's
100% dataset line coverage requirement. It declares the sibling [greeting
support contract](../greeting-support/README.md), whose implementation is
imported as the `greeting_support` Python package.


The sibling [predicate example](../predicate/README.md) exercises a Python
predicate evaluator with a broader dataset.

Run the contract through the Rust runner:

```sh
cargo run --manifest-path runner/rust/Cargo.toml -- run-manifest examples/python/greeting/open-contract.yaml --isolation auto
```

The runner defaults to `auto` isolation. The same automatic selection is used
by `make check-contracts` from the repository root.

The validator and contract command live in `tests/` as test code. The public
greeting implementation lives in `src/` and is installed under the package name
`greeting_contract`; the sibling contract similarly maps its `src/` directory
to `greeting_support`. Each package has `pyproject.toml` metadata. The parent
manifest's `execution.setup` installs both packages with `uv pip install
--python python3 --editable . --editable ../greeting-support` into the selected
Python interpreter. The runner completes this setup before executing the parent
and sibling, so each contract's command reuses the same install. Imports resolve
to the original source files. Python source edits are visible to the next
command without copying the package; setup rereads package metadata on each root
check. Production can use the same package setup and imports. The command
imports `run_dataset` from Open Contract's Python language adapter; it does not
parse the manifest or run a dataset itself.
