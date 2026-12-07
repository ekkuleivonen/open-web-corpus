PYTHON ?= python3

.PHONY: run-test-server test lint exit-test

run-test-server:
	$(PYTHON) -m testserver

test:
	cargo test --workspace
	$(PYTHON) -m unittest discover -s testserver/tests -t .

lint:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings

exit-test:
	cargo test --release -p owc-crawl --test exit -- --ignored --nocapture
