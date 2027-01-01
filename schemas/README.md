# Open Contracts schemas

`contract-manifest.v1.schema.json` defines the Open Contract v1 manifest.
`sandbox-policy.v1.schema.json` defines the shared runtime policy used by both
backend runtime YAML files and the policy referenced by a contract's existing
`language_adapter` field.
`isolation-plan.v1.schema.json` defines the report model emitted by
`show-isolation-plan`; JSON and plain-text renderers use the same model.

SandboxPolicy environment assignments contain exactly `name` and `value`.
Explicitly inherited host variables are listed separately in `environment.inherit`.
Adapter entrypoint configuration belongs in the adapter runtime policy, and the
runner validates the final entrypoint environment value at runtime.

The manifest may include an optional top-level `metadata` object for
consumer-owned JSON-compatible values. Open Contract preserves this data on
the parsed manifest and does not assign it execution semantics. Other unknown
top-level manifest fields remain invalid.

This directory contains schemas for two related, but distinct, documents:

- [`bundle.v1.schema.json`](bundle.v1.schema.json) describes a version 1
  Open Contracts bundle. A bundle contains either top-level `cases` or
  `targets`; targets can group cases and carry a `kind` and `config`. Cases
  can be single calls or sequences of `steps`. Bundle steps support fields
  such as `capture` and `description` in addition to inputs and assertions.
- [`dataset.v1.schema.json`](dataset.v1.schema.json) describes the version 1
  dataset document accepted by the runner's `run-manifest` path. It has a
  `version` and `cases`; each case is a call or a sequence of steps. Calls
  and steps select a declared callable with `interface_id`, keep their actual
  value in `input`, and support an `expected` value or `predicate`, an optional
  `fixture`, and an optional `coverage_fingerprint`. A sequence-level fixture
  initializes shared case state before its first step.

The bundle schema describes the Open Contracts bundle format. The dataset
schema describes the dataset shape the runner loads. They are not
interchangeable: for example, the runner dataset schema does not define bundle
`targets` or step `capture` fields. Both schemas represent `parallel` as a
boolean on an individual step; consecutive steps marked `true` may run
together.

## Per-dataset value schemas

Manifest `datasets` entries may remain path strings, or use a mapping to
associate that dataset with schemas for its user-defined values:

```yaml
datasets:
  - path: datasets/create.yaml
    schema: schemas/create.yaml
```

Schema references are package-relative paths (or declared directory aliases).
The Rust runner reads schemas with their datasets before isolation; they do not
need to be available to the isolated command. Each schema is one YAML
document with top-level `input` and/or `expected` definitions. The Rust runner
applies each definition to every matching value in standalone cases and
sequence steps. A missing `expected` is not validated; the dataset's normal
expected-or-predicate rule still applies. These schemas do not describe or
extend Open Contract's case, step, setup, predicate, parallel, or coverage
fields.

The compact value-schema dialect supports primitive type names (`string`,
`integer`, `number`, `boolean`, `null`) and mappings for objects and arrays.
Object mappings use `type: object`, optional `required`, and a `fields` mapping;
unknown fields are allowed unless `additional: false` is set. Array mappings
use `type: array` and an `items` schema. Any mapping may constrain values with
`enum`; strings support `min_length` and `max_length`, arrays support
`min_items` and `max_items`, and numbers support `minimum` and `maximum`.
Unsupported types, keywords, and malformed schema definitions fail before the
adapter runs. For example:

```yaml
input:
  type: object
  required: [name]
  fields:
    name: string
    tags: {type: array, items: string}
    age: {type: integer, minimum: 0}
expected:
  type: object
  required: [accepted]
  fields: {accepted: boolean}
```

The batch-execution bootstrap contract exercises the runner against
`dataset.v1.schema.json`. The runner compiles that shared schema at build time
and validates JSON and YAML datasets against it before deserializing them.
It then applies any per-dataset YAML value schemas before adapter execution.

## Callable public interface files

Manifests use `implementation.sources` for contract-local source directories
and may use `implementation.interface` for contract-local JSON interface
files. The runner recursively expands only the declared directories for
coverage and loads each declared interface file before isolation. Dataset
`interface_id` values select a declared function, class constructor, property,
or method when callable interface dispatch is used. Internal dataset-driven
contracts, such as the runner's bootstrap suites, may omit `interface` because
they do not use that dispatch model. See
[`public-interface.v1.schema.json`](public-interface.v1.schema.json) for the
supported function, class, parameter, and JSON-compatible type shapes.

`implementation.sources` contains only public production code under test.
Dataset validators, wrapper dispatch, command entrypoints, fixtures, and test
helpers live under the contract package's `tests/` directory. Dataset data
files stay at the package root. The current unreleased manifest, dataset, and
public-interface formats remain version 1; retain their version markers so a
later released format can introduce a distinct version if needed.
