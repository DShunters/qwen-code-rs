# syntax=docker/dockerfile:1

FROM rust:1.99.1-bookworm AS builder
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p qwen-cli --bin qwen

FROM debian:bookworm-slim AS runtime
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates passwd \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 qwen \
    && useradd --system --uid 10001 --gid qwen --home-dir /home/qwen --shell /usr/sbin/nologin qwen \
    && install -d -o qwen -g qwen -m 0700 /home/qwen/.qwen /workspace \
    && install -d -m 0755 /etc/qwen

COPY --from=builder /src/target/release/qwen /usr/local/bin/qwen
COPY --from=builder /src/docker-entrypoint.sh /usr/local/bin/qwen-entrypoint
RUN chmod 0755 /usr/local/bin/qwen /usr/local/bin/qwen-entrypoint

ENV HOME=/home/qwen \
    QWEN_CONFIG_DIR=/home/qwen/.qwen \
    QWEN_SETTINGS_TEMPLATE=/etc/qwen/settings.example.json

USER qwen
WORKDIR /workspace
ENTRYPOINT ["/usr/local/bin/qwen-entrypoint"]
