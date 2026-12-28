PYTHON ?= python3
unexport CARGO_TARGET_DIR

WORLD_COMMANDS = world-up world-down world-status world-owc world-logs world-requests world-events world-kill world-start world-cut world-mend world-test

.PHONY: world-compare run-test-server browser test test-one lint version-check site-check menu-check comment-check slow-test simulate data-centres fingerprint-test fingerprints flags query-answers desktop-sidecar-dev desktop-sidecar-release desktop-dev desktop-build desktop-test-peer desktop-test desktop-lint $(WORLD_COMMANDS)

DESKTOP_CARGO = --manifest-path desktop/src-tauri/Cargo.toml
HOST_TRIPLE := $(shell rustc -vV | sed -n 's/^host: //p')
EXE := $(if $(findstring windows,$(HOST_TRIPLE)),.exe,)
SIDECAR_DEST := desktop/src-tauri/binaries/owc-$(HOST_TRIPLE)$(EXE)

BROWSER_HOME := $(CURDIR)/target/browser
export OWC_BROWSER_HOME := $(BROWSER_HOME)

export PYTHON WORLD PEERS OPEN_PEERS ROUTER PEER ARGS SIDE OTHER_SIDE WITHOUT_SERVER TEST KEEP BUILD SITES

run-test-server:
	$(PYTHON) -m testserver

browser:
	cargo run -q -p owc -- browser install

test:
	cargo nextest run --workspace --no-run
	target/debug/owc$(EXE) browser install
	OWC_DIRECT_ONLY=1 cargo nextest run --workspace --no-fail-fast
	$(PYTHON) -m unittest discover -s testserver/tests -t .
	$(PYTHON) -m unittest discover -s scripts/tests -t .
	$(PYTHON) -m unittest testworld.tests.test_compare

test-one:
	$(if $(T),,$(error Choose tests with a nextest filter: make test-one T='test(part_of_a_name)'))
	cargo nextest run --workspace --no-run
	target/debug/owc$(EXE) browser install
	OWC_DIRECT_ONLY=1 cargo nextest run --workspace -E '$(T)'

version-check:
	$(PYTHON) scripts/check_version.py > /dev/null

site-check:
	$(PYTHON) scripts/check_site.py

menu-check:
	$(PYTHON) scripts/check_menu.py

comment-check:
	$(PYTHON) scripts/check_comments.py

lint: version-check site-check comment-check
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings

slow-test: browser
	OWC_DIRECT_ONLY=1 CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 cargo test --release --workspace --no-fail-fast -- --ignored --nocapture

simulate:
	cargo build --release -p owc-ranking
	$(PYTHON) -m scripts.simulate $(if $(PEERS),--peers $(PEERS)) $(if $(SITES),--sites $(SITES))

data-centres:
	$(PYTHON) -m scripts.data_centres $(if $(RELEASE),--release $(RELEASE))

fingerprint-test:
	cargo test -p owc-parse --test fingerprints --test limits

fingerprints:
	OWC_WRITE_FINGERPRINTS=1 cargo test -p owc-parse --test fingerprints

flags:
	OWC_WRITE_FLAGS=1 cargo test -p owc-flagger --test flags

query-answers:
	OWC_WRITE_ANSWERS=1 cargo test --workspace --test answers

world-compare:
	$(PYTHON) -m testworld.compare

$(WORLD_COMMANDS):
	$(PYTHON) -m testworld $(@:world-%=%)

desktop/node_modules: desktop/package-lock.json
	cd desktop && npm ci
	touch $@

desktop-sidecar-dev:
	cargo build -p owc
	mkdir -p desktop/src-tauri/binaries
	cp target/debug/owc$(EXE) $(SIDECAR_DEST)

desktop-sidecar-release:
	cargo build --release -p owc
	mkdir -p desktop/src-tauri/binaries
	cp target/release/owc$(EXE) $(SIDECAR_DEST)

desktop-dev: desktop/node_modules desktop-sidecar-dev
	cd desktop && npm run tauri dev

desktop-build: desktop/node_modules desktop-sidecar-release
	cd desktop && npm run tauri build

desktop-test-peer:
	$(if $(CI),cargo build -p owc --config 'profile.dev.package."*".opt-level=0',cargo test --workspace --no-run)
	mkdir -p desktop/src-tauri/binaries
	cp target/debug/owc$(EXE) $(SIDECAR_DEST)
	$(SIDECAR_DEST) browser install

desktop-test: desktop/node_modules desktop-test-peer
	cd desktop && OWC_TEST_PEER="../$(SIDECAR_DEST)" node --test tests/$(or $(T),*).test.cjs

desktop-lint: desktop/node_modules version-check menu-check comment-check desktop-test-peer
	cd desktop && node check-comments.cjs
	cd desktop && npm run build
	cd desktop && OWC_TEST_PEER="../$(SIDECAR_DEST)" npm test
	cargo fmt $(DESKTOP_CARGO) --check
	cargo clippy $(DESKTOP_CARGO) --all-targets -- -D warnings
	OWC_DIRECT_ONLY=1 OWC_TEST_CHECK_PAGES=http://127.0.0.1:9/ cargo test $(DESKTOP_CARGO)
