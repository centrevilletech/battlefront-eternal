# The container that builds the Linux and Windows ffmpeg of the preparation toolchain
# (build/toolchain/ffmpeg.py, run by .github/workflows/toolchain.yml). Pinned so that a rebuild
# uses the same compilers and tools: the Ubuntu 22.04 image by digest, and its packages from
# the Ubuntu snapshot archive of one day. Ubuntu 22.04 (glibc 2.35) is the oldest system the
# Linux packages support, so what is built here runs on all of them.
FROM ubuntu:22.04@sha256:b000e69a50ff940390233025e7a337fb8469b509e2334fa4d018ac30f3e18cdb

ARG SNAPSHOT=20261128T000000Z
ENV DEBIAN_FRONTEND=noninteractive LC_ALL=C.UTF-8 TZ=UTC

# The image has no certificates for the snapshot archive's HTTPS address: they come from the
# image's own archive first. Every package after that comes from the snapshot, and apt checks
# each against the archive's signature either way.
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && sed -i -E "s#http://(archive|security)\.ubuntu\.com/ubuntu/?#https://snapshot.ubuntu.com/ubuntu/${SNAPSHOT}/#" /etc/apt/sources.list \
 && apt-get update \
 && apt-get install -y --no-install-recommends \
      autoconf automake libtool make cmake nasm pkg-config python3 xz-utils file \
      gcc libc6-dev \
      gcc-aarch64-linux-gnu libc6-dev-arm64-cross \
      gcc-mingw-w64-x86-64-win32 binutils-mingw-w64-x86-64 mingw-w64-x86-64-dev \
 && rm -rf /var/lib/apt/lists/*
