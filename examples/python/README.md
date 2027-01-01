# Python Open Contract examples

This directory contains two Open Contract packages with Python test wrappers.
Both are executed by the Rust Open Contract runner. Each package keeps its
`contract_command.py` and interface-ID validator in `tests/`, and dataset files
stay at the package root. Both examples use a `src/` layout for implementation
code; the greeting package metadata maps `src/` to its import package name.

- [`greeting`](greeting/README.md) imports the sibling
  [`greeting-support`](greeting-support/README.md) package through ordinary
  editable package installs with `uv` and declares it in `nested_contracts`.
- [`predicate`](predicate/README.md) exercises a predicate evaluator with a
  472-case dataset.

Run both examples from the Open Contract root:

```sh
make check-python-adapter-examples
```
