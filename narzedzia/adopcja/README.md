# adopcja — ręczne instalacje jako paczki pacmana

Część **Oksavi Linux**. `adopcja` wykrywa pliki zainstalowane poza pacmanem
(`make install`, skrypty `.sh`, ręcznie wrzucone binarki) i „adoptuje” je:
buduje z nich prawidłową paczkę `.pkg.tar.zst` i rejestruje ją w lokalnej
bazie pacmana (`pacman -U --dbonly`). Później usuwa się je zwykłym
`pacman -R`.

```sh
$ sudo adopcja run -- make install
adopcja: uruchamiam: make install
adopcja: wykryto 4 plików (kandydat #3):
    /usr/local/bin/foo
    /usr/local/lib/libfoo.so
    /usr/local/lib/libfoo.so.1
    /usr/local/share/foo/data.txt
Zaadoptować jako adopcja-foo 1.2-1? [T/n]
Zbudowano /var/lib/adopcja/packages/adopcja-foo-1.2-1-x86_64.pkg.tar.zst (4 plików, 1234 B).
✓ Zaadoptowano adopcja-foo 1.2-1. Usuwanie: sudo pacman -R adopcja-foo
```

## Komendy

| Komenda | Opis |
|---|---|
| `adopcja daemon` | nasłuch fanotify (root; zwykle przez `adopcja.service`) |
| `adopcja list` | kandydaci (ID, nazwa, proces, liczba plików, ścieżki) i zaadoptowane paczki |
| `adopcja inspect <id>` | pełna lista plików kandydata, z oznaczeniem tych, które zostaną pominięte |
| `adopcja adopt <id> [--name N] [--version V]` | budowa paczki i rejestracja w pacmanie |
| `adopcja ignore <id>` | odrzucenie kandydata |
| `adopcja run [-y] [--no-adopt] [--name N] [--version V] -- <polecenie…>` | śledzenie jednego polecenia, bez daemona |
| `adopcja resolve <paczka>` | usunięcie zaadoptowanej paczki z bazy pacmana; pliki zostają na dysku |

Opcje globalne: `--root` (chroot, testy), `--config`, `--pacman`.

Nazwa domyślna to `adopcja-<nazwa>`, gdzie nazwa i wersja są zgadywane
z katalogu roboczego procesu (`~/src/foo-1.2/build` → `foo` `1.2`). Gdy
wersji nie ma, używana jest data (`20261220`). Wersja `1.2` oznacza
`1.2-1`. Adopcja odmawia, jeśli paczka o tej nazwie już jest w bazie.

## Przejście na prawdziwą paczkę (`resolve`)

Gdy program zainstalowany ręcznie i zaadoptowany jako `adopcja-foo` pojawi
się w repozytorium (albo w AUR):

1. `sudo adopcja resolve adopcja-foo` wykonuje `pacman -R --dbonly`. Wpis
   znika z bazy pacmana, pliki zostają na dysku bez właściciela, a zapis
   znika z `adopted.json`. Działa tylko dla paczek z `adopted.json`. Zwykłej
   paczki z repozytorium `resolve` nie dotknie, bo osierociłoby to jej pliki.
2. `sudo pacman -S foo`. Jeśli prawdziwa paczka instaluje pliki w tych samych
   miejscach (np. `/usr/local` vs `/usr`, zwykle różnych), pacman wypisze
   konflikty. Usuń stare pliki (lista: `adopcja list` przed krokiem 1 albo
   paczka w `/var/lib/adopcja/packages/`) albo użyj `--overwrite <ścieżka>`.
3. Pozostałe stare pliki usuń ręcznie albo pozwól daemonowi je zignorować.
   Nie są nowymi zapisami, więc nie staną się kandydatami.

Bez `resolve` (samo `pacman -R adopcja-foo`) pacman usunąłby pliki z dysku.

## Jak to działa

