"""Dataset adapter for the nested greeting support package."""

from greeting_support import greeting_prefix


def function_wrapper(interface_id, value, transform, _context):
    if interface_id != "greeting_prefix":
        raise ValueError(f"unknown interface ID: {interface_id}")
    return transform(greeting_prefix())
