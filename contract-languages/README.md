# Contract language adapters

Language adapters receive flattened calls and declared interface schemas from
the Rust runner. They invoke a caller-provided `function_wrapper` with the
selected `interface_id`, unchanged `input`, a result transform, and call-local
context. Context contains dataset/case/step identity, fixture IDs, the
`parallel` marker, and state isolated to that dataset case. Adapters execute
unmarked calls and steps in order;
adjacent `parallel: true` steps in one case form a concurrent group. They
return one raw output or error per request, keyed by case and step, plus native
coverage, normalized `coverage_lines`, and adapter-reported `coverage_entities`.
Adapters identify the active runtime and coverage collector with an opaque
`coverage_profile` string. The runner uses that value only to select a matching
per-case baseline; it does not interpret language or tool names. Adapters should
change the profile when runtime or collector versions can change normalized
coverage results.
Entities carry a relative source path, metric, status, and the location/count
precision supported by that adapter. The runner validates these payloads against
`schemas/adapter-coverage.v1.schema.json` before calculating thresholds.
Per-request `coverage_scopes` currently carry only covered source paths and
line numbers. Branch and other detailed entities are aggregate adapter data;
the protocol does not attach branch/edge entities to a case or step, so the
runner cannot identify which individual case covered a branch.
Fixtures run before their associated call; a sequence fixture runs once before
its first step. An optional caller transform defaults to identity. Adapters do
not replace public calls with harness operations. The Rust runner checks each result
against that call's sibling `expected` and optional `predicate` after execution.

The runner may set `coverage_fingerprints` to `false` in the batch request for
diagnostic runs. Adapters then omit per-call `coverage_scopes`, while still
returning aggregate `coverage` and `coverage_lines`; the runner keeps aggregate
coverage-threshold checks active. If the field is absent or `true`, adapters
collect per-call scopes as usual.

Available adapters:

- [`javascript`](javascript/README.md)
- [`python`](python/README.md)
- [`rust`](rust/README.md)

For JavaScript contracts, the adapter can be installed as a package dependency
in the contract's own package. The contract's setup installs the dependency,
its `language_adapter` field points to the installed package's `runtime.yaml`,
and its filesystem policy grants the isolated command read access to that
dependency tree. The adapter `SandboxPolicy` declares the adapter module with a
normal `OPEN_CONTRACT_LANGUAGE_ENTRYPOINT` name/value assignment and grants its
package files. The runner checks the final entrypoint value at runtime against
those declared resources. npm dependencies resolve from the installed package
through the contract's `node_modules`. See the
[JavaScript example](../examples/javascript/README.md) for the complete setup.

`run-manifest --coverage-html <directory>` passes each coverage-capable adapter
a `coverage_html_directory` in its existing request. Adapters write their
language tool's conventional report, including its own source-linked pages;
the Rust runner does not render or parse native HTML. Normalized coverage data
and threshold behavior remain unchanged. A future adapter can support HTML by
honoring this language-neutral request field without adding a runner renderer.

Run every language adapter check and end-to-end example with
`make check-language-contract-examples` from the Open Contract root. These
examples all use the Rust runner; Python and JavaScript provide validator
adapters. The Python packages are in [`examples/python`](../examples/python),
the JavaScript example is in [`examples/javascript`](../examples/javascript),
and nested Rust contracts are in [`examples/rust`](../examples/rust).
