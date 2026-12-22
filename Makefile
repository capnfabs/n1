AGENT_TARGET := aarch64-unknown-linux-musl

.PHONY: agent build install test e2e
# The Mac binary embeds the Linux one (see build.rs), so the agent is always built first.
agent:
	cargo build --release --target $(AGENT_TARGET)
build: agent
	cargo build --release
install: build
	cargo install --path . --offline --force
	mkdir -p ~/.claude/skills
	ln -sfn $(CURDIR)/skill/deploy-to-rpi ~/.claude/skills/deploy-to-rpi
test:
	cargo test
# Needs Lima. Uses (and creates if missing) the throwaway VM "n1-test".
e2e: build
	./tests/vm.sh
	cargo test --release --test e2e -- --ignored --test-threads=1 --nocapture
