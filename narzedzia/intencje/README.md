# intencje — koniec z ręcznym `pacdiff`

Część **Oksavi Linux**. Konfiguracja w `/etc` jest traktowana jako lista
decyzji użytkownika (*intencji*). Po aktualizacji pakietu nowe pliki domyślne
(`.pacnew`) dostają te decyzje automatycznie. Pytanie pada **tylko** o
pojedynczy klucz, który upstream zmienił w tym samym miejscu co Ty.

```
$ sudo intencje merge
/etc/pacman.conf.pacnew
  format: ini
  baza: cache: /var/cache/pacman/pkg/pacman-7.1.0-1-x86_64.pkg.tar.zst
  ✓ options.Color – Twoja zmiana nałożona automatycznie
  upstream zmienił 1 klucz(y)
  konflikty: 1

Konflikt w /etc/pacman.conf – klucz options.ParallelDownloads
  baza (stara domyślna): ParallelDownloads = 5
  Twoja wartość:         ParallelDownloads = 10
  nowa (upstream):       ParallelDownloads = 8
[t] Twoja / [n] nowa / [e] edytuj / [p] pomiń plik:
```

## Jak to działa

0. **Wykrywanie.** Pliki `.pacnew`/`.pacsave` są brane z
   `/var/log/pacman.log` (linie `warning: … installed as ….pacnew` /
   `saved as ….pacsave`), od pozycji zapisanej przy poprzednim przebiegu
   (`/var/lib/oksavi/pacman-log.json`, razem z listą jeszcze
   nierozstrzygniętych plików). Rotacja logu (inny i-węzeł albo krótszy
   plik) oznacza czytanie od początku. Przeszukiwanie `/etc` jest tylko
   awaryjne: bez pacman.log albo przy pierwszym uruchomieniu (brak zapisanej
   pozycji).
1. **Baza.** Ustalany jest pakiet właściciela (`pacman -Qo`) i wersja sprzed
   aktualizacji (`/var/log/pacman.log`). Stary plik domyślny jest wyciągany
   strumieniowo (zstd + tar, w czystym Ruście) z paczki w
   `/var/cache/pacman/pkg/`. Jeśli jej tam nie ma, używany jest magazyn baz,
   a w ostateczności Arch Linux Archive (z weryfikacją podpisu przez
   `pacman-key` *przed* użyciem pliku).
2. **Model bezstratny.** Trzy wersje (baza, Twój plik, `.pacnew`) są
   parsowane do modelu kluczy, który zachowuje komentarze, kolejność i
   formatowanie (`render(parse(x)) == x`).
3. **Delty.** Delta użytkownika (baza → Twój plik) jest porównywana z deltą
   upstreamu (baza → `.pacnew`). Rozłączne zmiany są scalane bez pytań.
   Ta sama zmiana po obu stronach nie jest konfliktem.
   **Twoje komentarze** (linie komentarza, których nie ma w bazie ani
   w `.pacnew`) przechodzą do wyniku. Trafiają nad klucz, który opisywały,
   także gdy upstream zmienił jego wartość. Gdy klucza już nie ma, trafiają
   za poprzedni klucz. Zakomentowany klucz to usunięcie klucza i obsługuje
   go silnik kluczy, nie przenoszenie komentarzy.
4. **Weryfikacja.** Wynik jest parsowany ponownie i porównywany z
   oczekiwanym stanem każdego klucza. Przy rozbieżności narzędzie przechodzi
   na scalanie tekstowe diff3.
5. **Zapis.** Atomowy, z zachowaniem uprawnień i właściciela. Katalog
   nadrzędny jest otwierany z `O_NOFOLLOW`. Plik tymczasowy powstaje przez
   `openat(O_EXCL|O_NOFOLLOW)` względem deskryptora tego katalogu, potem
   `chown` → `chmod` → `fsync` → `renameat` w obrębie tego samego
   deskryptora. Podmiana ścieżki w trakcie nie przekieruje więc zapisu.
   Jeśli plik jest dowiązaniem symbolicznym, zapis trafia do celu tylko wtedy,
   gdy ten leży w katalogu należącym do roota, bez prawa zapisu dla grupy
   i innych. W przeciwnym razie (np. dowiązanie do `/tmp` lub do katalogu
   użytkownika) narzędzie odmawia i zgłasza dowiązanie. Przed każdą zmianą
   powstaje automatyczny backup.

