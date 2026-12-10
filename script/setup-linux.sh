#!/usr/bin/env bash
# Linux packages needed to build k8sm-app (GPUI via gpui-kit). Linux is a
# verification target only; the app ships for macOS.
set -euo pipefail
sudo_cmd=""
if [ "$(id -u)" -ne 0 ]; then sudo_cmd="sudo"; fi
$sudo_cmd apt-get update
$sudo_cmd apt-get install -y \
  libxkbcommon-dev libxkbcommon-x11-dev libwayland-dev libvulkan-dev \
  libfontconfig-dev libfreetype-dev libxcb1-dev
