# The repository entry points: format, lint, contracts, examples, docs and the local gate.

.DEFAULT_GOAL := help

INCAN ?= incan
INCAN_LSP ?= incan-lsp
PRE_COMMIT_ENTRY ?= scripts/relink_start/check.incn -- scripts/develop.incn
CONTRACT_SCRATCH ?= target/contracts
CONTRACT_JOBS ?= 12

.PHONY: help
help:
	@echo "make fmt | lint | test | examples | docs | pre-commit"

.PHONY: examples
examples:
	@INCAN_BIN="$${INCAN_BIN:-$(INCAN)}" $(INCAN) run scripts/run_examples.incn

.PHONY: test
test:
	@INCAN_LSP="$(INCAN_LSP)" $(INCAN) run workspaces/contracts/src/main.incn -- $(INCAN) workspaces/contracts/fixtures --scratch "$(CONTRACT_SCRATCH)" --jobs "$(CONTRACT_JOBS)" behavior check library interop testing project format graph

# Direct entry: incan run scripts/develop.incn -- fmt|lint|pre-commit.
.PHONY: lint
lint:
	@INCAN_BIN="$${INCAN_BIN:-$(INCAN)}" $(INCAN) run scripts/develop.incn -- lint

.PHONY: fmt
fmt:
	@$(INCAN) run scripts/develop.incn -- fmt

.PHONY: docs
docs:
	@$(INCAN) run scripts/relink_start/check.incn -- scripts/check_reference_contract.incn --all
	@INCAN_BIN="$${INCAN_BIN:-$(INCAN)}" $(INCAN) run scripts/relink_start/check.incn -- scripts/check_docs_examples.incn
	@$(MAKE) -C workspaces/docs-site docs-build

.PHONY: pre-commit
pre-commit:
	@INCAN_BIN="$${INCAN_BIN:-$(INCAN)}" $(INCAN) run $(PRE_COMMIT_ENTRY) pre-commit
