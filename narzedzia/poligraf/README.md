# poligraf

Strażnik budowania paczek z AUR dla Oksavi Linux. Porównuje „odcisk zachowania” nowej wersji
paczki (ścieżki trwałości, setuid, capabilities, skrypt `.INSTALL`, domeny źródeł, opiekun)
z poprzednią i zatrzymuje instalację, gdy pojawi się coś nowego.

## Użycie

```
poligraf install <paczka>...   # zbuduj w piaskownicy, porównaj, zainstaluj
poligraf install --ask <paczka>...  # sprawdź też zależności z AUR i zawsze pytaj
poligraf check <paczka>...     # to samo bez instalacji i bez zapisu stanu
poligraf info <paczka>...      # metadane i domeny źródeł (bez budowania)
poligraf scan <plik.pkg.tar.zst> [--baseline <stara.pkg.tar.zst>]
poligraf status | forget <pkgbase>
```

`install --ask` (tak instaluje przeglądarki instalator OKsavi) najpierw pokazuje wybraną
paczkę i jej brakujące zależności z AUR: wersję, opiekuna, źródła, zmiany w metadanych.
Przed budowaniem pyta `Zbudować? [t/N]`, a przed każdą instalacją `Zainstalować? [t/N]`, także
przy zielonym wyniku. Domyślna odpowiedź to „nie”; bez terminala nic się nie buduje.

`scan` uruchamia tylko bramkę zachowania dla gotowego pliku paczki. Bez `--baseline`
linią bazową jest wersja zainstalowana (lokalna baza pacmana), a jeśli jej nie ma, zgłaszane
są wszystkie ryzykowne cechy. Kod wyjścia: 0 oznacza ZIELONY, 1 CZERWONY, 2 błąd. Nie wymaga
roota.

Zmienna `POLIGRAF_AUR_URL` wskazuje inny serwer niż AUR (lustro, testy). Poligraf wypisuje
wtedy ostrzeżenie.

## Co jest porównywane

* Nowe pliki w miejscach, które same uruchamiają kod (systemd, hooki pacmana, autostart, cron,
  udev, PAM, powłoki, initramfs, `/usr/local` i inne), oraz **zmiana treści** plików już tam
  obecnych. Dowiązanie w takim miejscu obejmuje też to, na co wskazuje. Z plików ELF (np.
  modułów PAM) zapamiętywany jest tylko fakt, że to ELF, bo różnią się w każdej wersji.
* Nowe setuid, setgid i capabilities. Nagłówki archiwum czyta libarchive, czyli ta sama
  biblioteka co w pacmanie.
* Każda zmiana w `.INSTALL`, także w komentarzach: w heredocu linia z `#` może wykonać kod.
* Skąd są źródła: domena, a na wspólnych serwisach (GitHub, GitLab, SourceForge…) też
  właściciel, np. `github.com/ktos`.

**Nie jest sprawdzane**, co robi zwykły program z paczki: zmieniony `/usr/bin/x` jest ZIELONY.
Dlatego przy każdym zielonym wyniku stoi: „Instalacja nie robi niczego podejrzanego. Samych
programów nie oceniam.”

**ŻÓŁTY** (uwaga, niczego nie blokuje): źródło bez sumy kontrolnej (`SKIP`), poza źródłami git.
Właściciel serwera może wtedy podmienić plik bez zmiany w PKGBUILD.

Poligraf nie jest antywirusem.

## Piaskownica budowania

Wszystkie uruchomienia `makepkg` idą przez bubblewrap i **żadne nie ma sieci**
(`--unshare-net`). `/` jest tylko do odczytu, a `/home`, `/root`, `/run` i `/tmp` są
zasłonięte pustym tmpfs. Dzięki temu gniazda D-Bus, Wayland i X11 są niewidoczne, bo przestrzeń
nazw sieci nie blokuje gniazd unix w systemie plików.

| Katalog | Montowanie | Zawartość |
|---|---|---|
| `<repo>` (PKGBUILD, startdir) | tylko do odczytu | sklonowane repozytorium AUR |
| `<repo>.build` = `BUILDDIR` | zapis | wyłącznie `<pkgbase>/src` (`$srcdir`) i `<pkgbase>/pkg` (`$pkgdir`) |
| `<repo>.out` = `PKGDEST`, `SRCPKGDEST`, `LOGDEST` | zapis | gotowa paczka |
| `<repo>.src` = `SRCDEST` | zapis | świeża kopia pobranych źródeł i luster git, tworzona od nowa przed każdym budowaniem |
| `<repo>.dl` | niewidoczny | oryginały pobranych źródeł; tylko tu działają git i pobieranie poza piaskownicą |

Ograniczenia, czyli czego nie da się zrobić i dlaczego:

* **Osobne bindy dla samych `$srcdir` i `$pkgdir` są niemożliwe.** Przed `package()`
  makepkg wykonuje `rm -rf "$pkgdirbase"` i zakłada katalog od nowa, a usunięcie punktu
  montowania kończy się błędem EBUSY. makepkg odmawia też startu, gdy `BUILDDIR` i `PKGDEST`
  nie są zapisywalne. Dlatego zapisywalne są trzy katalogi obok repozytorium, a nie ono samo.
  Zawierają tylko produkty budowania i poligraf niczego z nich nie wykonuje. Co zostanie
  zainstalowane, rozstrzyga skan paczki z `<repo>.out`.
* **makepkg nie może mieć sieci „tylko na pobieranie”.** Zanim cokolwiek pobierze, wczytuje
  (`source`) PKGBUILD, więc kod najwyższego poziomu PKGBUILD miałby sieć. Dlatego źródła pobiera
  sam poligraf, bez kodu PKGBUILD, na podstawie `.SRCINFO` wygenerowanego offline.
  Obsługiwane są pliki `http(s)://` i repozytoria git (`git clone --mirror`, z
  `GIT_ALLOW_PROTOCOL=https:http:git`, co blokuje transport `ext::` uruchamiający polecenia).
  Nazwy plików są takie jak w `get_filename` z libmakepkg. Nazwy z `/` lub `..` są odrzucane.
  Dopiero potem `makepkg --verifysource --holdver` sprawdza sumy kontrolne bez sieci.
  Inne protokoły (svn, hg, bzr, fossil, ftp) są odrzucane z komunikatem.

## Instalacja: tylko to, co zeskanowano

* Skaner pracuje na prywatnej kopii paczki (katalog tymczasowy 0700) i liczy jej sha256.
  Nagłówki i rozpakowane drzewo pochodzą więc z tych samych bajtów.
* Przed instalacją paczka jest kopiowana jako root do nowego katalogu
  `/var/cache/poligraf/stage.XXXXXXXX` (root, 0700). Tam jej sha256 jest porównywane z
  wartością ze skanu. Niezgodność przerywa instalację. Dopiero potem uruchamia się
  `sudo pacman -U -- <kopie>`, a katalog jest usuwany.
* Nazwy przekazywane do pacmana (`-S`, `-T`, `-U`) zawsze idą po `--`. Zależności pochodzą
  z PKGBUILD, a `makedepends=('--overwrite=/*')` musi pozostać nazwą, nie opcją.

## Testy

`cargo test` nie wymaga roota. Testy piaskownicy uruchamiają prawdziwe `bwrap` i `makepkg`
jako zwykły użytkownik, a gdy któregoś narzędzia brakuje, są pomijane. Scenariusze wymagające
roota (sudo, pacman) są opisane w [TESTY-VM.md](TESTY-VM.md).
