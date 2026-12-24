#!/usr/bin/env bash
# Builds the Linux client with the developer-control endpoint and packs its AppImage directory, plus
# the renderer-free client, as <out.tar.gz>. It runs from any folder as a normal install: it asks the
# same setup questions and holds no Mojang-derived file.
# Usage: build-dev.sh <out.tar.gz>
set -euo pipefail
here="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
out="${1:?usage: build-dev.sh <out.tar.gz>}"

# The `play` profile's settings: release speed without the shipped build's long link.
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_DEBUG=false
make -C "$here/../.." package-binaries PACKAGE_CARGO_FLAGS='--features cinnabar/developer-control'
# A build of its own, so its dependencies' features never reach the client.
cargo build --release --locked --manifest-path "$here/../../Cargo.toml" -p cinnabar-headless
stage="$(mktemp -d)"
trap 'rm -rf "$stage"' EXIT
# Only the staged directory is needed, so there is no image to pack.
APPIMAGETOOL=true bash "$here/build-appimage.sh" "$stage"
bash "$here/../check-payload.sh" linux "$stage/Cinnabar.AppDir"
install -m 0755 "$here/../../target/release/cinnabar-headless" "$stage/Cinnabar.AppDir/usr/bin/"
tar -C "$stage/Cinnabar.AppDir" -czf "$out" .
