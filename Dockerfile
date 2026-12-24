# See "Running in a container" in README.md.
#
# trixie or newer is needed, since src/models/home/schema.sql requires SQLite 3.43.
FROM docker.io/library/rust:1.97-slim-trixie AS build
RUN apt-get update \
  && apt-get install -y --no-install-recommends libssl-dev pkg-config sqlite3 \
  && rm -rf /var/lib/apt/lists/*
WORKDIR /build

# Build the dependencies in a layer of their own, which is reused until they change.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src \
  && echo 'fn main() {}' > src/main.rs \
  && cargo build --release --locked \
  && rm -r src

COPY . .
# The sqlx macros check the queries against this database.
ENV DATABASE_URL=sqlite:/build/schema.db
# COPY keeps the modification times, which can be older than the build above.
RUN contrib/sqlx-schema \
  && touch src/main.rs \
  && cargo build --release --locked

FROM docker.io/library/debian:trixie-slim
RUN apt-get update \
  && apt-get install -y --no-install-recommends ca-certificates libssl3t64 tini zip \
  && rm -rf /var/lib/apt/lists/*
COPY --from=build /build/target/release/giraffepath /usr/local/bin/giraffepath
ENV GIRAFFEPATH_ROOT=/data HOST=0.0.0.0 PORT=3000
EXPOSE 3000
# Only so that it is never root by accident: run it with the UID that owns the files.
USER 1000:1000
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/giraffepath"]
