#!/bin/sh
# Builds dist/rustcommander-VERSION-SYSTEM-MACHINE.tar.gz on Linux and FreeBSD.
# Says what is missing, but installs nothing.
set -eu
cd "$(dirname "$0")/.."
OS=$(uname -s | tr '[:upper:]' '[:lower:]')
missing=
for c in cargo cc pkg-config; do command -v $c >/dev/null || missing="$missing $c"; done
if [ "$OS" = linux ] && [ -z "$missing" ]; then
  for l in libarchive openssl; do pkg-config --exists $l || missing="$missing $l"; done
fi
if [ -n "$missing" ]; then
  echo "Missing:$missing" >&2
  echo "Install with one of these, and Rust from https://rustup.rs:" >&2
  if [ "$OS" = freebsd ]; then
    echo "  pkg install rust pkgconf" >&2
  else
    echo "  apt install build-essential pkg-config libarchive-dev libssl-dev     # Debian, Ubuntu" >&2
    echo "  dnf install gcc pkgconf-pkg-config libarchive-devel openssl-devel    # Fedora" >&2
    echo "  pacman -S --needed base-devel libarchive openssl                     # Arch" >&2
    echo "  zypper install gcc pkg-config libarchive-devel libopenssl-devel      # openSUSE" >&2
  fi
  exit 1
fi
cargo build --release --locked
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
NAME=rustcommander-$VERSION-$OS-$(uname -m)
rm -rf "dist/$NAME"
mkdir -p "dist/$NAME"
cp "${CARGO_TARGET_DIR:-target}/release/rustcommander" README.md LICENSE NOTICE.md "dist/$NAME/"
tar -czf "dist/$NAME.tar.gz" -C dist "$NAME"
echo "$PWD/dist/$NAME.tar.gz"
