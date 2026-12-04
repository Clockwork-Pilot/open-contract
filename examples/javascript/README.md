# JavaScript contract example

This small contract runs two real inputs through the JavaScript language
adapter: a greeting result and a validation error. Open Contract's Rust runner
loads the manifest, invokes the contract command, checks the results and
enforces dataset coverage.

Run it from the Open Contract root with:

```sh
make check-javascript-example
```

Set `OPEN_CONTRACT_ISOLATION=landlock` (or `bwrap`, `tempdir`, or `none`) to
select the runner mode. The setting also applies to the other runner-backed
examples when running `make check-contracts`.

The example's `tests/` directory contains the validator and command harness.
The greeting implementation is `src/greeting.mjs`, the only measured JavaScript
source; the dataset stays at the package root. The goal installs the adapter's
locked npm dependencies before running the contract. The report is written
under `.coverage/examples/`.
