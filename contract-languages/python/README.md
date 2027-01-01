# Python contract-language support

This package provides the Python batch interface used by a contract-owned
entrypoint. It is not a contract runner: it does not parse manifests, create
isolation, compare expected values, or evaluate predicates.

A contract command imports `run_dataset`, supplies a loader for its own
`validate(input, context)` function, and returns the resulting JSON object to
the Rust runner. Context contains `case_id`, optional `step_id`, optional
`setup`, and `parallel`. `run_dataset` preserves each request key, captures
validator errors as results, and reports Python coverage. Adjacent
`parallel: true` steps in one case run concurrently and share a coverage scope.
Rust verifies expected values and predicates after commands finish.

```python
import json
import os
import sys
from importlib.util import module_from_spec, spec_from_file_location

entrypoint = os.environ["OPEN_CONTRACT_LANGUAGE_ENTRYPOINT"]
spec = spec_from_file_location("open_contract_language.batch_adapter", entrypoint)
if spec is None or spec.loader is None:
    raise RuntimeError("cannot load language adapter entrypoint")
adapter = module_from_spec(spec)
sys.modules[spec.name] = adapter
spec.loader.exec_module(adapter)
run_dataset = adapter.run_dataset


def load_validator():
    from validator import validate
    return validate


request = json.load(sys.stdin)
print(json.dumps(run_dataset(request, validator_loader=load_validator)))
```

The contract manifest points `language_adapter` to the adapter's `runtime.yaml`.
That file uses the shared `SandboxPolicy` schema to declare package files and
environment assignments. It sets `OPEN_CONTRACT_LANGUAGE_ENTRYPOINT` with an
ordinary `name`/`value` assignment and includes that file in `filesystem.read`.
The variable belongs in the adapter runtime, not the contract manifest. The
runner checks its final value at runtime against the adapter's declared read
resources. Adapter runtime files do not need duplicate entries in the contract's
filesystem policy.

Run the interface tests with `make -C contract-languages/python test` from the
`open-contract` directory. They test the adapter protocol and are separate
from contract dataset coverage.

Install the adapter requirements into the Python environment selected for the
adapter command with
`make -C contract-languages/python install-dependencies PYTHON=python3`.
`PYTHON` selects an interpreter; this target does not create or require a
virtualenv and does not choose a dependency directory. The adapter runtime
policy exposes the adapter source only and does not add a directory to
`PYTHONPATH`. Contracts retain control over their own dependency installation
and module search configuration.

For declared Python sources, the adapter provides line, statement, and branch
arc entities with line locations from coverage.py. coverage.py does not provide
per-entity hit counts through this adapter, so those counts are reported as
unavailable. Function, region, and instantiation entities are not provided.
When the adapter request includes `coverage_html_directory`, this adapter asks
coverage.py to write its native HTML report there. The runner supplies this
directory in the existing adapter invocation; coverage collection is not
repeated for HTML generation.
