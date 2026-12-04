# Python predicate contract example

This example implements a predicate evaluator as a standalone Open Contract.
The dataset contains real predicate expressions and JSON values; it does not
exercise the bootstrap evaluator or rely on its implementation. The validator
and contract command live in `tests/` as test code. The public evaluator in
`src/predicate.py` is measured, and the dataset stays at the package root. The
Rust runner checks expected results, per-case fingerprints, and 100% dataset
line coverage for the declared Python sources.

Run it from the Open Contract root. The Rust runner invokes the Python adapter command declared in the manifest:

```sh
cargo run --manifest-path runner/rust/Cargo.toml -- run-manifest examples/python/predicate/open-contract.yaml --isolation auto
```

The coverage report is written to `.coverage/examples/python-predicate.json`.
