# Static musl binaries + scratch. TLS uses rustls/webpki-roots, so no OS CA store.
FROM rust:1.89-bookworm AS builder
ARG TARGETARCH
WORKDIR /src
RUN apt-get update \
    && apt-get install -y --no-install-recommends musl-tools \
    && rm -rf /var/lib/apt/lists/* \
    && case "$TARGETARCH" in \
         amd64) echo x86_64-unknown-linux-musl ;; \
         arm64) echo aarch64-unknown-linux-musl ;; \
         *) echo "unsupported TARGETARCH=$TARGETARCH" >&2; exit 1 ;; \
       esac > /tmp/rust-target \
    && rustup target add "$(cat /tmp/rust-target)"
COPY Cargo.toml Cargo.lock ./
# Keep dependency compilation in a layer that survives application source edits.
RUN mkdir -p src/bin \
    && printf 'fn main() {}\n' > src/bin/anki-mcp.rs \
    && printf 'fn main() {}\n' > src/bin/anki-mcp-health.rs \
    && TARGET="$(cat /tmp/rust-target)" \
    && cargo build --release --locked --target "$TARGET" \
    && cargo clean --release --target "$TARGET" --package anki-mcp \
    && rm -rf src
COPY src ./src
RUN TARGET="$(cat /tmp/rust-target)" \
    && cargo build --release --locked --target "$TARGET" \
    && mkdir -p /out \
    && cp "target/${TARGET}/release/anki-mcp" /out/anki-mcp \
    && cp "target/${TARGET}/release/anki-mcp-health" /out/anki-mcp-health

FROM scratch
COPY --from=builder /out/anki-mcp /usr/local/bin/anki-mcp
COPY --from=builder /out/anki-mcp-health /usr/local/bin/anki-mcp-health
USER 1000:1000
EXPOSE 3141
CMD ["anki-mcp"]
