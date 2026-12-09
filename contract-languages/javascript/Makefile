NPM ?= npm

.PHONY: test

test:
	@set -e; \
		test_root=$$(mktemp -d); \
		trap 'rm -rf "$$test_root"' EXIT; \
		cp package.json runtime.yaml "$$test_root/"; \
		cp -R src tests "$$test_root/"; \
		$(NPM) install --prefix "$$test_root" --package-lock=false --no-audit --no-fund; \
		$(NPM) test --prefix "$$test_root"
