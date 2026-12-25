# Błędy w OKsavi Linux – przegląd z 24.12.2026

Niczego nie naprawiałem. Testy robiłem na kopiach w `/tmp` i w maszynach wirtualnych, bez roota na hoście.

**Oznaczenia**

- **[TEST]** – sprawdziłem, działa tak, jak piszę.
- **[TEST CZĘŚCI]** – sprawdziłem najważniejszy krok, reszta wynika z kodu.
- **[KOD]** – wynika tylko z czytania kodu. Warto potwierdzić przed poprawką.

**Od czego zacząć:** 1, 2, 3 i 4. Pierwsze dwa dotykają każdego zainstalowanego systemu po zwykłej aktualizacji, trzeci i czwarty kończą się utratą danych.

## Spis

| Nr | Waga | Co | Status |
|----|------|----|--------|
| 1 | krytyczna | Aktualizacja kasuje parametry jądra w GRUB | **NAPRAWIONE** |
| 2 | krytyczna | Aktualizacja kasuje `IgnorePkg` użytkownika | **NAPRAWIONE** |
| 3 | wysoka | `adopcja` + `pacman -R` kasuje pliki, które istniały wcześniej | **NAPRAWIONE** |
| 4 | wysoka | Instalator czyści dysk, a potem pada na nazwie użytkownika | **NAPRAWIONE** |
| 5 | wysoka | Niepełna kopia systemu uznawana za udaną | TEST CZĘŚCI |
| 6 | wysoka | Wyłączenie komputera może przerwać aktualizację | KOD |
| 7 | wysoka | Nie da się wymienić klucza repozytorium | KOD |
| 8 | średnia | Aktualizacja nadpisuje zram, włącza z powrotem usługi i multilib | TEST / KOD |
| 9 | średnia | `intencje` samo scala `passwd` i `sudoers`, bez sprawdzenia składni | TEST |
| 10 | średnia | Instalator przeglądarek: żadna przeglądarka z AUR się nie instaluje | **NAPRAWIONE** |
| 11 | średnia | AUR instaluje się bez pokazania, co się buduje (**teraz aktualne**) | KOD, czeka na Ciebie |
| 12 | średnia | Hasło Wi-Fi widoczne na liście procesów | KOD |
| 13 | średnia | Publikacja repozytorium może na chwilę zepsuć aktualizacje | KOD |
| 14 | niska | Aplikacja aktualizacji: niektóre błędy opisane jako „już trwa” | TEST |
| 15+ | niska | Pozostałe | różnie |

---

## 1. Aktualizacja kasuje parametry jądra w GRUB

> **NAPRAWIONE 24.12.2026.** Hook dopisuje tylko parametry, których nazw brakuje; wartości użytkownika zostają. Własne `GRUB_DISABLE_OS_PROBER` też zostaje. Linii o nietypowej składni nie rusza. Test: `narzedzia/oksavi-settings/testy/test_setup_oksavi.py` (przed: 4 z 5 nie przechodziły, po: wszystkie). Zostaje otwarte (pytanie 1): parametr, który usuniesz całkiem, hook dopisze z powrotem.

- **Waga:** krytyczna **[TEST]**
- **Gdzie:** `narzedzia/oksavi-settings/pliki/usr/lib/oksavi/setup-oksavi.py:252-277`, uruchamiane przez hook `50-oksavi-branding.hook`
- **Co się stanie:** po każdej aktualizacji `grub`, `python`, `pacman`, `filesystem`, `lsb-release` lub `oksavi-settings` cała linia `GRUB_CMDLINE_LINUX_DEFAULT` jest zastępowana domyślną. Znikają na przykład `resume=` (hibernacja) i parametry sterowników. `GRUB_DISABLE_OS_PROBER` wraca na `false`. Zmiana zadziała przy następnym `grub-mkconfig`, więc trudno ją powiązać z przyczyną. Jeśli ktoś trzymał tam parametr potrzebny do startu, system może nie wstać.
- **Jak odtworzyć:** zrób katalog z `etc/default/grub` zawierającym `GRUB_CMDLINE_LINUX_DEFAULT="quiet resume=UUID=abcd"` i uruchom `python3 -I setup-oksavi.py --root ten_katalog`. W teście `resume=`, `mem_sleep_default=`, `nvidia_drm.modeset=1` i `amdgpu.dcdebugmask=` zniknęły.
- **Poprawka:** ustawiać parametry tylko raz, przy instalacji (w instalatorze). Hook powinien tylko odświeżać nazwę i wygląd systemu. Jeśli coś ma być dopisywane później, dopisywać brakujące parametry, a nie zastępować linię.

