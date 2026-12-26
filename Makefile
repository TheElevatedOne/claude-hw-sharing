# cc-hw: build, test and install.
#   make                 build the release binary
#   make test            run the unit tests
#   make e2e             run the tests with real processes and cgroups (needs a systemd user session)
#   make install         install to $(DESTDIR)$(PREFIX); run `make` first
PREFIX ?= /usr/local
DESTDIR ?=
CARGO ?= cargo

bin = target/release/cc-hw
share = $(DESTDIR)$(PREFIX)/share
doc = $(share)/doc/cc-hw

.PHONY: build test e2e completions private install uninstall clean

build:
	$(CARGO) build --release --locked

test:
	$(CARGO) test --workspace --locked

# Each test makes its own slice and state directory and touches no process it did not start.
e2e: build
	$(CARGO) test --release --locked -p cc-hw --test e2e -- --ignored --test-threads=1

# Regenerate the completion scripts after changing the command line.
completions: build
	$(bin) completions bash > completions/cc-hw.bash
	$(bin) completions zsh > completions/_cc-hw
	$(bin) completions fish > completions/cc-hw.fish

# Before publishing: looks for words that must stay on this computer. The list is a local file
# that is not in git, one word or path per line.
private:
	@if [ -f .claude/private-words ]; then \
		! git ls-files -co --exclude-standard -z | xargs -0 grep -nIiFf .claude/private-words --; \
	else echo "no .claude/private-words, nothing checked"; fi

install:
	install -d $(DESTDIR)$(PREFIX)/bin $(share)/bash-completion/completions \
		$(share)/zsh/site-functions $(share)/fish/vendor_completions.d $(doc)
	install -m755 $(bin) $(DESTDIR)$(PREFIX)/bin/cc-hw
	install -m644 completions/cc-hw.bash $(share)/bash-completion/completions/cc-hw
	install -m644 completions/_cc-hw $(share)/zsh/site-functions/_cc-hw
	install -m644 completions/cc-hw.fish $(share)/fish/vendor_completions.d/cc-hw.fish
	install -m644 data/config.example.toml $(doc)

uninstall:
	rm -f $(DESTDIR)$(PREFIX)/bin/cc-hw
	rm -f $(share)/bash-completion/completions/cc-hw
	rm -f $(share)/zsh/site-functions/_cc-hw
	rm -f $(share)/fish/vendor_completions.d/cc-hw.fish
	rm -rf $(doc)

clean:
	$(CARGO) clean
