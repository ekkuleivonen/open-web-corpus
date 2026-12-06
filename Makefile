PYTHON ?= python3

.PHONY: test-server test

# Start the test server and leave it running. Stop it with Ctrl-C.
test-server:
	$(PYTHON) -m testserver

# Run the tests. Each run starts the test server on free ports and stops it again.
test:
	$(PYTHON) -m unittest discover -s testserver/tests -t .
