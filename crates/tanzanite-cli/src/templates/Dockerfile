FROM rust:1-bookworm AS build
WORKDIR /app
COPY Cargo.toml .
COPY src ./src
RUN cargo build --release --offline

FROM debian:bookworm-slim
COPY --from=build /app/target/release/web /usr/local/bin/web
ENV BIND_ADDRESS=0.0.0.0
USER 65534:65534
ENTRYPOINT ["/usr/local/bin/web"]
