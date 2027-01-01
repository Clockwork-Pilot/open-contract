PYTHON ?= python3
PYTHON_BIN := $(shell command -v $(PYTHON))
CARGO ?= cargo
OPEN_CONTRACT_RUN ?= $(CARGO) run \
	--manifest-path runner/rust/Cargo.toml \
	-- run-manifest
RUSTUP ?= rustup
RUSTC ?= $(shell PATH="$(HOME)/.cargo/bin:$(PATH)" $(RUSTUP) which rustc)
CARGO_TARGET_DIR ?= $(HOME)/.cache/open-contract-target
export CARGO_TARGET_DIR
OPEN_CONTRACT_ISOLATION ?= auto
export OPEN_CONTRACT_ISOLATION
OPEN_CONTRACT_DISABLE_FINGERPRINTS ?= 0
export OPEN_CONTRACT_DISABLE_FINGERPRINTS
LLVM_PROFILE_FILE ?= $(CURDIR)/.coverage/bootstrap-contracts/%m-%p.profraw
export LLVM_PROFILE_FILE
RUSTC_BIN_DIR := $(patsubst %/,%,$(dir $(RUSTC)))
RUST_HOST := $(shell PATH="$(HOME)/.cargo/bin:$(PATH)" $(RUSTC) -vV | sed -n 's/^host: //p')
RUST_LLVM_BIN := $(shell PATH="$(HOME)/.cargo/bin:$(PATH)" $(RUSTC) --print sysroot)/lib/rustlib/$(RUST_HOST)/bin
RUST_WORK_DIR ?= $(HOME)/.cache/open-contract/rust-work
RUST_COMMAND_PATH = $(RUSTC_BIN_DIR):$(RUST_LLVM_BIN):$(HOME)/.cargo/bin:$(PATH)

.DEFAULT_GOAL := check-contracts
.PHONY: \
	all \
	check-contracts \
	check-bootstrap-contracts \
	check-bootstrap-contracts-with-fingerprints \
	check-rust-core-contracts \
	check-cli-contract \
	check-manifest-contract \
	check-isolation-contract \
	check-isolation-unit-tests \
	check-batch-execution-contract \
	check-verification-contract \
	check-error-handling-contract \
	check-dataset-generation-contract \
	check-predicate-contract \
	check-bootstrap-dataset-harness \
	check-rust-runtime-safety \
	check-language-contract-examples \
	check-python-language-adapter \
	check-python-adapter-dependencies \
	check-rust-language-adapter \
	check-rust-nested-contracts \
	check-python-adapter-examples \
	check-javascript-language-adapter \
	check-javascript-example \
	coverage-python-html \
	coverage-javascript-html \
	coverage-rust-html \
	coverage-html \
	examples

BOOTSTRAP_RUST_CONTRACT_CHECKS := \
	check-manifest-contract \
	check-isolation-contract \
	check-batch-execution-contract \
	check-verification-contract \
	check-error-handling-contract \
	check-dataset-generation-contract \
	check-cli-contract

all: check-contracts

check-contracts: check-bootstrap-contracts check-language-contract-examples

check-bootstrap-contracts: export BOOTSTRAP_CONTRACTS_DISABLE_FINGERPRINTS=1
check-bootstrap-contracts: \
	check-predicate-contract \
	check-bootstrap-dataset-harness \
	check-rust-runtime-safety \
	$(BOOTSTRAP_RUST_CONTRACT_CHECKS)

check-bootstrap-contracts-with-fingerprints: export BOOTSTRAP_CONTRACTS_DISABLE_FINGERPRINTS=0
check-bootstrap-contracts-with-fingerprints: \
	check-predicate-contract \
	check-bootstrap-dataset-harness \
	check-rust-runtime-safety \
	$(BOOTSTRAP_RUST_CONTRACT_CHECKS)

check-rust-core-contracts: \
	check-rust-runtime-safety \
	$(BOOTSTRAP_RUST_CONTRACT_CHECKS)

$(BOOTSTRAP_RUST_CONTRACT_CHECKS): check-%-contract:
	$(PYTHON) runner/tools/check_bootstrap_contract_coverage.py runner/bootstrap-contracts/$*

check-isolation-contract: check-isolation-unit-tests

check-isolation-unit-tests:
	PATH="$(HOME)/.cargo/bin:$(PATH)" \
	    CARGO_TARGET_DIR="$(CURDIR)/.coverage/isolation-unit-target" \
	    CARGO_BUILD_JOBS=1 MAKEFLAGS= \
	    $(CARGO) test \
	        --manifest-path runner/bootstrap-contracts/isolation/Cargo.toml \
	        --lib


