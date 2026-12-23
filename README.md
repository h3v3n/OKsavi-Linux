# OKsavi Linux

> **Alpha, instalator kasuje cały dysk.**
> Nie instaluj obok innego systemu ani na dysku z ważnymi danymi. Nie ma partycjonowania ręcznego,
> dual-boot ani szyfrowania. Testowane tylko w maszynie wirtualnej (UEFI), nie na prawdziwym sprzęcie.

Dystrybucja oparta na Arch Linux: jądro linux-lts, Btrfs z migawkami, KDE Plasma i cztery narzędzia
(Poligraf, Adopcja, Dubler, Intencje). Gotowego obrazu ISO na razie nie udostępniamy.

## Co jest w repozytorium

* `profil/` – profil archiso (na bazie `releng`) z instalatorem `oksavi-install`,
* `narzedzia/` – źródła Poligrafu, Adopcji, Dublera i Intencji,
* `tools/paczki.sh` – buduje z nich paczki do `repo/` (bez roota),
* `tools/repo.sh` – buduje i podpisuje repozytorium pacmana z narzędziami.

## Budowanie ISO

Potrzebny jest Arch Linux (najlepiej maszyna wirtualna) z pakietami `archiso` i `rust`.
Najpierw paczki narzędzi (jako zwykły użytkownik), potem obraz (`build.sh` wymaga roota).

    tools/paczki.sh
    cd profil && sudo ./build.sh

Instalator potrzebuje internetu, żeby pobrać pulpit.

## Repozytorium pacmana

Adres projektu jest w `REPO_URL` w `profil/airootfs/usr/local/share/oksavi/setup-oksavi.py`.
ISO dostaje repozytorium pacmana tylko wtedy, gdy istnieje `klucze/oksavi.asc` (klucz publiczny).

    tools/repo.sh ODCISK_KLUCZA
    gh release create repo --repo h3v3n/OKsavi-Linux --title "Repozytorium pacmana" --notes "Pliki dla pacmana"
    gh release upload repo out/repo/* --repo h3v3n/OKsavi-Linux --clobber

Pliki muszą być opublikowane przed wydaniem ISO z kluczem, inaczej `pacman -Syu` kończy się błędem.
Klucza prywatnego nigdy nie dodawaj do repozytorium.

## Licencja

GPL-3.0-or-later, zobacz `LICENSE`. Profil wywodzi się z [archiso](https://gitlab.archlinux.org/archlinux/archiso).
