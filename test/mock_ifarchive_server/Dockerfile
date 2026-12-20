FROM debian:trixie-slim AS runtime

WORKDIR /home

COPY ../target/release/mock_ifarchive_server /usr/local/bin

COPY ./test/mock_ifarchive_server/static /home/static

ENTRYPOINT ["/usr/local/bin/mock_ifarchive_server"]