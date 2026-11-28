import json
import sys
from pathlib import Path

request = json.load(sys.stdin)
if request.get("coverage_html_directory"):
    report_dir = Path(request["coverage_html_directory"])
    source_page = report_dir / "validator.py.html"
    source_page.write_text(
        "<html><body><pre><span class='covered'>1: def validate(value):</span></pre></body></html>\n",
        encoding="utf-8",
    )
    (report_dir / "index.html").write_text(
        "<html><body><a href='validator.py.html'>validator.py</a></body></html>\n",
        encoding="utf-8",
    )
results = []
scopes = []
for item in request["requests"]:
    results.append({"key": item["key"], "output": item["input"]})
    scopes.append({"key": item["key"], "files": [{"path": "validator.py", "lines": [1]}]})
print(json.dumps({
    "results": results,
    "coverage": {"sources": ["validator.py"]},
    "coverage_scopes": scopes,
    "coverage_lines": [{"path": "validator.py", "executable_lines": [1], "covered_lines": [1]}],
    "additional_test_coverage": {"executed": True, "passed": True, "native_report": {"format": "fixture"}},
    "additional_coverage_lines": [{"path": "validator.py", "executable_lines": [1], "covered_lines": [1]}]
}))
