#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."

if [[ "$(uname -s)" != Linux || "$(uname -m)" != x86_64 ]]; then
  printf '%s\n' 'Packaging is supported on Linux x86_64 only.' >&2
  exit 1
fi

binary=${1:-target/release/mediabot}
output=${2:-dist}

# Refuse to label a binary for a different target as Linux x86_64.
if ! LC_ALL=C file -b -- "$binary" | grep -E 'ELF 64-bit.*x86-64' >/dev/null; then
  printf 'Expected a Linux x86_64 executable: %s\n' "$binary" >&2
  exit 1
fi

staging=$(mktemp -d)
trap 'rm -rf -- "$staging"' EXIT
install -m 755 -- "$binary" "$staging/mediabot"
mkdir -p -- "$staging/assets" "$output"
install -m 644 -- README.md LICENSE CREDITS.md "$staging/"
install -m 644 -- assets/tmdb-logo.svg "$staging/assets/"

archive=mediabot-linux-x86_64.tar.gz
tar -C "$staging" -czf "$output/$archive" mediabot README.md LICENSE CREDITS.md assets/tmdb-logo.svg
(
  cd -- "$output"
  sha256sum -- "$archive" > SHA256SUMS
)
