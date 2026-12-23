#!/bin/bash
# Repozytorium pacmana Oksavi: buduje i podpisuje pakiety OKsavi Twoim kluczem. Bez roota, nic nie wysyla.
#   tools/repo.sh ODCISK_KLUCZA
# Wynik: out/repo/ (pliki do wydania "repo" na GitHubie) i klucze/oksavi.asc (klucz publiczny dla ISO).
# Nowa wersja narzedzia = podbij pkgrel/pkgver w jego contrib/PKGBUILD, inaczej pacman jej nie zainstaluje.
set -euo pipefail
KLUCZ=${1:?uzycie: tools/repo.sh ODCISK_KLUCZA (gpg --list-secret-keys)}
ROOT=$(cd "$(dirname "$0")/.." && pwd)
SRC=${OKSAVI_SRC:-$ROOT/narzedzia}
OUT=${OKSAVI_REPO_OUT:-$ROOT/out/repo}
gpg --list-secret-keys "$KLUCZ" >/dev/null || { echo "Brak klucza prywatnego $KLUCZ" >&2; exit 1; }
rm -rf "$OUT"; mkdir -p "$OUT" "$ROOT/klucze"
gpg --armor --export "$KLUCZ" > "$ROOT/klucze/oksavi.asc"   # przed budowaniem: trafia do oksavi-keyring
. "$ROOT/tools/pakiety"
for t in "${PAKIETY[@]}"; do
    (cd "$SRC/$t/contrib" && PKGDEST="$OUT" PKGEXT=.pkg.tar.zst OKSAVI_KLUCZ="$ROOT/klucze/oksavi.asc" makepkg -f --sign --key "$KLUCZ" ${MAKEPKG_OPCJE:-})
done
cd "$OUT"
rm -f -- *-debug-*.pkg.tar.zst*
repo-add --sign --key "$KLUCZ" oksavi.db.tar.gz ./*.pkg.tar.zst
# GitHub Releases nie przechowuje dowiazan: oksavi.db i oksavi.files musza byc zwyklymi plikami.
for f in oksavi.db oksavi.files; do
    cp --remove-destination "$f.tar.gz" "$f"
    cp --remove-destination "$f.tar.gz.sig" "$f.sig"
    rm -f "$f".tar.gz*
done
echo; ls -1 "$OUT"
cat <<KONIEC

Gotowe. Publikacja (robisz sam, konto h3v3n):
  gh release create repo --repo h3v3n/OKsavi-Linux --title "Repozytorium pacmana" --notes "Pliki dla pacmana"
  gh release upload repo "$OUT"/* --repo h3v3n/OKsavi-Linux --clobber
KONIEC
