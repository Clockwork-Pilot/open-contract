CARGO ?= cargo
NPM ?= npm
OPEN_CONTRACT_ISOLATION ?= auto

.PHONY: check check-open-contract

check: check-open-contract

check-open-contract:
	$(NPM) install --install-links=true --no-audit --no-fund
	PATH="$(HOME)/.cargo/bin:$(PATH)" $(CARGO) run --manifest-path ../../runner/rust/Cargo.toml -- run-manifest open-contract.yaml --isolation $(OPEN_CONTRACT_ISOLATION) --coverage-report ../../.coverage/examples/javascript.json