check-predicate-contract:
	$(MAKE) -C runner/bootstrap-contracts/predicates check-predicate-contract

check-bootstrap-dataset-harness:
	$(PYTHON) runner/tools/check_bootstrap_contract_coverage.py \
		runner/bootstrap-contracts/dataset-harness
	PATH="$(HOME)/.cargo/bin:$(PATH)" \
	    CARGO_TARGET_DIR="$(CURDIR)/.coverage/bootstrap-dataset-harness-unit-target" \
	    CARGO_BUILD_JOBS=1 MAKEFLAGS= \
	    $(CARGO) test \
	        --manifest-path runner/bootstrap-contracts/dataset-harness/Cargo.toml

check-rust-runtime-safety:
	$(PYTHON) runner/tools/check_rust_runtime_safety.py

check-language-contract-examples: \
	check-python-language-adapter \
	check-python-adapter-examples \
	check-javascript-language-adapter \
	check-javascript-example \
	check-rust-language-adapter \
	check-rust-nested-contracts

check-python-adapter-dependencies:
	$(MAKE) -C contract-languages/python install-dependencies \
		PYTHON="$(PYTHON)"

check-python-language-adapter: check-python-adapter-dependencies
	$(MAKE) -C contract-languages/python test \
		PYTHON="$(PYTHON)"

check-javascript-language-adapter:
	$(MAKE) -C contract-languages/javascript test

check-rust-language-adapter:
	PATH="$(HOME)/.cargo/bin:$(PATH)" \
	$(CARGO) test \
		--manifest-path contract-languages/rust/Cargo.toml

check-rust-nested-contracts:
	mkdir -p "$(RUST_WORK_DIR)"
	PATH="$(RUST_COMMAND_PATH)" \
	OPEN_CONTRACT_WORKDIR="$(abspath $(RUST_WORK_DIR))" \
	$(OPEN_CONTRACT_RUN) \
		examples/rust/open-contract.yaml \
		--isolation $(OPEN_CONTRACT_ISOLATION)

check-python-adapter-examples: check-python-adapter-dependencies
	PATH="$(HOME)/.local/bin:$(dir $(PYTHON_BIN)):$(HOME)/.cargo/bin:$(PATH)" \
	$(OPEN_CONTRACT_RUN) \
		examples/python/greeting/open-contract.yaml \
		--isolation $(OPEN_CONTRACT_ISOLATION)
	PATH="$(HOME)/.local/bin:$(dir $(PYTHON_BIN)):$(HOME)/.cargo/bin:$(PATH)" \
	$(OPEN_CONTRACT_RUN) \
		examples/python/predicate/open-contract.yaml \
		--isolation $(OPEN_CONTRACT_ISOLATION)

check-javascript-example:
	$(MAKE) -C examples/javascript check

coverage-python-html: check-python-adapter-dependencies
	rm -rf .coverage/html/python
	mkdir -p .coverage/html/python
	PATH="$(HOME)/.local/bin:$(dir $(PYTHON_BIN)):$(HOME)/.cargo/bin:$(PATH)" \
	$(OPEN_CONTRACT_RUN) \
		examples/python/greeting/open-contract.yaml \
		--isolation $(OPEN_CONTRACT_ISOLATION) \
		--coverage-html .coverage/html/python/greeting
	PATH="$(HOME)/.local/bin:$(dir $(PYTHON_BIN)):$(HOME)/.cargo/bin:$(PATH)" \
	$(OPEN_CONTRACT_RUN) \
		examples/python/predicate/open-contract.yaml \
		--isolation $(OPEN_CONTRACT_ISOLATION) \
		--coverage-html .coverage/html/python/predicate

coverage-javascript-html:
	rm -rf .coverage/html/javascript
	mkdir -p .coverage/html/javascript
	PATH="$(HOME)/.cargo/bin:$(PATH)" \
	$(OPEN_CONTRACT_RUN) \
		examples/javascript/open-contract.yaml \
		--isolation $(OPEN_CONTRACT_ISOLATION) \
		--coverage-html .coverage/html/javascript

coverage-rust-html:
	rm -rf .coverage/html/rust
	mkdir -p .coverage/html/rust "$(RUST_WORK_DIR)"
	PATH="$(RUST_COMMAND_PATH)" \
	OPEN_CONTRACT_WORKDIR="$(abspath $(RUST_WORK_DIR))" \
	$(OPEN_CONTRACT_RUN) \
		examples/rust/open-contract.yaml \
		--isolation $(OPEN_CONTRACT_ISOLATION) \
		--coverage-html .coverage/html/rust

coverage-html: \
	coverage-python-html \
	coverage-javascript-html \
	coverage-rust-html

examples: check-language-contract-examples
