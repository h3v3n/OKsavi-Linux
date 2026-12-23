# Testy do uruchomienia w maszynie wirtualnej

> **Stan na 2026-12-23:** scenariusze przeszły w VM z oficjalnym obrazem Arch (Btrfs).
> Skrypt: `testy/adopcja.sh`, `testy/adopcja-root.sh` w katalogu `oksavi-vm` obok repozytoriów, uruchamiany przez
> `oksavi-vm/tools/run.sh`.

Poniższe testy wymagają roota (fanotify na całym systemie plików, proc connector,
`open_by_handle_at`). **Nie były uruchamiane na hoście deweloperskim** i w `cargo test`
są oznaczone `#[ignore]`. Uruchamiaj je w jednorazowej VM z Arch/Oksavi
(jądro ≥ 5.9, `/var/tmp` na ext4 lub btrfs).

```sh
cargo test --no-run
sudo cargo test -- --ignored        # albo: sudo target/debug/deps/<test>-* --ignored
```

## 1. Daemon w trybie FID (`tests/daemon.rs`: `daemon_records_session_from_fanotify`)

Daemon obserwuje `<tmp>/srv` (katalog w `/var/tmp`). Skrypt wykonuje kolejno:
zapis pliku `tool`, dowiązanie `tool-link`, plik `x.tmp`, `mv` katalogu
`staging/tool2` (przygotowanego poza drzewem) do `srv/app/tool2` i `chmod +x tool`.

Oczekiwany wynik: test przechodzi. `pending.json` zawiera jednego kandydata
ze źródłem `daemon` i plikami dokładnie
`/srv/app/tool`, `/srv/app/tool-link`, `/srv/app/tool2/bin/tool2`, `/srv/app/x.tmp`
(`x.tmp` pasuje do wykluczenia ogólnego, ale leży w katalogu założonym przez instalację,
więc należy do niej).

Wynik błędny: brak `tool2/bin/tool2` oznacza, że nie działa obsługa przeniesionego
katalogu (`FAN_MOVED_TO | FAN_ONDIR`). Brak `tool-link` oznacza, że nie działa `FAN_CREATE`.

## 2. Proc connector (`src/proctable.rs`: `real_connector_reports_exec_of_a_child`)

```sh
sudo cargo test --lib real_connector -- --ignored
```

Oczekiwany wynik: test przechodzi. Po uruchomieniu `/bin/true` gniazdo `NETLINK_CONNECTOR`
dostarcza `Exec { pid }` i `Exit { pid }` dla tego procesu.

## 3. Autorstwo zapisu procesu, który już się zakończył (ręcznie, z daemonem)

W VM uruchom `sudo adopcja daemon`. W drugim terminalu:

```sh
mkdir -p /tmp/p && cd /tmp/p && printf 'all:\n\tsudo install -Dm755 /bin/true /usr/local/bin/zz-test\n' > Makefile && make
```

Po ok. 10 s (`idle_timeout_secs`) wykonaj `sudo adopcja list`.

Oczekiwany wynik: kandydat z plikiem `/usr/local/bin/zz-test`, poleceniem lidera `make`
i katalogiem `/tmp/p`. `install` kończy się, zanim daemon obsłuży zdarzenie, więc
bez proc connector byłby to kandydat bez polecenia (grupowany po PID).
