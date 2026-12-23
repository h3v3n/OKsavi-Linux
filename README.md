# OKsavi Linux

> **Alpha, instalator kasuje cały dysk.**
> Nie instaluj obok innego systemu ani na dysku z ważnymi danymi. Nie ma partycjonowania ręcznego,
> dual-boot ani szyfrowania. Testowane tylko w maszynie wirtualnej (UEFI), nie na prawdziwym sprzęcie.

Dystrybucja oparta na Arch Linux: jądro linux-lts, Btrfs z migawkami, KDE Plasma i cztery narzędzia
(Poligraf, Adopcja, Dubler, Intencje). Gotowego obrazu ISO na razie nie udostępniamy.

## Co jest w repozytorium

* `profil/` – profil archiso (na bazie `releng`) z instalatorem `oksavi-install`; tylko płyta startowa,
* `narzedzia/` – źródła wszystkich pakietów OKsavi: Poligraf, Adopcja, Dubler, Intencje,
  Aktualizacje OKsavi, `oksavi-apps` (powitanie, instalator przeglądarek), `oksavi-settings`
  (ustawienia, motyw, grafiki, skrypty), `oksavi-keyring` (miejsce na klucz repozytorium) i `yay`,
* `tools/pakiety` – lista pakietów, `tools/paczki.sh` – buduje je do `repo/`,
* `tools/repo.sh` – buduje i podpisuje repozytorium pacmana.

## Budowanie ISO

Potrzebny jest Arch Linux (najlepiej maszyna wirtualna) z pakietami `archiso`, `base-devel` i `rust`.

    tools/paczki.sh                  # jako zwykły użytkownik; wypisze brakujące zależności
    cd profil && sudo ./build.sh

Instalator potrzebuje internetu, żeby pobrać pulpit.

## Repozytorium pacmana i klucz

Adres projektu jest w `REPO_URL` w `narzedzia/oksavi-settings/pliki/usr/lib/oksavi/setup-oksavi.py`.

1. `tools/repo.sh ODCISK_KLUCZA` – zapisuje `klucze/oksavi.asc` (klucz publiczny), buduje i podpisuje pakiety.
2. Publikacja plików z `out/repo/`:

       gh release create repo --repo h3v3n/OKsavi-Linux --title "Repozytorium pacmana" --notes "Pliki dla pacmana"
       gh release upload repo out/repo/* --repo h3v3n/OKsavi-Linux --clobber

3. Dopiero potem zbuduj ISO. Z `klucze/oksavi.asc` system po instalacji ma repozytorium włączone;
   bez klucza sekcja `[oksavi]` w `/etc/pacman.conf` jest zakomentowana
   (włącza ją `sudo oksavi-repo klucz oksavi.asc`).

Nowa wersja pakietu: podbij `pkgrel` lub `pkgver` w jego `contrib/PKGBUILD`, powtórz kroki 1 i 2.
Klucza prywatnego nigdy nie dodawaj do repozytorium.

## Licencja

GPL-3.0-or-later, zobacz `LICENSE`. Profil wywodzi się z [archiso](https://gitlab.archlinux.org/archlinux/archiso).
