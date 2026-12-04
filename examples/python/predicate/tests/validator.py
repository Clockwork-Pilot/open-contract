"""Dataset adapter and test wrapper; predicate implementation lives in src."""

from predicate import evaluate_predicate

def function_wrapper(interface_id, value, transform, _context):
    if interface_id != "evaluate":
        raise ValueError(f"unknown interface ID: {interface_id}")
    return transform(evaluate_predicate(value["predicate"], value["json"]))
