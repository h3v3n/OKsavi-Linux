# dubler

**Wczesna wersja.** Usługa nocna jest po instalacji wyłączona; włącza ją dopiero
`sudo systemctl enable --now dubler.timer`.

Część Oksavi Linux. `dubler` sprawdza `pacman -Syu`, zanim dotknie prawdziwego systemu.
Robi zapisywalny snapshot Btrfs `/`, aktualizuje go w `systemd-nspawn` i uruchamia
kopię jak normalny system. Sprawdza, czy kopia startuje czysto i czy Twoje aplikacje
nie padają przy starcie. Dopiero wtedy daje zielone światło albo wskazuje paczkę,
która coś psuje.

```
$ sudo dubler run
dubler · przebieg 20261220-033012 · 2026-12-20 03:30
✔ ZIELONE ŚWIATŁO — 214 paczek przetestowanych: zero problemów, aktualizuj spokojnie.
```

```
✘ REGRESJE — Wykryto 1 regresję po aktualizacji 37 paczek — wstrzymaj aktualizację.

Regresje:
  ✘ [aplikacja] mpv: crash: SIGSEGV — mpv: symbol lookup error: undefined symbol: …
      podejrzane: mpv 0.39.0-4 → 0.40.0-1, libplacebo 7.349.0-3 → 7.351.0-1

Podejrzane paczki:
  libplacebo (7.349.0-3 → 7.351.0-1) — 1 regresja
  mpv (0.39.0-4 → 0.40.0-1) — 1 regresja
  Wstrzymaj np.: dubler hold libplacebo --days 7
```

## Jak działa `dubler run`

1. Usuwa wygasłe wstrzymania. Sprawdza, że pacman na hoście nie trzyma blokady
   i że `/` oraz katalog snapshotów leżą na **Btrfs**. Bez Btrfs kończy się czytelnym błędem.
2. Wykonuje `btrfs subvolume snapshot / /var/lib/dubler/snapshots/<id>`. Kopia dostaje nowy
   `machine-id`, wyłączony `fstab` (żadnego montowania dysków hosta) i zamaskowane jednostki
   z `boot.mask_units`, m.in. `dubler.timer`.
3. Uruchamia w kopii `pacman -Sy`, a potem `pacman -Qu`. Jeśli nie ma aktualizacji,
   kończy pracę z wynikiem „system jest aktualny”.
4. **Przebieg bazowy** (przed aktualizacją): rozruch `systemd-nspawn -b` i testy aplikacji.
   Dzięki niemu raportowane są tylko *nowe* problemy, a nie usterki, które już były.
5. Uruchamia `pacman -Su --noconfirm` w kopii i zapisuje wersje przed i po.
   Nieudana transakcja jest klasyfikowana:
   - **błąd sieci/mirrora** (`failed retrieving file`, `Could not resolve host`, …) daje
     werdykt **BŁĄD TESTU**, bo to nie jest problem paczek;
   - **konflikt wymagający decyzji** (konflikt plików, konflikt paczek, zepsuta zależność
     innej paczki, nieznany klucz PGP, pytanie `[y/N]`) daje werdykt **WYMAGA DECYZJI**
     z opisem, czego dotyczy;
   - pozostałe porażki to regresja (**REGRESJE**).
6. Przebieg po aktualizacji. Rozruch sprawdza:
   - stan z `systemctl is-system-running --wait`,
   - `systemctl --failed`,
   - `journalctl -b -p err`,
   - czas z `systemd-analyze time`.

   Potem idą testy aplikacji.
7. Porównuje oba przebiegi:
   - nowe nieudane jednostki,
   - nowe błędy journala (krytyczne oznaczają regresję, `err` ostrzeżenie),
   - wolniejszy rozruch,
   - crashe (sygnał), kody błędów i nowe błędy aplikacji na stderr.
8. **Szuka winnej paczki.** Zbiera pliki związane z regresją: plik jednostki, programy z jej
   `ExecStart=` i binarkę aplikacji, a do tego ich biblioteki z `ldd` uruchomionego w kopii.
   Właścicieli tych plików bierze z bazy pacmana w kopii i przecina z listą
   zaktualizowanych paczek.