## 2. Aktualizacja kasuje `IgnorePkg` użytkownika

> **NAPRAWIONE 24.12.2026 (hook).** Istniejące linie zostają bez zmian, brakujące `linux` i `linux-headers` są dopisywane osobną linią. Test w tym samym pliku co w punkcie 1 (przed: 3 nie przechodziły). Otwarte (pytanie 2): blokada jądra `linux` i multilib są nadal wymuszane. Instalatora (`oksavi-install:1192-1205`, świeży system) nie zmieniałem.

- **Waga:** krytyczna **[TEST]**
- **Gdzie:** `setup-oksavi.py:87-116` (ten sam hook). Podobnie w instalatorze `profil/airootfs/usr/local/bin/oksavi-install:1192-1205`, ale tam to świeży system.
- **Co się stanie:** jeśli linia `IgnorePkg` zawiera słowo `linux`, cała jest zastępowana przez `linux linux-headers`. Pakiety, które użytkownik wstrzymał, przy następnej aktualizacji się zaktualizują. Może to zepsuć sterowniki albo programy.
- **Jak odtworzyć:** `IgnorePkg = linux linux-headers nvidia-dkms mesa` i uruchomienie jak w punkcie 1. W teście zostało tylko `linux linux-headers`.
- **Poprawka:** dopisywać `linux` i `linux-headers`, jeśli ich brak, a resztę zostawiać. Najlepiej w ogóle nie ruszać `pacman.conf` z hooka.

## 3. `adopcja` + `pacman -R` kasuje pliki, które istniały wcześniej

> **NAPRAWIONE 24.12.2026.** `run` i demon zapamiętują, co leżało na dysku przed instalacją, i nie biorą tego do paczki (także po `mv` na inną nazwę). `run` wypisuje takie pliki. Testy: `narzedzia/adopcja/tests/cli.rs` (3 nowe, przed poprawką nie przechodziły, w tym z prawdziwym `pacman -R` pod `fakeroot`), test demona w `src/collect.rs`; całość sprawdzona też w VM z rootem.
> Uwaga do pytania 6: stare pliki nie trafiają do paczki, bo inaczej `pacman -R` by je skasował. Czy mają być w niej w jakiejś innej formie, nadal czeka na Twoją decyzję. Domyślne „T” przy pytaniu i brak `backup=` dla `/etc` zostały bez zmian.
> Ograniczenie demona: usunięty plik jest „zapominany” po kilku sekundach bezczynności; skrypt, który sam usuwa i od razu tworzy plik, nadal go nie dostanie (bezpieczna strona).

- **Waga:** wysoka, utrata danych **[TEST w VM]**
- **Gdzie:** `narzedzia/adopcja/src/collect.rs:55` i `:147`, `narzedzia/adopcja/src/app.rs:270-345`
- **Co się stanie:** `adopcja run` bierze do paczki każdy zmieniony plik bez właściciela, także taki, który był już przed instalacją i został tylko dopisany. `sudo pacman -R` tej paczki usuwa cały plik, bez kopii `.pacsave`.
- **Jak odtworzyć (zrobione w VM):** utwórz `/etc/moje-ustawienia.conf`, poczekaj, potem `adopcja run -y -- sh inst.sh`, gdzie skrypt dopisuje linię do tego pliku i tworzy nowy program. Następnie `pacman -R adopcja-sh`. Oba pliki zniknęły.
- **Poprawka:** do paczki brać tylko pliki utworzone podczas polecenia (sprawdzać, czy istniały przed startem, albo czas utworzenia pliku). Zmienione stare pliki tylko wypisać. Dodatkowo pliki z `/etc` oznaczać jako `backup=`, żeby usunięcie zostawiało kopię. Domyślna odpowiedź „T” przy pytaniu o adopcję też jest ryzykowna.

## 4. Instalator czyści dysk, a potem pada na nazwie użytkownika