### Usprawnienia względem klasycznego 3-way merge

* **Magazyn baz** (`/var/lib/oksavi/base/`). Po scaleniu `.pacnew` zostaje
  zapamiętany jako baza na następny raz. Cache pacmana i sieć są potrzebne
  tylko przy pierwszym scaleniu.
* **Intencje jako zapasowa baza.** Intencja przechowuje także wartość
  domyślną z chwili decyzji. Gdy bazy nie da się odtworzyć, intencje są
  nakładane na `.pacnew`. Konflikt powstaje tylko tam, gdzie upstream
  zmienił wartość domyślną klucza z intencji.
* **Zakomentowane wartości domyślne** (`#Color`, `#Port 22`, `#[multilib]`).
  Włączenie klucza odkomentowuje linię w miejscu, a usunięcie ją komentuje.
  Plik wygląda tak, jakbyś edytował go ręcznie.
* **Pozycja nowych kluczy.** Klucz trafia za ten sam sąsiedni klucz, za
  którym stał w Twoim pliku.

## Obsługiwane formaty

| Format | Pliki | Uwagi |
|---|---|---|
| `ini` | `pacman.conf`, jednostki systemd, `/etc/systemd/*.conf`, `*.ini` | klucze bez wartości, powtarzalne klucze, wyłączone sekcje |
| `sshd` | `sshd_config`, `ssh_config`, `*.d/` | klucze bez rozróżniania wielkości liter, bloki `Match`/`Host` jako sekcje |
| `key-value` | `locale.gen`, pliki `klucz = wartość` | |
| `shell` | `makepkg.conf`, `mkinitcpio.conf`, `/etc/default/*` | wieloliniowe tablice i napisy, `export` |
| `toml` | `*.toml` | `toml_edit`, komentarze i dekoracje zachowane |
| `json` | `*.json` | kolejność kluczy i wcięcie zachowane |
| `text` | wszystko inne | diff3 (`diffy`), bez intencji |

Format jest rozpoznawany po nazwie i ścieżce, a w ostateczności po treści.

## Komendy

```sh
intencje scan                         # wykryte .pacnew/.pacsave (format, pakiet, liczba intencji)
sudo intencje merge                   # scal wszystko, pytaj tylko o konflikty
intencje merge --dry-run              # pokaż diff wyniku, nic nie zapisuj (bez roota)
sudo intencje merge /etc/pacman.conf  # tylko jeden plik
sudo intencje merge --strategy mine   # bez pytań: w konfliktach zostaw swoje (upstream | skip)
intencje list [/etc/pacman.conf]      # zapisane intencje z datami
intencje export -o moje.toml          # przenieś decyzje na nową maszynę…
sudo intencje apply moje.toml         # …i nałóż je tam (też --dry-run)
intencje rollback --list              # kopie zapasowe
sudo intencje rollback [ID]           # cofnij ostatnią (lub wskazaną) zmianę
intencje hook [--install]             # hook ALPM
```

Kody wyjścia: `0` OK, `1` błąd, `2` są pliki czekające na decyzję.
W trybie `--hook` kod wyjścia jest zawsze `0`.

Opcje globalne: `--root` (chroot, testy), `--pacman`, `--archive-url`,
`--offline`, `--no-verify`.

## Hook pacmana

