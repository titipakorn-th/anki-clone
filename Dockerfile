# syntax=docker/dockerfile:1
FROM rust:1.95-bookworm AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release --locked -p vocab-server \
 && cp target/release/vocab-server /vocab-server

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /vocab-server /vocab-server
ENV LISTEN_ADDR=0.0.0.0:50051
EXPOSE 50051
ENTRYPOINT ["/vocab-server"]
