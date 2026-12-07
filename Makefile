PYTHON ?= python3

.PHONY: run-test-server test lint slow-test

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
