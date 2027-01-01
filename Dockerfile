# The request gate's image: built from this repository, distroless, non-root.
#
# The build stage compiles a static binary for the platform being built; the image
# holds that binary and nothing else, with no shell and no package manager. Its
# health check is the binary asking itself, since the image has no HTTP client to
# ask with.

FROM rust:1.101.0-alpine3.22@sha256:4074df0a8c7346e3efd35c42988f66b27d059558ec86158f9a6d523aa3fd3ce5 AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked && cp target/release/request-gate /request-gate

FROM gcr.io/distroless/static-debian12:nonroot@sha256:afa5c872c891853ca7fcf1f12c3edb23f7eeef36189728842dd51042ff57f7ab
COPY --from=build /request-gate /request-gate
USER nonroot:nonroot
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 CMD ["/request-gate", "health"]
ENTRYPOINT ["/request-gate"]
