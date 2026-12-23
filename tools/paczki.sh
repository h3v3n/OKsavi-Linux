#!/bin/bash
# Buduje paczki (z testami) z narzedzia/ do repo/, skad bierze je build.sh. Bez roota.
# MAKEPKG_OPCJE="-s --noconfirm" doinstaluje zaleznosci (tylko na maszynie budujacej, np. w VM).
# Wymaga Arch Linux z base-devel i rust; brakujace zaleznosci makepkg wypisze.
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
mkdir -p "$ROOT/repo"
rm -f "$ROOT"/repo/*.pkg.tar.zst
. "$ROOT/tools/pakiety"
for t in "${PAKIETY[@]}"; do
    (cd "$ROOT/narzedzia/$t/contrib" && PKGDEST="$ROOT/repo" PKGEXT=.pkg.tar.zst makepkg -f ${MAKEPKG_OPCJE:-})
done
rm -f "$ROOT"/repo/*-debug-*.pkg.tar.zst
ls -1 "$ROOT/repo"