> **NAPRAWIONE 24.12.2026.** Przed pytaniem o potwierdzenie (i drugi raz tuż przed `wipefs`) sprawdzane są: nazwa użytkownika (a–z, nie zajęta przez system), hasło, nazwa komputera, strefa czasowa, klawiatura, język, system plików, pulpit, sterownik i dysk (cały, zapisywalny, co najmniej 20 GB, nie nośnik live). Test: `testy/test_instalator.py` (przed: 31 przypadków dochodziło do czyszczenia dysku). W VM na prawdziwym live: `michał` odrzucony, dysk nietknięty; `jan` z pulpitem „brak” zainstalowany do końca.
> Na pytanie 3 nie odpowiadałem: polskie litery i tak odrzuca `useradd`, więc instalator tylko mówi o tym wcześniej. Gotowe ISO w `out/` ma jeszcze stary instalator, trzeba zbudować nowe.

- **Waga:** wysoka, utrata danych i brak systemu **[TEST CZĘŚCI: `useradd` w VM + kolejność w kodzie]**
- **Gdzie:** `oksavi-install:736-742` (sprawdzanie nazwy), `:1487` (czyszczenie dysku), `:1583` (`useradd`)
- **Co się stanie:** instalator przyjmuje `michał`, `łukasz`, `bin`, `users`, `audio`, `mail` i nazwy po 40 znaków. `useradd` je odrzuca (sprawdziłem `michał`, `łukasz`, `bin`, `users`, `audio`, `mail`), ale dzieje się to dopiero po wyczyszczeniu dysku i skopiowaniu systemu. Instalacja się przerywa, starych danych już nie ma. Dla polskiego użytkownika wpisanie imienia z polską literą jest bardzo prawdopodobne.
- **Jak odtworzyć:** w instalatorze podać nazwę `michał`. Sam krok: `useradd -m michał` → `invalid user name`. Całej instalacji z taką nazwą nie przeprowadziłem.
- **Poprawka:** dopuszczać tylko `^[a-z_][a-z0-9_-]{0,30}$` i odrzucać nazwy, które już są w `/etc/passwd` i `/etc/group` na płycie. Komunikat: „bez polskich liter”.

## 5. Niepełna kopia systemu uznawana za udaną

- **Waga:** wysoka **[TEST CZĘŚCI: w VM `rsync` zwraca kod 23 przy pliku, którego nie może przeczytać]**
- **Gdzie:** `oksavi-install:978`
- **Co się stanie:** kod 23 („nie wszystkie pliki skopiowane”) jest traktowany jak sukces. Przy uszkodzonym pendrive lub płycie instalator pokaże „GOTOWE”, a w systemie będzie brakować plików.
- **Jak odtworzyć:** podsunąć `rsync` plik z błędem odczytu (np. urządzenie `dm-error` w VM). Tego konkretnego przypadku nie symulowałem.
- **Poprawka:** kod 23 traktować jako błąd (kod 24, „plik zniknął”, można zostawić) i pokazać listę plików.

## 6. Wyłączenie komputera może przerwać aktualizację

- **Waga:** wysoka **[KOD]**
- **Gdzie:** `narzedzia/oksavi-aktualizacje/src/root.rs:28-45`
- **Co się stanie:** `pacman` działa w osobnej usłudze, więc zamknięcie okna mu nie szkodzi. Ale nic nie blokuje wyłączenia, restartu ani uśpienia. Jeśli użytkownik wyłączy komputer w trakcie, `pacman` zostanie ubity i system może zostać w połowie zaktualizowany.
- **Jak odtworzyć:** w VM rozpocząć dużą aktualizację i dać `systemctl poweroff`.
- **Poprawka:** uruchamiać `pacman` przez `systemd-inhibit --what=shutdown:sleep:idle --why="Trwa aktualizacja"` i pisać w oknie, żeby nie wyłączać komputera.

## 7. Nie da się wymienić klucza repozytorium

- **Waga:** wysoka, bezpieczeństwo **[KOD]**
- **Gdzie:** `narzedzia/oksavi-keyring/contrib/PKGBUILD:5`
- **Co się stanie:** wersja pakietu z kluczem to zawsze `1-1`. Po wymianie klucza (np. po wycieku) systemy nie zobaczą nowej wersji i zostaną ze starym. Przestaną się też aktualizować z repozytorium podpisanego nowym kluczem.
- **Jak odtworzyć:** zbudować pakiet z dwoma różnymi kluczami i porównać numery wersji.
- **Poprawka:** wersja z daty klucza lub ręcznie podbijana; dodać plik `oksavi-revoked` dla starych kluczy; nowy klucz rozsyłać, póki stary jeszcze działa.

## 8. Aktualizacja nadpisuje zram, włącza z powrotem usługi i multilib

