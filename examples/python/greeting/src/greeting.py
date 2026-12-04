"""Public greeting function measured by the contract."""

from __future__ import annotations

def greet(value: dict[str, object]) -> dict[str, str]:
    name = value.get("name")
    if not isinstance(name, str):
        raise ValueError("name must be a string")
    return {"greeting": f"hello, {name}"}
