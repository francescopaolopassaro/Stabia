#!/bin/sh
# Installs the latest Stabia release for Linux x86_64 or macOS arm64, checking its SHA-256.
# Usage: sh install.sh [FOLDER]   (default: ~/.local/bin)
set -eu
case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) asset=stabia-linux-x86_64 ;;
    Darwin-arm64) asset=stabia-macos-aarch64 ;;
    *) echo "No ready-made build for $(uname -s) $(uname -m): build from source (see INSTALL.md)." >&2; exit 1 ;;
esac
base=https://github.com/francescopaolopassaro/Stabia/releases/latest/download
folder=${1:-"$HOME/.local/bin"}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl -fsSL "$base/$asset" -o "$work/$asset"
curl -fsSL "$base/SHA256SUMS" -o "$work/SHA256SUMS"
cd "$work"
grep " [ *]$asset\$" SHA256SUMS > wanted || { echo "No checksum for $asset." >&2; exit 1; }
if command -v sha256sum >/dev/null 2>&1; then sha256sum -c wanted; else shasum -a 256 -c wanted; fi
mkdir -p "$folder"
chmod +x "$asset"
mv "$asset" "$folder/stabia"
echo "Installed $folder/stabia"
case ":$PATH:" in *":$folder:"*) ;; *) echo "Add $folder to your PATH." ;; esac