- **Waga:** średnia **[TEST dla zram i multilib, KOD dla usług]**
- **Gdzie:** `setup-oksavi.py:118-131` i `:134-180`, `:214-223`, `:231-239`
- **Co się stanie:** własne ustawienia w `zram-generator.conf` znikają. Wyłączone multilib i usługi wracają po aktualizacji. `/usr/lib/os-release` należy do pakietu `filesystem`, więc `pacman -Qkk` pokazuje zmieniony plik.
- **Jak odtworzyć:** jak w punkcie 1, z własnym `zram-size = 2048` i zakomentowanym `#[multilib]`.
- **Poprawka:** tak jak w punkcie 1: ustawienia tylko przy instalacji. Domyślne wartości dawać jako pliki w `/usr/lib/...`, które użytkownik może przykryć w `/etc`.

## 9. `intencje` samo scala `passwd` i `sudoers`, bez sprawdzenia składni

- **Waga:** średnia, bezpieczeństwo **[TEST]**
- **Gdzie:** `narzedzia/intencje/src/app.rs:221` i `:255-290`, hook `narzedzia/intencje/contrib/90-oksavi-intencje.hook:14`
- **Co się stanie:** po aktualizacji pliki `passwd` i `sudoers` zostały scalone i zapisane bez pytania. W teście wynik był poprawny (użytkownik i `%wheel` zostały). Problem: przed zapisem nie ma `visudo -c`, `sshd -t` ani podobnego sprawdzenia. Scalenie bez konfliktu może dać plik ze złą składnią, a zły `sudoers` odbiera `sudo`. W `shadow` wyszedł konflikt i plik został nietknięty.
- **Jak odtworzyć:** fałszywy katalog z bazą w `var/lib/oksavi/base/etc/`, plikiem użytkownika i `.pacnew`, potem `intencje merge --hook --offline --root katalog`.
- **Poprawka:** `passwd`, `group`, `shadow`, `gshadow`, `sudoers` nigdy nie scalać automatycznie w hooku. Dla `sshd_config`, `sudoers`, `fstab` sprawdzać wynik odpowiednim programem przed zapisem.

## 10. Instalator przeglądarek: nic z AUR się nie instaluje

> **NAPRAWIONE 24.12.2026.** Trzy nieznane flagi zastąpione przez `--diffmenu=false --cleanmenu=false --editmenu=false`. Testy w `system.rs` (przed: oba nie przechodziły, także z prawdziwym `yay` 13.1.0 w VM). W VM zainstalowałem próbny pakiet z AUR tymi flagami.

- **Waga:** średnia (cała funkcja nie działa) **[TEST w VM, `yay` 13.1.0]**
- **Gdzie:** `narzedzia/oksavi-apps/oksavi-browser-installer/src/system.rs:59`
- **Co się stanie:** `yay` kończy się od razu błędem `invalid option 'nodiffmenu'`. Dotyczy to też przeglądarki oznaczonej jako „Polecana” (Brave Origin), która ma tylko źródło AUR.
- **Jak odtworzyć:** `yay -S --needed --noconfirm --nodiffmenu --nocleanmenu --noeditmenu cokolwiek`
- **Poprawka:** usunąć te trzy flagi albo użyć `--diffmenu=false --cleanmenu=false --editmenu=false`. Przeczytaj też punkt 11.

## 11. AUR bez pokazania, co się buduje

> **NIE NAPRAWIONE – pytanie 4 do Twojej decyzji.** Po naprawie punktu 10 to jest już realne: przeglądarki z AUR instalują się bez pytań i bez pokazania PKGBUILD, tak jak autor skryptu to zapisał.

- **Waga:** średnia, bezpieczeństwo **[KOD]**
- **Gdzie:** `system.rs:59`
- **Co się stanie:** `--noconfirm` z wyłączonymi podglądami znaczy, że kod z AUR (pisany przez obcych ludzi) instaluje się bez żadnej kontroli, z `sudo`. OKsavi ma narzędzie `poligraf` właśnie do tego, a instalator przeglądarek go nie używa.
- **Jak odtworzyć:** przeczytać polecenie w kodzie.
- **Poprawka:** dla AUR uruchamiać `poligraf install` albo zostawić `yay` z pytaniami.

## 12. Hasło Wi-Fi widoczne na liście procesów

- **Waga:** średnia **[KOD]**
- **Gdzie:** `narzedzia/oksavi-settings/pliki/usr/bin/oksavi-wifi:343-345`
- **Co się stanie:** w trakcie łączenia każdy program i użytkownik może zobaczyć hasło przez `ps`.
- **Jak odtworzyć:** w czasie łączenia `ps aux | grep -E 'nmcli|iwctl'`.
- **Poprawka:** `nmcli --ask device wifi connect SSID` i podać hasło na standardowe wejście.