### Daemon (fanotify)
* fanotify w trybie FID (`FAN_REPORT_DFID_NAME`, jądro ≥ 5.9) z
  `FAN_MARK_FILESYSTEM` na systemach plików `/usr`, `/etc` i `/opt`.
  Zdarzenia: `FAN_CREATE` (także dowiązania symboliczne), `FAN_MOVED_TO`,
  `FAN_ATTRIB` i `FAN_CLOSE_WRITE`. Katalog przeniesiony do drzewa jednym
  `rename` jest przeglądany w całości. Uchwyt katalogu jest zamieniany na
  ścieżkę przez `open_by_handle_at`. To jedyny kod `unsafe` i jest
  wydzielony do crate'a [fid/](fid/src/lib.rs). Główny crate ma
  `unsafe_code = "forbid"`. Ścieżki są filtrowane prefiksem katalogu
  i wzorcami wykluczeń: pliki tymczasowe, cache, `ld.so.cache`, moduły
  jądra, stan usług w `/etc` (lista w [contrib/adopcja.toml](contrib/adopcja.toml)).
* **Ignorowanie pacmana:** zdarzenia są pomijane, gdy proces sprawczy
  należy do drzewa procesów menedżera pakietów (`pacman`/`makepkg`/`yay`/
  `paru`/…, lista w konfiguracji). Flaga jest nadawana przy `exec` i
  dziedziczona przy `fork` (proc connector). Zostaje więc także dla haka,
  który odłączył się jako demon i został przepięty pod PID 1, oraz po
  zakończeniu pacmana. Istnienie `db.lck` nie ma znaczenia: ręczna
  instalacja w trakcie transakcji pacmana nie ginie. Bez proc connector
  sprawdzany jest łańcuch przodków w `/proc`.
  Pliki należące do jakiejkolwiek paczki są odrzucane przy zamykaniu sesji
  na podstawie indeksu z `/var/lib/pacman/local/*/files`. Indeks jest
  odświeżany, gdy baza się zmieni.
* **Autorstwo:** daemon prowadzi tablicę procesów zasilaną z proc connector
  (netlink `CN_PROC`: fork, exec, exit). Polecenie, katalog roboczy
  i rodzic są zapamiętywane w chwili `exec`, a zakończone procesy są
  pamiętane jeszcze 2 min. Zdarzenie fanotify jest więc przypisywane do
  łańcucha procesów nawet wtedy, gdy `install` zakończył się, zanim daemon
  je odczytał. Zdarzenia procesów są przetwarzane przed zdarzeniami plików.
* **Sesje:** zapisy są grupowane po **grupie procesów** (PGID). Powłoka
  nadaje ją każdemu zadaniu, więc `make install` razem z wywoływanymi `sh`
  i `install` to jedna sesja. Sesja zamyka się po `idle_timeout_secs`
  (domyślnie 10 s) bez zapisów. Lider grupy (np. `make`) daje polecenie
  i katalog roboczy do opisu i zgadywania nazwy.
* **Siatka bezpieczeństwa:** po zamknięciu sesji przeglądane są katalogi,
  w których coś zapisała, w poszukiwaniu pozycji o świeżym ctime. Pomaga
  to np. po przepełnieniu kolejki fanotify.

* **Pozostałości:** wykluczenia ogólne (`**/*.pyc`, `**/__pycache__/**`, `**/*.cache`,
  `**/*.tmp`…) same nie tworzą kandydata. Jeśli jednak taki plik leży w katalogu, który nie
  należy do żadnej paczki i dostał pliki z tej instalacji, trafia do kandydata. To samo
  dotyczy bajtkodu instalowanych modułów Pythona i pustych katalogów. Dzięki temu po
  `pacman -R` nic nie zostaje. Pliki, które program utworzy **później**, do paczki nie należą.

