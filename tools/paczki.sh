#!/bin/bash
# Buduje 4 paczki narzedzi (z testami) z narzedzia/ do repo/, skad bierze je build.sh. Bez roota.
# Wymaga Arch Linux z base-devel i rust; brakujace zaleznosci makepkg wypisze.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$ROOT/repo"
rm -f "$ROOT"/repo/*.pkg.tar.zst
for t in poligraf adopcja dubler intencje; do
    (cd "$ROOT/narzedzia/$t/contrib" && PKGDEST="$ROOT/repo" PKGEXT=.pkg.tar.zst makepkg -f)
done
rm -f "$ROOT"/repo/*-debug-*.pkg.tar.zst
ls -1 "$ROOT/repo"