## 13. Publikacja repozytorium może na chwilę zepsuć aktualizacje

- **Waga:** średnia **[KOD]**
- **Gdzie:** `tools/repo.sh:20` i `:32`, `tools/paczki.sh:8`
- **Co się stanie:**
  - `gh release upload --clobber` podmienia pliki po kolei. Ktoś, kto aktualizuje się w tym czasie, dostanie bazę niepasującą do podpisu lub pakietów i błąd o złym podpisie.
  - Ponowne zbudowanie bez podbicia `pkgrel` daje inny plik pod tą samą nazwą. Kto ma stary w pamięci podręcznej, dostanie błąd sumy kontrolnej.
  - `repo.sh:12` robi `rm -rf "$OUT"`, a `$OUT` można ustawić zmienną `OKSAVI_REPO_OUT`. Wskazanie złego katalogu kasuje go w całości.
- **Jak odtworzyć:** dwie publikacje tej samej wersji i `pacman -Syu` na maszynie, która ma starą w cache.
- **Poprawka:** przed budowaniem sprawdzać, czy wersja nie jest już wydana; wysyłać najpierw pakiety, na końcu bazę; kasować w `$OUT` tylko własne pliki (`*.pkg.tar.zst*`, `oksavi.*`).

-

## Niska waga

**14. Niektóre błędy opisane jako „Aktualizacja już trwa”** **[TEST funkcji `explain_error`]** – `narzedzia/oksavi-aktualizacje/src/core.rs:83`. Każdy log z tekstem `already exists` (np. `group 'x' already exists` ze skryptu pakietu) daje „Aktualizacja już trwa w tle”, i ten opis wygrywa z błędem podpisu lub uszkodzonego pakietu. Zwykły konflikt plików nie jest tym dotknięty, bo `pacman` pisze `exists in filesystem`. Odtworzenie: `explain_error("useradd: group 'x' already exists\nerror: invalid or corrupted package (PGP signature)")`. Poprawka: usunąć samo `already exists`, szukać tylko nazwy usługi i `was already loaded`.

**15. `rfkill unblock all` przy każdym starcie** **[KOD]** – `narzedzia/oksavi-settings/pliki/usr/lib/systemd/system/oksavi-rfkill-unblock.service:10`. Włącza Wi-Fi i Bluetooth, które użytkownik wyłączył. Odtworzenie: wyłączyć Bluetooth, zrestartować. Poprawka: usunąć usługę albo odblokować tylko raz po instalacji.

**16. Klucz repozytorium dodawany bez pytania** **[KOD]** – `narzedzia/oksavi-settings/pliki/usr/bin/oksavi-repo:9-12`. Odcisk jest wypisany, ale nie czeka na potwierdzenie, a `pacman-key --add` dodaje wszystkie klucze z pliku (zaufanie dostaje tylko pierwszy). Poprawka: pytać „czy odcisk się zgadza?” i odrzucać pliki z więcej niż jednym kluczem.

**17. Każdy z grupy `wheel` zmienia sieć bez hasła** **[KOD]** – reguła `49-oksavi.rules` w `oksavi-settings` daje wszystkie akcje NetworkManagera, także zmianę ustawień systemowych. Poprawka: zawęzić do łączenia i włączania Wi-Fi.

**18. `build.sh` może kasować przez zamontowane katalogi** **[KOD]** – `profil/build.sh:77-89`. Po `umount -lf` (błędy ignorowane) jest `rm -rf "$WORK_DIR"`. Jeśli coś zostanie zamontowane, skasuje także zawartość. Skrypt działa jako root. Poprawka: przed `rm` sprawdzić `findmnt -R` i przerwać, gdy coś zostało; użyć `rm -rf --one-file-system`. Dodatkowo `build.sh:18` kasuje pliki w katalogu źródłowym profilu.

**19. Brak sprawdzenia rozmiaru dysku** **[NAPRAWIONE razem z punktem 4, próg 20 GB]** – `oksavi-install:500-574`. Za mały dysk zostanie wyczyszczony, a kopiowanie skończy się błędem. Poprawka: wymagać np. 20 GB przed potwierdzeniem.

**20. Przerwanie instalacji Ctrl+C zostawia zamontowany dysk** **[KOD]** – `oksavi-install:1792-1810` łapie tylko `InstallError` i `OSError`. Poprawka: `try/finally` z odmontowaniem.

