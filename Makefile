.PHONY: build release test fmt fmt-check clippy check bench clean

build:
	cargo build --workspace

release:
	cargo build --workspace --release

test:
	cargo test --workspace

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all -- --check

clippy:
	cargo clippy --workspace --all-targets --all-features -- -D warnings

check: fmt-check clippy test

bench:
	./scripts/bench-idle.sh

clean:
	cargo clean
