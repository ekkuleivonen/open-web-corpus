PYTHON ?= python3

.PHONY: test-server test

test-server:
	$(PYTHON) -m testserver

test:
	$(PYTHON) -m unittest discover -s testserver/tests -t .
