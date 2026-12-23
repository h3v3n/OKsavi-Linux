#!/usr/bin/env bash

set -euo pipefail

if [[ $EUID -ne 0 ]]; then
    echo "Blad: uruchom skrypt jako root (sudo ./build.sh)"
    exit 1
fi

PROFILE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WORK_DIR="${PROFILE_DIR}/work"
OUT_DIR="${PROFILE_DIR}/out"

# Wszystkie pliki OKsavi (aplikacje, ustawienia, yay, klucz repozytorium) sa w pakietach z ../repo
# (tools/paczki.sh). Profil ma tylko to, co nalezy do plyty startowej.

echo "==> Czyszczenie ewentualnych artefaktow OKay DE z katalogu airootfs (ochrona przed konfliktami pacstrap)"
rm -rf "${PROFILE_DIR}/airootfs/etc/xdg/labwc" \
       "${PROFILE_DIR}/airootfs/etc/xdg/wayfire" \
       "${PROFILE_DIR}/airootfs/etc/xdg/wayfire.ini" \
       "${PROFILE_DIR}/airootfs/usr/bin/okay-desktop" \
       "${PROFILE_DIR}/airootfs/usr/local/bin/okay-desktop" \
       "${PROFILE_DIR}/airootfs/etc/xdg/foot" \
       "${PROFILE_DIR}/airootfs/etc/xdg/fuzzel" \
       "${PROFILE_DIR}/airootfs/etc/xdg/mako" \
       "${PROFILE_DIR}/airootfs/etc/xdg/gtk-3.0" \
       "${PROFILE_DIR}/airootfs/etc/xdg/gtk-4.0" \
       "${PROFILE_DIR}/airootfs/etc/xdg/pcmanfm" \
       "${PROFILE_DIR}/airootfs/etc/xdg/okay-de" \
       "${PROFILE_DIR}/airootfs/etc/okay-de" \
       "${PROFILE_DIR}/airootfs/etc/skel/Desktop" \
       "${PROFILE_DIR}/airootfs/etc/polkit-1/rules.d/99-okay-de.rules" \
       "${PROFILE_DIR}/airootfs/usr/share/okay-de" \
       "${PROFILE_DIR}/airootfs/usr/share/polkit-1" \
       "${PROFILE_DIR}/airootfs/usr/share/themes/OKay" \
       "${PROFILE_DIR}/airootfs/usr/share/backgrounds/okay-de" \
       "${PROFILE_DIR}/airootfs/usr/local/share/okay-de" \
       "${PROFILE_DIR}/airootfs/usr/share/applications/foot.desktop" \
       "${PROFILE_DIR}/airootfs/usr/share/applications/pcmanfm.desktop" \
       "${PROFILE_DIR}/airootfs/usr/share/applications/okay-settings.desktop" \
       "${PROFILE_DIR}/airootfs/usr/local/bin/okay-panel" \
       "${PROFILE_DIR}/airootfs/usr/local/bin/okay-settings" \
       "${PROFILE_DIR}/airootfs/usr/bin/okay-session" \
       "${PROFILE_DIR}/airootfs/usr/bin/okay-settings" \
       "${PROFILE_DIR}/airootfs/usr/bin/okay-powermenu" \
       "${PROFILE_DIR}/airootfs/usr/bin/okay-clipboard" \
       "${PROFILE_DIR}/airootfs/usr/bin/okay-screenshot" \
       "${PROFILE_DIR}/airootfs/usr/bin/okay-lock" \
       "${PROFILE_DIR}/airootfs/usr/bin/okay-volume" \
       "${PROFILE_DIR}/airootfs/usr/bin/okay-brightness" \
       "${PROFILE_DIR}/airootfs/usr/bin/okay-panel" \
       "${PROFILE_DIR}/airootfs/usr/bin/okay-dock" \
       "${PROFILE_DIR}/airootfs/usr/local/bin/okay-session" \
       "${PROFILE_DIR}/airootfs/usr/share/wayland-sessions/okay-de.desktop"

echo "==> Kontrola dowiazan symbolicznych w airootfs"
# Profil musi zawierac prawdziwe symlinki (usługi, maski /dev/null, localtime, resolv.conf).
# Kopiowanie przez zip/Windows/exFAT zamienia je w zwykle pliki - wtedy przerywamy build.
for link in etc/localtime etc/resolv.conf etc/systemd/system/default.target \
            etc/systemd/system/sddm.service etc/systemd/system/display-manager.service \
            etc/systemd/system/multi-user.target.wants/NetworkManager.service; do
    if [[ ! -L "${PROFILE_DIR}/airootfs/${link}" ]]; then
        echo "Blad: airootfs/${link} nie jest dowiazaniem symbolicznym." >&2
        echo "Profil zostal skopiowany bez symlinkow - przywroc je (np. z repozytorium git) przed budowaniem." >&2
        exit 1
    fi
done

echo "==> Sprawdzanie systemu plikow i miejsca na dysku dla: ${WORK_DIR}"
if ! touch "${PROFILE_DIR}/.write_test" 2>/dev/null; then
    echo "Blad: System plikow w ${PROFILE_DIR} jest tylko do odczytu (Read-only file system)." >&2
    echo "Sprawdz 'dmesg | tail', 'df -h' oraz 'fsck' na hoscie budujacym (VM/dysk)." >&2
    exit 1
fi
rm -f "${PROFILE_DIR}/.write_test"

if command -v findmnt >/dev/null 2>&1 && [[ -d "${WORK_DIR}" ]]; then
    findmnt -R -n -o TARGET "${WORK_DIR}" 2>/dev/null | sort -r | while IFS= read -r mnt; do
        [[ -n "${mnt}" ]] && umount -lf "${mnt}" 2>/dev/null || true
    done
fi

FREE_MB="$(df -Pm "${PROFILE_DIR}" | awk 'NR==2 {print $4}')"
if [[ -n "${FREE_MB}" && "${FREE_MB}" -lt 12288 ]]; then
    echo "Ostrzezenie: Malo wolnego miejsca (${FREE_MB} MB) w ${PROFILE_DIR}. Budowa ISO zwykle wymaga min. 12-20 GB." >&2
fi

echo "==> Czyszczenie katalogu roboczego: ${WORK_DIR}"
rm -rf "${WORK_DIR}"
mkdir -p "${OUT_DIR}"

echo "==> Budowanie obrazu ISO OKsavi Linux do katalogu: ${OUT_DIR}"
echo "==> Lokalne repo pacmana z pakietami OKsavi"
LOCAL_REPO="$(dirname "${PROFILE_DIR}")/repo"
rm -f "${LOCAL_REPO}"/oksavi.{db,files}*
repo-add -q "${LOCAL_REPO}/oksavi.db.tar.gz" "${LOCAL_REPO}"/*.pkg.tar.zst
PACMAN_CONF="$(mktemp)"
sed "s|@REPO@|${LOCAL_REPO}|" "${PROFILE_DIR}/pacman.conf" > "${PACMAN_CONF}"

mkarchiso -v -C "${PACMAN_CONF}" -w "${WORK_DIR}" -o "${OUT_DIR}" "${PROFILE_DIR}"

echo "==> Gotowe! Obraz ISO znajduje sie w: ${OUT_DIR}"
ls -lh "${OUT_DIR}"/*.iso
