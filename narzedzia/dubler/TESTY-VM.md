# Testy do uruchomienia w maszynie wirtualnej

> **Stan na 2026-12-23:** scenariusze przeszły w VM z oficjalnym obrazem Arch (Btrfs).
> Skrypt: `testy/dubler.sh` w katalogu `oksavi-vm` obok repozytoriów, uruchamiany przez
> `oksavi-vm/tools/run.sh`.

Te scenariusze wymagają roota, `/` na Btrfs i działającego `systemd-nspawn`. **Nie były
uruchamiane na hoście deweloperskim.** `cargo test` sprawdza tę samą logikę na atrapach
(`FakeRunner`, atrapy narzędzi w `PATH`). Uruchamiaj je w jednorazowej VM z Arch/Oksavi na Btrfs.

## 1. Zrzut pamięci procesu potomnego aplikacji

W `/etc/dubler.toml` dodaj aplikację, której proces potomny pada, a główny żyje:

```toml
[[apps.list]]
name = "crashy"
command = "sh -c \"sh -c 'kill -SEGV \\$\\$' & sleep 30\""
gui = false
```

Upewnij się, że `systemd-coredump` jest aktywny (`/proc/sys/kernel/core_pattern` zaczyna się od
`|/usr/lib/systemd/systemd-coredump`). Potem uruchom `sudo dubler run`
(przy dostępnych aktualizacjach) albo zmień jedną paczkę na starszą wersję, żeby było co testować.

Oczekiwany wynik: w raporcie aplikacja `crashy` ma wynik `crash: SIGSEGV · zrzuty pamięci: /usr/bin/sh PID …`.
`coredumpctl list` na hoście pokazuje zrzut z `COREDUMP_UNIT=dubler-<id>-po-crashy.scope`
(i `…-przed-…`, jeśli włączony jest przebieg bazowy).

## 2. Pełny przebieg

`testy/dubler.sh` sprawdza kolejno: brak aktualizacji (kod 0), zdrową aktualizację (0), zepsutą
usługę (2), awarię procesu potomnego (2), aplikację kończącą się błędem z `--auto-hold` (2),
konflikt plików (3) i padnięty serwer repozytorium (1). Po każdym przebiegu nie może zostać
snapshot, a wersje paczek na prawdziwym systemie muszą być bez zmian.