9. Zapisuje raport `/var/lib/dubler/reports/<id>.json`, wypisuje podsumowanie i usuwa
   snapshot. Usuwa go zawsze: po błędzie, po Ctrl+C i po SIGTERM. Wyjątkiem jest
   opcja `--keep-snapshot`.

Kody wyjścia: `0` oznacza, że można aktualizować (także przy samych ostrzeżeniach
albo gdy nie ma aktualizacji), `2` oznacza regresje, `1` błąd testu, `3` aktualizację
wymagającą decyzji, `130` przerwanie.

## Polecenia

| Polecenie | Opis |
|---|---|
| `dubler run [--no-apps] [--keep-snapshot] [--auto-hold[=DNI]]` | pełny test aktualizacji |
| `dubler status` | ostatni wynik, wstrzymane paczki, pozostałe snapshoty |
| `dubler report [id] [--json]` | raport (domyślnie najnowszy) |
| `dubler apps` | aplikacje, które zostaną przetestowane |
| `dubler hold <pakiet> [--days 7]` | tymczasowe `IgnorePkg` z datą wygaśnięcia |
| `dubler unhold <pakiet>` | zdjęcie wstrzymania |
| `dubler prune-holds` | usunięcie wygasłych wstrzymań |
| `dubler clean` | usunięcie osieroconych snapshotów i kontenerów |

## Wstrzymania (`hold`)

Wstrzymania trafiają do `/etc/pacman.d/dubler-ignore.conf`:

```
# dubler-hold libplacebo 2026-12-27T03:41:00+01:00
IgnorePkg = libplacebo
```

Plik trzeba raz dołączyć w sekcji `[options]` w `/etc/pacman.conf`. Jeśli tego brakuje,
`dubler hold` i `dubler status` o tym przypomną:

```
[options]
Include = /etc/pacman.d/dubler-ignore.conf
```

**Automatycznie:** `dubler run --auto-hold[=DNI]` (domyślnie 7 dni) przy werdykcie
REGRESJE wstrzymuje paczkę, jeśli wskazanie jest jednoznaczne, czyli jest dokładnie jeden
podejrzany. Przy kilku podejrzanych, ostrzeżeniach, błędzie testu albo „wymaga decyzji”
nic nie jest wstrzymywane. Wstrzymanie trafia do uwag raportu.

Wpisy `IgnorePkg` dodane do tego pliku ręcznie, bez komentarza `dubler-hold`,
są bezterminowe i dubler ich nie rusza. Wygasłe wstrzymania usuwa `dubler prune-holds`
oraz każdy `dubler run`.

## Testy aplikacji

Lista aplikacji powstaje z dwóch źródeł:

- **Konfiguracja:** `[[apps.list]]` w `/etc/dubler.toml`. Wpis nadpisuje wykrytą aplikację
  o tej samej nazwie.
- **Wykrywanie:** historia jednostek `app-*.scope` z journala menedżerów użytkownika
  (ostatnie `detect_days` dni, najczęściej uruchamiane, maks. `max_auto`). Nazwa scope'a jest
  mapowana na plik `.desktop`: dubler bierze z niego `Exec=` bez kodów pól. Aplikacje
  Flatpaka są pomijane, bo nie pochodzą z pacmana. Pomijać można też przez `exclude`.

Każda aplikacja startuje w kopii (`systemd-nspawn --as-pid2`) jako użytkownik z `apps.user`.
`auto` oznacza pierwszy uid ≥ 1000. `/home` hosta jest podpięty przez overlay, więc
aplikacje widzą Twoją konfigurację, ale ich zapisy idą do tmpfs. Domyślnie nie mają sieci.
Wszystko obejmuje `timeout -k 3 <apps.timeout>` (domyślnie 10 s).

Wyniki:

- **działa:** aplikacja żyła do końca limitu czasu (typowe dla GUI);
- **zakończona poprawnie:** kod 0 (typowe dla narzędzi CLI);
- **crash:** sygnał, np. SIGSEGV albo SIGABRT, albo zrzut pamięci któregokolwiek procesu
  aplikacji (patrz niżej);
