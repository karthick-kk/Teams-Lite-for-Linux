#!/bin/bash
# Download pre-built CEF binary distribution with H.264 encoding + PipeWire.
#
# The project ships a custom CEF build (proprietary_codecs + rtc_use_h264 +
# rtc_use_pipewire) as a GitHub release asset. Official CEF distributions are
# built without proprietary codecs, so H.264 calls need the custom build.
#
# Usage:
#   download-cef.sh [CEF_DIR]
#
# Overrides (env):
#   TFL_CEF_VERSION  Chromium version to fetch, e.g. 158.0.8127.89
#   TFL_CEF_URL      Full URL to a tarball, skipping release lookup
#
# If the asset for the requested version has not been published yet, build it
# with packaging/build-cef-source.sh and upload it as release
# `cef-${TFL_CEF_VERSION}` with the asset name below.
set -euo pipefail

CEF_CHROMIUM_VERSION="${TFL_CEF_VERSION:-158.0.8127.89}"
CEF_TARBALL="cef_binary_${CEF_CHROMIUM_VERSION}_linux64_h264_pipewire.tar.gz"
CEF_URL="${TFL_CEF_URL:-https://github.com/karthick-kk/Teams-Lite-for-Linux/releases/download/cef-${CEF_CHROMIUM_VERSION}/${CEF_TARBALL}}"
CEF_DIR="${1:-/tmp/cef}"

if [ -d "$CEF_DIR/include" ]; then
    echo "[cef] Already downloaded at $CEF_DIR"
    exit 0
fi

echo "[cef] Downloading CEF ${CEF_CHROMIUM_VERSION} (H.264 + PipeWire)..."
mkdir -p "$CEF_DIR"

if ! curl -fSL "$CEF_URL" -o /tmp/cef.tar.gz; then
    cat >&2 <<EOF

[cef] ERROR: could not download the CEF ${CEF_CHROMIUM_VERSION} build.

  URL tried: $CEF_URL

Official CEF binaries omit proprietary codecs, so H.264 video would break.
Two ways forward:

  1. Build the custom CEF for this version (2-6 hours, ~50GB disk):
         bash packaging/build-cef-source.sh
     then upload the result and tag the release
         cef-${CEF_CHROMIUM_VERSION}
     with asset ${CEF_TARBALL}

  2. Point at an existing custom tarball instead:
         TFL_CEF_URL=<url> bash packaging/download-cef.sh $CEF_DIR

  To stay on a version that already has a published build:
         TFL_CEF_VERSION=151.0.7922.47 bash packaging/download-cef.sh $CEF_DIR
EOF
    exit 1
fi

echo "[cef] Extracting..."
tar xzf /tmp/cef.tar.gz -C /tmp/
cp -a /tmp/cef_binary/* "$CEF_DIR/"
rm -rf /tmp/cef.tar.gz /tmp/cef_binary

# Build libcef_dll_wrapper
echo "[cef] Building libcef_dll_wrapper..."
mkdir -p "$CEF_DIR/build"
cd "$CEF_DIR/build"
cmake .. -DCMAKE_BUILD_TYPE=Release -DUSE_SANDBOX=OFF
make -j"$(nproc)" libcef_dll_wrapper

# Copy resources into Release/ (CEF resolves relative to libcef.so)
cp "$CEF_DIR/Resources/icudtl.dat" "$CEF_DIR/Release/"
cp "$CEF_DIR/Resources/chrome_100_percent.pak" "$CEF_DIR/Release/"
cp "$CEF_DIR/Resources/chrome_200_percent.pak" "$CEF_DIR/Release/"
cp "$CEF_DIR/Resources/resources.pak" "$CEF_DIR/Release/"
cp -r "$CEF_DIR/Resources/locales" "$CEF_DIR/Release/"

echo "[cef] CEF ready at $CEF_DIR (H.264 encoding + PipeWire screen sharing)"
