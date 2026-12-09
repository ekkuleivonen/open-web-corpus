PYTHON ?= python3

WORLD_COMMANDS = world-up world-down world-status world-owc world-logs world-requests world-test

.PHONY: run-test-server test lint slow-test fingerprint-test fingerprints query-answers $(WORLD_COMMANDS)

export PYTHON WORLD PEERS OPEN_PEERS ROUTER PEER ARGS TEST KEEP BUILD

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

fingerprint-test:
	cargo test -p owc-parse --test fingerprints --test process --test misbehaving

fingerprints:
	OWC_WRITE_FINGERPRINTS=1 cargo test -p owc-parse --test fingerprints

query-answers:
	OWC_WRITE_ANSWERS=1 cargo test -p owc-query --test answers

$(WORLD_COMMANDS):
	$(PYTHON) -m testworld $(@:world-%=%)
