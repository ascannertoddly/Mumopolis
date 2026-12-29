#!/bin/sh
# What the Linux build needs on Ubuntu 22.04, the oldest system it supports
# (INS-10). Run as root in a throwaway container, not on your own PC.
set -eu
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends \
  build-essential g++-12 ca-certificates ccache curl file git ninja-build pkgconf python3 \
  qt6-base-dev qt6-base-private-dev qt6-tools-dev qt6-tools-dev-tools qt6-l10n-tools \
  libqt6svg6-dev libqt6sql6-sqlite qt6-qpa-plugins qt6-wayland qt6-translations-l10n \
  libgl-dev libboost-dev libssl-dev libprotobuf-dev protobuf-compiler libprotoc-dev \
  libcap-dev libxi-dev libasound2-dev libogg-dev libsndfile1-dev libopus-dev libspeechd-dev \
  libpoco-dev nlohmann-json3-dev libspeexdsp-dev libmsgsl-dev libpulse-dev \
  libpipewire-0.3-dev libjack-jackd2-dev portaudio19-dev libsqlite3-dev >/dev/null