`contrib/90-oksavi-intencje.hook` (pakiet instaluje go do
`/usr/share/libalpm/hooks/`) uruchamia `intencje merge --hook` po każdej
transakcji (`PostTransaction`). Tryb hooka nigdy nie pyta. Pliki bez
konfliktów są scalane od razu. Pliki z konfliktami zostają z `.pacnew`, a
narzędzie wypisuje prośbę o uruchomienie `sudo intencje merge`. Pliki
`.pacsave` są tylko zgłaszane.

## Pliki na dysku

| Ścieżka | Zawartość |
|---|---|
| `/etc/oksavi/intents/<ścieżka>.toml` | intencje, np. `/etc/oksavi/intents/etc/pacman.conf.toml` |
| `/var/lib/oksavi/base/<ścieżka>` | baza na następne scalenie |
| `/var/lib/oksavi/pacman-log.json` | pozycja w pacman.log i nierozstrzygnięte pliki |
| `/var/lib/oksavi/backups/<id>/` | kopie zapasowe + `manifest.toml` |
| `/var/cache/oksavi/pkg/` | paczki pobrane z ALA (tylko zweryfikowane) |

Pliki intencji i baz nigdy nie mają szerszych uprawnień niż sam plik
konfiguracyjny (`tryb & 0644`). Katalogi stanu mają `0700`.

Przykładowy plik intencji:

```toml
# Intencje użytkownika dla /etc/pacman.conf — generowane przez `intencje`.
path = "/etc/pacman.conf"
format = "ini"
updated = "2026-12-20T15:10:58Z"

[[intent]]
key = ["options", "ParallelDownloads"]
action = "set"
value = ["10"]
raw = ["ParallelDownloads = 10"]
default = ["5"]
after = ["options", "Color"]
recorded = "2026-12-20T15:10:58Z"
```

## Struktura kodu

```
src/
  main.rs, cli.rs     punkt wejścia i definicje clap
  app.rs              logika komend (merge/scan/list/export/apply/rollback/hook)
  paths.rs            ścieżki względem --root
  fsutil.rs           zapis atomowy, chown/chmod, blokada (flock)
  backup.rs           transakcje z backupem i rollbackiem
  scan.rs             wykrywanie .pacnew/.pacsave (pacman.log, awaryjnie /etc)
  hook.rs             treść hooka ALPM
  intents.rs          intencje (TOML), eksport/import
  merge.rs            3-way na kluczach + weryfikacja wyniku
  resolve.rs          konflikty: interaktywnie lub według strategii
  base/               pacman (-Qo, log), pkgfile (zstd/xz+tar), archive (ALA), store
  formats/            mod (model, delty, rozpoznawanie), lines (INI/sshd/kv/shell), tomlfmt, jsonfmt
tests/cli.rs          testy integracyjne binarki na sztucznym systemie
```

## Rozwój

```sh
cargo test                                  # 54 testy jednostkowe + 15 integracyjnych
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Testy działają wyłącznie na katalogach tymczasowych. Używają atrapy
`pacman`, paczek `.pkg.tar.zst` budowanych w locie i „archiwum” pod adresem
`file://`.

## Ograniczenia MVP

* **JSON** zachowuje kolejność i wcięcie, ale nie każde nietypowe
  formatowanie (np. tablice w jednej linii są rozwijane).
* Jeśli `.pacnew` nie był scalany przez kilka aktualizacji, baza z cache'u to
  wersja *bezpośrednio* poprzednia. Zmiany upstreamu z wcześniejszych wersji
  mogą wtedy wyglądać jak Twoje intencje. Magazyn baz eliminuje ten problem
  od pierwszego scalenia. Pomysł na przyszłość: wybierać bazę o najmniejszej
  delcie spośród wersji z logu.
* Format tekstowy (diff3) nie zapisuje intencji.
* Paczki `.pkg.tar.xz` (sprzed 2020 r.) są dekompresowane w pamięci, nie
  strumieniowo.
* Weryfikacja podpisu z ALA wymaga keyringu pacmana (`pacman-key`, root).
  Bez roota przy `--dry-run` pobranie z ALA kończy się czytelną notatką.
