# Bot image. Builds without a database: sqlx uses the query cache in .sqlx/.
# Both stages are Debian 12, so the binary finds the glibc it was linked against.

FROM rust:1.98-slim-bookworm AS build
WORKDIR /src
ENV SQLX_OFFLINE=true

# Dependencies first, against empty sources: this layer is rebuilt only when a
# manifest or the lock file changes.
COPY Cargo.toml Cargo.lock ./
COPY crates/bot/Cargo.toml crates/bot/
COPY crates/site/Cargo.toml crates/site/
RUN mkdir -p crates/bot/src crates/site/src \
    && echo 'fn main() {}' > crates/bot/src/main.rs \
    && touch crates/site/src/lib.rs \
    && cargo build --release --locked -p bot

COPY .sqlx .sqlx
COPY crates crates
# Cargo compares modification times; make sure the real sources look newer.
RUN touch crates/bot/src/main.rs crates/site/src/lib.rs \
    && cargo build --release --locked -p bot

# CA certificates are included. No shell and no root.
FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/htmldrop /htmldrop
CMD ["/htmldrop"]
