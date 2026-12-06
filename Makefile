PYTHON ?= python3

.PHONY: run-test-server test

run-test-server:
	$(PYTHON) -m testserver

test:
	$(PYTHON) -m unittest discover -s testserver/tests -t .
