# Greeting support contract

This contract is a sibling of the greeting example. It publishes
`greeting_support` as an editable Python package. The greeting package declares
it in `pyproject.toml` and imports it with
`from greeting_support import greeting_prefix`. The Open Contract runner checks this sibling independently
because the greeting manifest declares it in `nested_contracts`.

The greeting parent's `execution.setup` uses `uv` to install this package and
the parent into the selected Python interpreter before either contract command
runs. This
sibling has no setup command of its own, so the nested check does not repeat the
installation. To run this manifest independently in a fresh environment, first
use the greeting parent's `uv` setup from the greeting project root. Editable
installs register the source packages; they do not copy source files to a
shared package directory. Production can use the same setup and imports.
