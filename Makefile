PYTHON ?= python3

WORLD_COMMANDS = world-up world-down world-status world-owc world-logs world-requests world-test

.PHONY: run-test-server test lint slow-test $(WORLD_COMMANDS)

export WORLD PEERS PEER ARGS TEST KEEP BUILD

run-test-server:
	$(PYTHON) -m testserver

test:
	cargo test --workspace
	$(PYTHON) -m unittest discover -s testserver/tests -t .

lint:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings

slow-test:
	cargo test --release --workspace -- --ignored --nocapture

$(WORLD_COMMANDS):
	$(PYTHON) -m testworld $(@:world-%=%)