- **kod błędu**, **nie znaleziono**, **backend nie wystartował**.

**Zrzuty pamięci.** Każda aplikacja (razem z kontenerem) działa we własnym transient scope
(`systemd-run --scope --unit=dubler-<id>-<przed|po>-<nazwa>`). Po teście dubler pyta
`coredumpctl --json=short --since=<start> list COREDUMP_UNIT=<scope>`. Zrzut jest przypisany po
cgroup, więc wykryty zostanie też crash procesu potomnego (np. procesu treści przeglądarki),
podczas gdy okno główne działa dalej. Pytany jest coredumpctl **hosta**, nie kontenera.
W trybie `--as-pid2` w kontenerze nie działa systemd ani systemd-coredump, a jądro oddaje zrzut
systemd-coredump hosta. `systemd-nspawn` dostaje `--keep-unit`,
żeby nie zakładał własnego scope. Filtr po jednostce wyklucza resztę systemu. Gdy coredumpctl zawiedzie,
raport zawiera uwagę `coredump_check`, a werdykt się nie zmienia.

Dubler zbiera też linie stderr, które wyglądają na błędy. Porównywane są po normalizacji
(bez PID-ów i adresów), więc zgłaszane są tylko nowe.

Backendy (`apps.backend`; aplikacje z `gui = false` zawsze startują bezpośrednio):

| backend | polecenie |
|---|---|
| `direct` | bezpośrednio (CLI) |
| `xvfb-run` | `xvfb-run -a` (domyślny, X11) |
| `weston` | `weston --backend=headless -- <app>` |
| `cage` | `cage -- <app>` z `WLR_BACKENDS=headless` |
| `custom` | `apps.custom_wrapper` + polecenie, np. własny kompozytor Smithay |

Kompozytor może wypisać na stderr linię `DUBLER_FIRST_FRAME_MS=<n>`. Ten czas do pierwszej
klatki trafia do raportu (`first_frame_ms`) i jest porównywany z przebiegiem bazowym. Dla
pozostałych backendów raport zawiera `elapsed_ms`.

## Wymagania i ograniczenia

- `/` na Btrfs. `/usr` i `/var/lib/pacman` muszą być częścią subwolumenu `/`, bo snapshot
  nie obejmuje zagnieżdżonych subwolumenów. Dubler sprawdza to i kończy się czytelnym błędem.
  Osobne `@home`, `@log` i `@pkg` są w porządku: cache paczek hosta jest podpinany do kopii,
  więc pobrane paczki przydadzą się przy prawdziwej aktualizacji.
- `systemd-nspawn`, `systemd-machined`, `btrfs-progs`. Do backendów: `xorg-server-xvfb`,
  `weston` albo `cage` zainstalowane w systemie, bo kopia je dziedziczy.
- Kontener to nie sprzęt. Problemów sterowników GPU, initramfs/bootloadera czy modułów jądra
  ten test nie wykryje. Kopia uruchamia przestrzeń użytkownika na jądrze hosta.
- Dubler działa jako root. Kontener nie używa przestrzeni nazw użytkowników, bo kopia ma
  zachowywać się jak prawdziwy system.

## Rozwój

Wszystkie wywołania zewnętrzne (`btrfs`, `systemd-nspawn`, `pacman`, `systemctl`, `journalctl`,
`machinectl`, `systemd-analyze`, `stat`, `ldd`, `systemd-run`, `coredumpctl`) idą przez trait `runner::Runner`. W testach
jednostkowych zastępuje go `testing::FakeRunner`. Testy integracyjne (`tests/cli.rs`) uruchamiają
prawdziwą binarkę z atrapami narzędzi w `PATH` i katalogiem głównym w tempdir (`--root`),
łącznie z obsługą Ctrl+C. Nic nie dotyka prawdziwego `/` ani `/etc`.

```
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

W VS Code z Flatpaka: `flatpak-spawn --host cargo …`.

Scenariusze wymagające roota i prawdziwego Btrfs/nspawn są opisane w [TESTY-VM.md](TESTY-VM.md).