**21. Plik z hasłem zostaje w `/tmp`** **[KOD]** – `oksavi-install:21`, `:717`. Hasło zapisane jawnie (dostęp tylko root, pamięć płyty live) i nieusuwane. Poprawka: nie zapisywać na dysk albo usunąć po odczycie.

**22. Okno aktualizacji: mylący komunikat i spowalnianie** **[KOD]** – `narzedzia/oksavi-aktualizacje/src/main.rs:179-214` i okolice `:288`. Kod 127 z `pkexec` daje „Nie podano hasła”, także gdy brakuje programu pomocniczego. Cały log jest przetwarzany od nowa przy każdej porcji, więc przy dużej aktualizacji okno może przycinać.

**23. `oksavi-wifi`: ukryte sieci i teksty o OKay DE** **[KOD]**
- `:435` – przy sieci wpisanej ręcznie brak `hidden yes`, więc ukryta sieć się nie połączy.
- `:272` – nazwa sieci z dwukropkiem zachowa znak `\` i nie połączy się.
- `:213`, `:456` – „OKay DE jest wbudowany i działa offline”. To nieprawda: OKay DE nie ma w ISO, a KDE wymaga Internetu.
- W instalatorze został martwy kod OKay DE.

**24. Powiadomienia GameMode** **[KOD]** – `etc/gamemode.ini:19-20` mają `2>/dev/null || true`. Jeśli GameMode nie uruchamia tego przez powłokę, te słowa trafią do `notify-send` jako argumenty i powiadomienie się nie pokaże. Poprawka: usunąć końcówkę.

**25. Start ISO z sieci (PXE) nie zadziała** **[z logu budowania ISO]** – `profil/airootfs/etc/mkinitcpio.conf.d/archiso.conf:1` ma haki PXE, a w liście pakietów brakuje `mkinitcpio-nfs-utils` i `nbd`. Poprawka: dodać pakiety albo usunąć haki `archiso_pxe_*`.

**26. Drobne zgrzyty w ustawieniach** **[KOD]**
- `avahi` i `systemd-resolved` naraz obsługują mDNS.
- `iwd.service` włączony obok NetworkManagera z backendem `iwd` (zwykle się go nie włącza osobno).
- `lvm2-monitor` zamaskowany, co szkodzi osobom z LVM.
- `oksavi-power-profile` nie jest przez nic uruchamiany.
- Hook `intencje` może pobierać paczki z Internetu w trakcie transakcji `pacmana` (brak `--offline`).

---

## Do Twojej decyzji

1. **Czy hook po aktualizacji ma w ogóle zmieniać ustawienia** (GRUB, `pacman.conf`, zram, usługi)? Proponuję: nie, tylko nazwa i logo. To załatwia 1, 2 i 8.
2. **Czy multilib i blokada jądra `linux` mają być wymuszane**, skoro użytkownik może chcieć inaczej?
3. **Nazwy użytkowników:** tylko a–z bez polskich liter? Innej możliwości w praktyce nie ma.
4. **AUR w instalatorze przeglądarek:** przez `poligraf`, przez `yay` z pytaniami czy usunąć źródła AUR?
5. **`intencje`:** które pliki wolno scalać bez pytania?
6. **`adopcja`:** czy zmienione stare pliki mają być w paczce? Proponuję: nie.

## Sprawdzone i w porządku

- Na płycie live root ma puste hasło, ale SSH jest wyłączone i port 22 nie nasłuchuje **[TEST w VM]**.

## Czego nie sprawdziłem

- Prawdziwego sprzętu, instalacji w trybie BIOS, sterowników NVIDIA, prawdziwego Wi-Fi.
- Pełnej instalacji ze złą nazwą użytkownika, uszkodzonego nośnika, za małego dysku.
- Wyłączenia komputera w trakcie aktualizacji, wymiany klucza, publikacji na GitHub.
- W tym przeglądzie nie uruchamiałem `dubler` ani `poligraf` i nie puszczałem od nowa testów automatycznych (`cargo test`).
- Nie przeczytałem w całości: większości `dubler`, skanera i pobierania w `poligraf`, formatów i scalania w `intencje`, demona i śledzenia procesów w `adopcja`, motywu SDDM, konfiguracji GRUB i syslinux na ISO. Tam mogą być kolejne błędy.
- Nie sprawdzałem znanych luk w bibliotekach Rust ani w pakietach Archa.
