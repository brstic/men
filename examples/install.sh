#!/usr/bin/env bash
# Instalira men u /Volumes/WORK/MEN/bin bez prepisivanja istog inode-a
# (na macOS-u cp preko binarnog fajla koji je već pokretan poništava potpis → SIGKILL).
set -euo pipefail
SRC="${1:-$(cd "$(dirname "$0")/.." && pwd)/target/release/men}"
DST_DIR="${DST_DIR:-/Volumes/WORK/MEN/bin}"
mkdir -p "$DST_DIR"
cp "$SRC" "$DST_DIR/.men.new"
mv -f "$DST_DIR/.men.new" "$DST_DIR/men"
"$DST_DIR/men" --version
