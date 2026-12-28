# See "Running in a container" in README.md.
#
# trixie or newer is needed, since src/models/home/schema.sql requires SQLite 3.43.
FROM docker.io/library/rust:1.97-slim-trixie AS manifests
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
# Hide the version of GiraffePath, so that changing it does not rebuild the dependencies.
RUN sed -i '/^name = "giraffepath"$/,/^version = /s/^version = .*/version = "0.0.0"/' Cargo.toml Cargo.lock

# The compiled dependencies. .github/workflows/container.yml keeps this stage on ghcr.io.
FROM docker.io/library/rust:1.97-slim-trixie AS dependencies
RUN apt-get update \
  && apt-get install -y --no-install-recommends libssl-dev pkg-config sqlite3 \
  && rm -rf /var/lib/apt/lists/*
WORKDIR /build

COPY --from=manifests /build/Cargo.toml /build/Cargo.lock ./
RUN mkdir src \
  && echo 'fn main() {}' > src/main.rs \
  && cargo build --release --locked \
  && rm -r src

FROM dependencies AS build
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
# HOME must be set to /home/<username> when the container is started.
ENV GIRAFFEPATH_ROOT=/home HOST=0.0.0.0 PORT=3000
EXPOSE 3000
# Only so that it is never root by accident: run it with the UID that owns the files.
USER 1000:1000
ENTRYPOINT ["/usr/bin/tini", "--", "/usr/local/bin/giraffepath"]
