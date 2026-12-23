# Testy do uruchomienia w maszynie wirtualnej

> **Stan na 2026-12-23:** scenariusze przeszły w VM z oficjalnym obrazem Arch (Btrfs).
> Skrypt: `testy/poligraf.sh`, `testy/poligraf-podmiana.sh` w katalogu `oksavi-vm` obok repozytoriów, uruchamiany przez
> `oksavi-vm/tools/run.sh`.

Te scenariusze wymagają roota (sudo, pacman) i **nie były uruchamiane na hoście
deweloperskim**. Uruchamiaj je w jednorazowej VM z Arch/Oksavi, jako zwykły użytkownik z sudo.

## 1. Instalacja tylko zeskanowanych bajtów (TOCTOU)

Logika weryfikacji jest testowana bez roota (`a_package_swapped_after_the_scan_is_not_installed`).
W VM sprawdzamy prawdziwą ścieżkę przez sudo.

1. `poligraf install <mała-paczka-aur>`. Gdy pojawi się pytanie „Zainstalować?” (albo przy
   pierwszej instalacji, przed potwierdzeniem), w drugim terminalu nadpisz plik:
   `cp /dev/null ~/.cache/poligraf/<base>.out/<paczka>.pkg.tar.zst`
2. Potwierdź.

Oczekiwany wynik: komunikat „… zmienił się po skanowaniu (sha256 …); nic nie instaluję”,
`pacman -Q <paczka>` pokazuje stan sprzed próby, a `/var/cache/poligraf/` nie zawiera
katalogów `stage.*`.

3. Powtórz bez podmiany pliku.

Oczekiwany wynik: paczka zainstalowana, `/var/cache/poligraf/` bez katalogów `stage.*`.
