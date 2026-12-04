# Python contract example

This example uses the Python language adapter to pass a small dataset of real
inputs to a contract-owned greeting validator. The Rust runner checks both the
successful result and the validator's input error, and enforces the manifest's
100% dataset line coverage requirement.

The sibling [predicate example](../predicate/README.md) exercises a Python
predicate evaluator with a broader dataset.

Run the contract through the Rust runner:

```sh
cargo run --manifest-path runner/rust/Cargo.toml -- run-manifest examples/python/greeting/open-contract.yaml --isolation auto
```

Set `OPEN_CONTRACT_ISOLATION=landlock` or `OPEN_CONTRACT_ISOLATION=bwrap` to
select an available backend. The same setting is used by `make check-contracts`
from the repository root.

The validator and contract command live in `tests/` as test code. The public
greeting function lives in `src/greeting.py`, the only measured Python
implementation; the dataset stays at the package root. The command imports
`run_dataset` from Open Contract’s Python language adapter; it does not parse
the manifest or run a dataset itself.