### `adopcja run`
Przed uruchomieniem polecenia tworzony jest plik-znacznik. Po zakończeniu
szukane są pliki i dowiązania o ctime ≥ ctime znacznika. ctime zmienia się
przy utworzeniu, zapisie, `rename` i `chmod`, a nie da się go ustawić przez
`touch`. Ta metoda nie potrzebuje fanotify i łapie wszystko: dowiązania,
przeniesienia, pliki z `install -D`. Polecenie zakończone błędem zostawia
kandydata bez automatycznej adopcji i przekazuje kod wyjścia dalej.

### Paczka
* `.PKGINFO` (`pkgname`, `pkgbase`, `pkgver`, `pkgdesc` z pochodzeniem,
  `builddate`, `packager`, `size`, `arch`, `license`, `xdata = pkgtype=pkg`),
* `.MTREE` (gzip) z `mode`/`uid`/`gid`/`time`/`size`/`md5digest`/
  `sha256digest`/`link`. Na tej podstawie `pacman -Qkk` sprawdza pliki,
* pliki z oryginalnymi uprawnieniami (także setuid), właścicielem i mtime,
  dowiązania jako dowiązania, wszystkie katalogi nadrzędne,
* zstd w czystym Ruście (`ruzstd`). Paczka zostaje w
  `/var/lib/adopcja/packages/` do ewentualnej ponownej instalacji.

## Pliki

| Ścieżka | Zawartość |
|---|---|
| `/etc/adopcja.toml` | konfiguracja ([contrib/adopcja.toml](contrib/adopcja.toml)) |
| `/var/lib/adopcja/pending.json` | kandydaci |
| `/var/lib/adopcja/adopted.json` | zaadoptowane paczki |
| `/var/lib/adopcja/packages/` | zbudowane paczki |

Daemon i CLI zmieniają stan pod wspólną blokadą `flock`. Zapisy są atomowe.

## Instalacja (Oksavi)

```sh
cd contrib && makepkg -si
sudo systemctl enable --now adopcja.service
```

`contrib/adopcja.service` ma hardening: `ProtectSystem=strict`,
`ProtectHome=read-only`, `PrivateTmp`, ograniczony zestaw uprawnień
(`CAP_SYS_ADMIN` dla fanotify, `CAP_DAC_READ_SEARCH` dla `open_by_handle_at`,
`CAP_NET_ADMIN` dla proc connector, `CAP_SYS_PTRACE` dla `/proc/<pid>/cwd`).

## Rozwój

```sh
cargo test                                   # testy jednostkowe + integracyjne
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Testy wymagające roota (fanotify, proc connector) są oznaczone `#[ignore]`.
Opis, jak je uruchomić w maszynie wirtualnej i jaki ma być wynik, jest w
[TESTY-VM.md](TESTY-VM.md).

Testy integracyjne działają na sztucznym systemie (`--root` w katalogu
tymczasowym). Jeśli w systemie są `pacman`, `fakeroot` i `bsdtar`, test
`real_pacman_registers_verifies_and_removes` wykonuje pełny cykl na
**prawdziwym pacmanie** z bazą w katalogu tymczasowym: `-U --dbonly`,
`-Qip`, `-Ql`, `-Qo` (każdy plik należy do paczki, plik obcy do żadnej),
`-Qkk` (0 zmienionych plików) i `-R`, który usuwa
zaadoptowane pliki. Prawdziwe `/usr` i `/var/lib/pacman` nie są dotykane.

## Ograniczenia MVP
* Systemy plików bez uchwytów plików (np. starszy tmpfs, niektóre FUSE)
  nie dają się oznaczyć w trybie FID. Daemon zgłasza wtedy błąd
  `fanotify_mark`.
* `adopcja run` przegląda całe obserwowane katalogi (`/usr/lib` to zwykle
  1–3 s).
* Bez proc connector (brak `CAP_NET_ADMIN`) zapisy procesów, które
  zakończyły się, zanim daemon odczytał zdarzenie, są grupowane po PID
  (bez informacji o poleceniu).
* Paczki nie mają zależności. Przy adopcji bibliotek warto potem
  przejrzeć `ldd`.
