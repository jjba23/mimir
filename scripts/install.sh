#!/usr/bin/env bash
# work-atlas -- read a directory of projects and write their atlas
#
# SPDX-License-Identifier: MIT
# Copyright © 2026 Josep Bigorra <jjbigorra@gmail.com>
#
# Install the binary and the documents that say what it does.  A distribution
# recipe stages the same tree with --destdir, and a cross build names the binary
# it compiled with --binary.  There is nothing else to install: the atlas is
# written by the binary itself, and the tools it may call (Chrome, ffmpeg, curl)
# are optional and belong to the user, not to this package.
set -euo pipefail
unset CDPATH

cd "$(dirname "${BASH_SOURCE[0]}")/.."
source_root=$PWD

usage() {
  cat <<'EOF'
Usage: scripts/install.sh [--prefix DIR] [--destdir DIR] [--binary PATH]
                          [--no-build]

  --prefix DIR   install prefix (default: /usr/local)
  --destdir DIR  staging root, as used by package recipes (or $DESTDIR)
  --binary PATH  install this work-atlas instead of building one
  --no-build     install the target/release/work-atlas already built
EOF
}

prefix=/usr/local
destdir=${DESTDIR:-}
binary=
build=1

while [[ $# -gt 0 ]]; do
  case "$1" in
    --prefix)
      [[ $# -ge 2 ]] || { usage >&2; exit 2; }
      prefix=$2
      shift 2
      ;;
    --prefix=*)
      prefix=${1#--prefix=}
      shift
      ;;
    --destdir)
      [[ $# -ge 2 ]] || { usage >&2; exit 2; }
      destdir=$2
      shift 2
      ;;
    --destdir=*)
      destdir=${1#--destdir=}
      shift
      ;;
    --binary)
      [[ $# -ge 2 ]] || { usage >&2; exit 2; }
      binary=$2
      build=0
      shift 2
      ;;
    --binary=*)
      binary=${1#--binary=}
      build=0
      shift
      ;;
    --no-build)
      build=0
      shift
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      printf 'install: unknown option %s\n' "$1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

if [[ -n "$binary" ]]; then
  [[ $binary = /* ]] || binary=$source_root/$binary
else
  if [[ $build -eq 1 ]]; then
    cargo build --locked --release --bin work-atlas
  fi
  binary=$source_root/target/release/work-atlas
fi

[[ -x "$binary" ]] || {
  printf 'install: %s is missing; run without --no-build first\n' "$binary" >&2
  exit 1
}

if [[ -n "$destdir" ]]; then
  root=$destdir${prefix}
else
  root=$prefix
fi

install -Dm755 "$binary" "$root/bin/work-atlas"
install -Dm644 "$source_root/README.org" "$root/share/doc/work-atlas/README.org"
install -Dm644 "$source_root/NEWS.org" "$root/share/doc/work-atlas/NEWS.org"
install -Dm644 "$source_root/LICENSE" "$root/share/licenses/work-atlas/LICENSE"

printf 'installed work-atlas to %s/bin/work-atlas\n' "$root"
printf 'installed the documents to %s/share/doc/work-atlas\n' "$root"
printf 'videos need Google Chrome and ffmpeg on PATH; without them, run\n'
printf 'work-atlas --no-video and every page is still written\n'
