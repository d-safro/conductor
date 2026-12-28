# Build: docker build -f deploy/Dockerfile -t conductor .
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev gcc
ENV CARGO_BUILD_JOBS=4
WORKDIR /src
COPY . .
RUN cargo build --release --locked

FROM alpine:3
# What downloads from YouTube Music and TIDAL run (off until youtube_music / tidal_downloads are set): yt-dlp with the
# JavaScript runtime YouTube needs (deno), and tiddl, on a Python of their own (tiddl needs 3.13 or newer). yt-dlp is
# the newest at the time the image is made, since YouTube changes under it; tiddl stays on the version Conductor knows.
# Readable by any user (the container often runs as PUID:PGID).
# (tzdata: without it TZ means nothing here, and local time, the Daylist and the stats with it, is UTC)
RUN apk add --no-cache ffmpeg tini deno tzdata
RUN --mount=from=ghcr.io/astral-sh/uv:latest,source=/uv,target=/usr/local/bin/uv \
    export UV_TOOL_DIR=/opt/tools UV_TOOL_BIN_DIR=/usr/local/bin UV_PYTHON_INSTALL_DIR=/opt/python UV_NO_CACHE=1 UV_LINK_MODE=copy \
    && uv tool install --python 3.13 "yt-dlp[default]" \
    && uv tool install --python 3.13 "tiddl>=3.4,<4" \
    && chmod -R a+rX /opt \
    && yt-dlp --version && tiddl --help > /dev/null
COPY --from=build /src/target/release/conductor /usr/local/bin/conductor
ENV CONDUCTOR_DATA_DIR=/data CONDUCTOR_MUSIC=/music CONDUCTOR_LISTEN=0.0.0.0:4533
VOLUME ["/data"]
EXPOSE 4533
# `conductor health` asks the address Conductor listens on, read as `serve` reads it (CONDUCTOR_LISTEN, else
# config.toml's listen, as in Prelude's compose file), not always 4533: there it was "unhealthy" for good, or asked
# whatever else answered on 4533 (with network_mode: host)
HEALTHCHECK --interval=60s --timeout=5s CMD ["/usr/local/bin/conductor", "health"]
ENTRYPOINT ["/sbin/tini", "--", "conductor"]
