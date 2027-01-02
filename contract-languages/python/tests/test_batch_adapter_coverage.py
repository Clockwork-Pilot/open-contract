import json
import os
import re
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace

from open_contract_language.batch_adapter import run_dataset


LANGUAGE_PACKAGE = Path(__file__).parents[1] / "src"


def test_interface_wrappers_keep_inputs_state_fixtures_transforms_and_parallel_scopes(tmp_path, monkeypatch):
    (tmp_path / "implementation.py").write_text(
        "def left(value):\n    return {'left': value['value'] + 1}\n"
        "def right(value):\n    return {'right': value['value'] * 2}\n",
        encoding="utf-8",
    )
    monkeypatch.chdir(tmp_path)
    fixture_calls = []
    inputs = [{"value": 4}, {"value": 5}]
    entrypoint = SimpleNamespace()
    entrypoint.transform = lambda value: {"transformed": value}

    def run_fixture(name, context):
        fixture_calls.append(name)
        context["state"]["seed"] = context["state"].get("seed", 0) + 10

    def function_wrapper(interface_id, value, transform, context):
        assert value is inputs[0] if interface_id == "left" else value is inputs[1]
        import implementation
        result = implementation.left(value) if interface_id == "left" else implementation.right(value)
        return transform(result)

    entrypoint.run_fixture = run_fixture
    entrypoint.function_wrapper = function_wrapper
    report = run_dataset(
        {
            "package": ".",
            "coverage_sources": ["implementation.py"],
            "requests": [
                {"key": {"dataset_id": "0", "case_id": "parallel", "step_id": "left"}, "interface_id": "left", "input": inputs[0], "case_fixture": "seed", "parallel": True},
                {"key": {"dataset_id": "0", "case_id": "parallel", "step_id": "right"}, "interface_id": "right", "input": inputs[1], "parallel": True},
            ],
        },
        validator_loader=lambda: entrypoint,
    )
    assert report["coverage_profile"].startswith(
        f"python-{sys.version_info.major}.{sys.version_info.minor}/coverage.py-"
    )
    assert fixture_calls == ["seed"]
    assert [item["output"] for item in report["results"]] == [
        {"transformed": {"left": 5}}, {"transformed": {"right": 10}}
    ]
    assert len(report["coverage_scopes"]) == 2
    if report["coverage_scopes"][0]["files"] and report["coverage_scopes"][1]["files"]:
        left_lines = set(report["coverage_scopes"][0]["files"][0]["lines"])
        right_lines = set(report["coverage_scopes"][1]["files"][0]["lines"])
        assert left_lines != right_lines


def test_coverage_lines_are_normalized_and_subset_of_executable_lines(tmp_path):
    (tmp_path / "helper.py").write_text(
        "def answer(value):\n"
        "    return {'ok': value}\n",
        encoding="utf-8",
    )
    (tmp_path / "validator.py").write_text(
        "from helper import answer\n"
        "def validate(value, context):\n"
        "    if value:\n"
        "        return answer(value)\n"
        "    return {'ok': False}\n",
        encoding="utf-8",
    )
    entrypoint = tmp_path / "contract_entry.py"
    html_directory = tmp_path / "html"
    html_directory.mkdir()
    entrypoint.write_text(
        "import json, sys\n"
        f"sys.path.insert(0, {str(LANGUAGE_PACKAGE)!r})\n"
        "from open_contract_language.batch_adapter import run_dataset\n"
        "def load_validator():\n"
        "    from validator import validate\n"
        "    return validate\n"
        "print(json.dumps(run_dataset(json.load(sys.stdin), validator_loader=load_validator)))\n",
        encoding="utf-8",
    )
    request = {
        "package": ".",
        "coverage_sources": ["validator.py"],
        "coverage_html_directory": str(html_directory),
        "requests": [
            {"key": {"case_id": "yes", "step_id": None}, "input": True},
            {"key": {"case_id": "no", "step_id": None}, "input": False},
        ],
    }
    result = subprocess.run(
        [sys.executable, str(entrypoint)],
        input=json.dumps(request),
        text=True,
        capture_output=True,
        cwd=tmp_path,
        env={**os.environ, "PYTHONDONTWRITEBYTECODE": "1"},
        check=False,
    )

    assert result.returncode == 0, result.stderr
    report = json.loads(result.stdout)
    assert len(report["coverage_lines"]) == 1
    assert report["coverage"]["sources"] == ["validator.py"]
    assert list(report["coverage"]["files"]) == ["validator.py"]
    source = report["coverage_lines"][0]
    assert source["path"] == "validator.py"
    assert source["executable_lines"] == sorted(set(source["executable_lines"]))
    assert source["covered_lines"] == sorted(set(source["covered_lines"]))
    assert set(source["covered_lines"]) <= set(source["executable_lines"])
    assert source["covered_lines"]
    assert report["coverage_metrics"]["line"]["covered"] == len(source["covered_lines"])
    assert report["coverage_metrics"]["statement"]["total"] > 0
    assert report["coverage_metrics"]["statement"]["covered"] == report["coverage_metrics"]["statement"]["total"]
    assert report["coverage_metrics"]["branch"]["total"] > 0
    assert report["coverage_metrics"]["branch"]["covered"] == report["coverage_metrics"]["branch"]["total"]
    assert "function" not in report["coverage_metrics"]
    assert any(entity["metric"] == "branch" and entity["status"] == "covered"
               for entity in report["coverage_entities"])
    assert all(entity["count"] is None for entity in report["coverage_entities"])
    assert report["coverage_html_seconds"] >= 0
    index = (html_directory / "index.html").read_text(encoding="utf-8")
    source_pages = re.findall(r'href="([^"]*validator[^\"]*\.html)"', index)
    assert source_pages, "coverage.py index should link to annotated source pages"
    source = (html_directory / source_pages[0]).read_text(encoding="utf-8")
    assert ">validate</span>" in source
    assert '<p class="run">' in source
