# JavaScript contract-language support

JavaScript-specific evaluator and coverage fixtures belong under
`tests/fixtures/` with this adapter's tests. Language-neutral batch examples
belong to the batch execution contract under
`runner/bootstrap-contracts/batch-execution/examples/`.

This package provides an importable batch interface for a contract-owned
JavaScript entrypoint. It is not a runner: it does not parse manifests, create
isolation, compare expected values, or evaluate predicates.

A contract command imports `runDataset`, supplies a loader for its own
`validate(input, context)` function, and returns the resulting JSON object to
the Rust runner. Context contains `case_id`, optional `step_id`, optional
`setup`, and `parallel`. The adapter processes calls in order and runs adjacent
`parallel: true` steps in a case concurrently. It returns one keyed result per
request and reports JavaScript coverage. Rust verifies expected values and
predicates after the command exits.

Setup IDs are passed through as metadata for contract-owned validator setup.
The adapter does not interpret the ID or alter the call input. Every step in a
parallel group receives the same group coverage scope.

```js
import { pathToFileURL } from 'node:url';

const entrypoint = process.env.OPEN_CONTRACT_LANGUAGE_ENTRYPOINT;
if (!entrypoint) throw new Error('OPEN_CONTRACT_LANGUAGE_ENTRYPOINT is required');
const { runDataset } = await import(pathToFileURL(entrypoint).href);
let input = '';
for await (const chunk of process.stdin) input += chunk;
const request = JSON.parse(input);
const report = await runDataset(request, () => import('./validator.mjs'));
process.stdout.write(JSON.stringify(report));
```

The contract manifest points `language_adapter` to the adapter's `runtime.yaml`.
That file uses the shared `SandboxPolicy` schema to declare package files and
environment assignments. It sets `OPEN_CONTRACT_LANGUAGE_ENTRYPOINT` with an
ordinary `name`/`value` assignment and includes that file in `filesystem.read`.
The variable belongs in the adapter runtime, not the contract manifest. The
runner checks its final value at runtime against the adapter's declared read
resources. Adapter runtime files do not need duplicate entries in the contract's
filesystem policy.

Run the interface tests with `make -C contract-languages/javascript test` from
the `open-contract` directory. They exercise the importable adapter protocol
and do not contribute to contract dataset coverage.

For declared JavaScript sources, the adapter provides line, statement, function,
and branch entities with locations and hit counts from its V8/Istanbul coverage
data. Its `coverage_profile` identifies the Node.js and V8 versions that
produced the normalized data. If the request includes `coverage_html_directory`,
the adapter converts the already-collected V8 profiles to Istanbul coverage and writes Istanbul's
conventional HTML index and annotated source pages there. This does not rerun
validators. The output directory is an optional language-neutral adapter
protocol field; adapters that support HTML own their native report format.

Run the end-to-end contract example with `make check-javascript-example` from
the `open-contract` directory. It installs the JavaScript adapter dependencies,
then runs a complete contract manifest through the Rust runner.
