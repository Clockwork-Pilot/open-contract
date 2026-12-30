PYTHON ?= python3
.PHONY: install-dependencies test

install-dependencies:
	$(PYTHON) -m pip install --disable-pip-version-check --upgrade -r requirements.txt

test:
	$(PYTHON) -m pytest
