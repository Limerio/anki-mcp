default:
    @just --list

# Install the pinned Rust toolchain, rustfmt, and Clippy.
setup:
    rustup show active-toolchain
    cargo fetch --locked

lint:
    cargo clippy --locked --all-targets --all-features -- -D warnings

format:
    cargo fmt --all

format-check:
    cargo fmt --all -- --check

test:
    cargo test --locked --all-features

check: format-check lint test

build:
    cargo build --locked --release

# Run release automation on main; review and merge the resulting release PR.
release:
    gh workflow run release.yaml --ref main
