# Python Open Contract examples

This directory contains two Open Contract packages with Python test wrappers.
Both are executed by the Rust Open Contract runner. Each package keeps its
`contract_command.py` and interface-ID validator in `tests/`; `src/` contains
only public code measured as the implementation, and dataset files stay at the
package root.

- [`greeting`](greeting/README.md) is a small validator example.
- [`predicate`](predicate/README.md) exercises a predicate evaluator with a
  472-case dataset.

Run both examples from the Open Contract root:

```sh
make check-python-adapter-examples
```
