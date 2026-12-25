# Vozerio server. The SQLite database and the certificate live in /data: mount a volume there.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p vozerio-server

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --user-group --no-create-home vozerio
COPY --from=build /src/target/release/vozerio-server /usr/local/bin/
COPY --chmod=755 docker/entrypoint.sh /usr/local/bin/entrypoint.sh
VOLUME /data
EXPOSE 4720/udp
ENTRYPOINT ["entrypoint.sh"]
CMD ["--bind", "0.0.0.0:4720", "--data", "/data"]
