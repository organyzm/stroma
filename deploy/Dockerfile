# syntax=docker/dockerfile:1
# SPDX-License-Identifier: AGPL-3.0-or-later
# Image of stroma-daemon and the stroma command. Build from the repository root:
#   docker build -f deploy/Dockerfile -t stroma-daemon .
# Multi-stage: the release build happens in the builder stage only (on the build host or in CI,
# never required on a developer machine).

FROM rust:1.100.1-slim-trixie AS build
ARG CARGO_BUILD_JOBS=2
ENV CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS} CARGO_TERM_COLOR=never CARGO_INCREMENTAL=0
WORKDIR /src
COPY . .
# The target cache is shared by every build of the host (two benches, several branches): the sources of the workspace
# are touched first, so that cargo never takes the artifacts another source left there for fresh (a git archive gives
# every file its commit's time, older than artifacts built since from another branch).
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    find crates -type f -exec touch {} + \
 && cargo build --release --locked -p stroma-daemon -p stroma-cli \
 && install -D -m 755 target/release/stroma-daemon /out/stroma-daemon \
 && install -D -m 755 target/release/stroma /out/stroma

FROM debian:trixie-slim
# CA certificates: OpenID tokens are checked against each person's homeserver over HTTPS.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
LABEL org.opencontainers.image.title="stroma-daemon" \
      org.opencontainers.image.licenses="AGPL-3.0-or-later" \
      org.opencontainers.image.source="https://github.com/organyzm/stroma"
COPY --from=build /out/ /usr/local/bin/
# The crypto store of Stroma's device ([requests] store_path): a volume mounted here starts owned by the daemon's user
# (found by the cold install trial: a new named volume was root's, and the device could not start).
RUN mkdir -p /var/lib/stroma && chown 10001:10001 /var/lib/stroma
USER 10001:10001
EXPOSE 8009
ENTRYPOINT ["stroma-daemon"]
