#!/usr/bin/env bash
# System packages for the Linux CI jobs (Ubuntu 22.04 and 24.04): the build toolchain, the
# Tauri/WebKitGTK and audio headers, and the headless desktop pieces later tests run under
# (Xvfb, mutter --headless, portals, PipeWire, AT-SPI, bubblewrap, a throwaway keyring).
set -euo pipefail
sudo apt-get update -q
sudo apt-get install -y --no-install-recommends \
  build-essential cmake clang pkg-config \
  libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev libxdo-dev \
  libasound2-dev libpipewire-0.3-dev \
  xvfb at-spi2-core mutter xdg-desktop-portal xdg-desktop-portal-gnome \
  pipewire wireplumber bubblewrap \
  dbus gnome-keyring
