CARGO ?= cargo
NPM ?= npm
OPEN_CONTRACT_ISOLATION ?= auto
OPEN_CONTRACT_RUN ?= $(CARGO) run --manifest-path ../../runner/rust/Cargo.toml -- run-manifest

.PHONY: check check-open-contract

check: check-open-contract

check-open-contract:
	$(NPM) ci --install-links=true --no-audit --no-fund
	PATH="$(HOME)/.cargo/bin:$(PATH)" $(OPEN_CONTRACT_RUN) open-contract.yaml --isolation $(OPEN_CONTRACT_ISOLATION)
