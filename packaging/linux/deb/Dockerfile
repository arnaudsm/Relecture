FROM docker.io/library/ubuntu:24.04

RUN apt-get update \
    && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        ca-certificates gcc libc6-dev pkg-config libgtk-4-dev libadwaita-1-dev dpkg-dev \
    && rm -rf /var/lib/apt/lists/*
