# orbit-relay: Orbit's self-hostable push relay (see docs/RELAY.md).
#
# Build from the repository's root:
#   docker build -f crates/orbit-relay/Dockerfile -t orbit-relay .
# Run (put TLS in front of it, e.g. Caddy):
#   docker run -d -p 8790:8790 -v orbit-relay:/data \
#     -v "$PWD/relay.toml:/etc/orbit-relay/relay.toml:ro" orbit-relay

FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p orbit-relay --features server --bin orbit-relay

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /data /etc/orbit-relay \
    && chown 65532:65532 /data
COPY --from=build /src/target/release/orbit-relay /usr/local/bin/orbit-relay
ENV ORBIT_RELAY_LISTEN=0.0.0.0:8790 \
    ORBIT_RELAY_DATA=/data \
    ORBIT_RELAY_CONFIG=/etc/orbit-relay/relay.toml
VOLUME /data
EXPOSE 8790
USER 65532:65532
ENTRYPOINT ["orbit-relay"]
CMD ["serve"]
