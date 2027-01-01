"""Contract-owned command for the nested greeting support package."""

from __future__ import annotations

import importlib.util
import json
import os
import sys
from pathlib import Path


def load_validator():
    package_root = Path(__file__).resolve().parent.parent
    spec = importlib.util.spec_from_file_location(
        "greeting_support_contract_validator", package_root / "tests/validator.py"
    )
    if spec is None or spec.loader is None:
        raise RuntimeError("cannot load nested contract validator")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main() -> int:
    try:
        request = json.load(sys.stdin)
        adapter_entrypoint = os.environ.get("OPEN_CONTRACT_LANGUAGE_ENTRYPOINT")
        if not adapter_entrypoint:
            raise RuntimeError("OPEN_CONTRACT_LANGUAGE_ENTRYPOINT is required")
        spec = importlib.util.spec_from_file_location(
            "open_contract_language.batch_adapter", Path(adapter_entrypoint)
        )
        if spec is None or spec.loader is None:
            raise RuntimeError("cannot load language adapter entrypoint")
        module = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = module
        spec.loader.exec_module(module)
        report = module.run_dataset(request, validator_loader=load_validator)
        print(json.dumps(report, ensure_ascii=False))
        return 2 if report.get("error") else 0
    except Exception as error:
        print(json.dumps({
            "results": [],
            "coverage": None,
            "error": f"{type(error).__name__}: {error}",
        }))
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
