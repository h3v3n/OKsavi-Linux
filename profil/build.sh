#!/usr/bin/env bash

set -euo pipefail

if [[ $EUID -ne 0 ]]; then
    echo "Blad: uruchom skrypt jako root (sudo ./build.sh)"
    exit 1
fi

PROFILE_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WORK_DIR="${PROFILE_DIR}/work"
OUT_DIR="${PROFILE_DIR}/out"
APPS_DIR="${PROFILE_DIR}/apps"
BIN_DIR="${PROFILE_DIR}/airootfs/usr/local/bin"

run_as_builder() {
    local cmd="export PATH=\"\$HOME/.cargo/bin:\$PATH\"; $1"
    if [[ -n "${SUDO_USER:-}" && "${SUDO_USER}" != "root" ]]; then
        sudo -u "${SUDO_USER}" -H bash -lc "${cmd}"
    else
        bash -lc "${cmd}"
    fi
}

echo "==> Przygotowywanie aplikacji graficznych OKsavi"
if [[ -f "${APPS_DIR}/Cargo.toml" ]]; then
    if ! run_as_builder "command -v cargo" >/dev/null 2>&1; then
        echo "==> Instalowanie pakietu rust (jesli dostepny)"
        pacman -S --needed --noconfirm rust || true
    fi
    if run_as_builder "command -v cargo" >/dev/null 2>&1; then
        echo "==> Kompilowanie aplikacji Rust"
        if ! run_as_builder "cargo build --release --manifest-path '${APPS_DIR}/Cargo.toml'"; then
            echo "Blad: Nie udalo sie skompilowac aplikacji Rust (oksavi-browser-installer / oksavi-welcome)." >&2
            exit 1
        fi
        install -Dm755 "${APPS_DIR}/target/release/oksavi-browser-installer" "${BIN_DIR}/oksavi-browser-installer"
        install -Dm755 "${APPS_DIR}/target/release/oksavi-welcome" "${BIN_DIR}/oksavi-welcome"
    else
        echo "Blad: Brak narzedzia cargo na hoscie budujacym - nie mozna skompilowac oksavi-browser-installer." >&2
        exit 1
    fi
fi

echo "==> Przygotowywanie pakietu binarnego yay dla AUR"
# Przypieta wersja yay. Przy zmianie wersji zaktualizuj OBIE sumy:
#  - YAY_TARBALL_SHA256: suma archiwum (zgodna z "digest" na stronie wydania GitHub),
#  - YAY_BINARY_SHA256:  suma rozpakowanej binarki (pozwala pominac pobieranie, gdy jest juz poprawna).
YAY_VERSION="13.1.0"
YAY_URL="https://github.com/Jguer/yay/releases/download/v${YAY_VERSION}/yay_${YAY_VERSION}_x86_64.tar.gz"
YAY_TARBALL_SHA256="18acab0ff3aa3927eba21cd774bac52cfd6dd366dc68b0d1a12b10120190cd3c"
YAY_BINARY_SHA256="1364cf692b2596c7c2d898c8fda32c07de7e7e6dec89e79212a1ba907655cc28"
YAY_DST="${PROFILE_DIR}/airootfs/usr/bin/yay"

if [[ -f "${YAY_DST}" ]] && [[ "$(sha256sum "${YAY_DST}" | cut -d' ' -f1)" == "${YAY_BINARY_SHA256}" ]]; then
    echo "==> yay ${YAY_VERSION} jest juz obecny i ma poprawna sume SHA256."
else
    YAY_TMP="$(mktemp -d)"
    if ! curl -fsSL --retry 3 "${YAY_URL}" -o "${YAY_TMP}/yay.tar.gz"; then
        rm -rf "${YAY_TMP}"
        echo "Blad: Nie udalo sie pobrac yay ${YAY_VERSION} z ${YAY_URL}." >&2
        exit 1
    fi
    if ! printf '%s  %s\n' "${YAY_TARBALL_SHA256}" "${YAY_TMP}/yay.tar.gz" | sha256sum -c --quiet -; then
        rm -rf "${YAY_TMP}"
        echo "Blad: Suma SHA256 archiwum yay nie zgadza sie z oczekiwana - przerwano." >&2
        exit 1
    fi
    tar -xzf "${YAY_TMP}/yay.tar.gz" -C "${YAY_TMP}"
    YAY_BIN="$(find "${YAY_TMP}" -type f -name yay -perm -111 | head -n1)"
    if [[ -z "${YAY_BIN}" ]] || [[ "$(sha256sum "${YAY_BIN}" | cut -d' ' -f1)" != "${YAY_BINARY_SHA256}" ]]; then
        rm -rf "${YAY_TMP}"
        echo "Blad: Binarka yay w archiwum nie istnieje lub ma nieprawidlowa sume SHA256." >&2
        exit 1
    fi
    install -Dm755 "${YAY_BIN}" "${YAY_DST}"
    rm -rf "${YAY_TMP}"
    echo "==> yay ${YAY_VERSION} pobrany i zweryfikowany (SHA256)."
fi

# Probne ISO: OKay DE nie jest dolaczone (sekcja pobierania i kompilacji usunieta, jest w pierwszym commicie).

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

echo "==> Repozytorium Oksavi dla zainstalowanego systemu"
KEY_FILE="$(dirname "${PROFILE_DIR}")/klucze/oksavi.asc"
KEYRING_DIR="${PROFILE_DIR}/airootfs/usr/share/pacman/keyrings"
rm -f "${KEYRING_DIR}"/oksavi.gpg "${KEYRING_DIR}"/oksavi-trusted
if [[ -f "${KEY_FILE}" ]] && ! grep -q '^REPO_URL = .*UZUPELNIJ' "${PROFILE_DIR}/airootfs/usr/local/share/oksavi/setup-oksavi.py"; then
    FPR="$(gpg --show-keys --with-colons "${KEY_FILE}" | awk -F: '$1 == "fpr" { print $10; exit }')"
    [[ -n "${FPR}" ]] || { echo "Blad: ${KEY_FILE} nie jest kluczem publicznym." >&2; exit 1; }
    mkdir -p "${KEYRING_DIR}"
    cp "${KEY_FILE}" "${KEYRING_DIR}/oksavi.gpg"
    echo "${FPR}:4:" > "${KEYRING_DIR}/oksavi-trusted"
    echo "==> Klucz repozytorium: ${FPR}"
else
    echo "==> UWAGA: brak klucze/oksavi.asc lub adresu REPO_URL - obraz bez repozytorium Oksavi."
fi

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
echo "==> Lokalne repo pacmana z narzedziami Oksavi (poligraf, adopcja, dubler, intencje)"
LOCAL_REPO="$(dirname "${PROFILE_DIR}")/repo"
rm -f "${LOCAL_REPO}"/oksavi.{db,files}*
repo-add -q "${LOCAL_REPO}/oksavi.db.tar.gz" "${LOCAL_REPO}"/*.pkg.tar.zst
PACMAN_CONF="$(mktemp)"
sed "s|@REPO@|${LOCAL_REPO}|" "${PROFILE_DIR}/pacman.conf" > "${PACMAN_CONF}"

mkarchiso -v -C "${PACMAN_CONF}" -w "${WORK_DIR}" -o "${OUT_DIR}" "${PROFILE_DIR}"

echo "==> Gotowe! Obraz ISO znajduje sie w: ${OUT_DIR}"
ls -lh "${OUT_DIR}"/*.iso
