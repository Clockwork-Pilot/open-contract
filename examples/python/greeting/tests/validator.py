"""Dataset adapter and test wrapper; deliberately outside implementation sources."""

from greeting_contract import greet

def function_wrapper(interface_id, value, transform, _context):
    if interface_id != "greet":
        raise ValueError(f"unknown interface ID: {interface_id}")
    return transform(greet(value))
