#!/usr/bin/env python3
"""Testy setup-oksavi.py na sztucznym katalogu głównym (--root). Bez roota.

    python3 -I narzedzia/oksavi-settings/testy/test_setup_oksavi.py
"""
import importlib.util
import re
import sys
import tempfile
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
SKRYPT = Path(__file__).resolve().parents[1] / "pliki/usr/lib/oksavi/setup-oksavi.py"
spec = importlib.util.spec_from_file_location("setup_oksavi", SKRYPT)
setup = importlib.util.module_from_spec(spec)
spec.loader.exec_module(setup)


class Baza(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        (self.root / "etc/default").mkdir(parents=True)
        (self.root / "usr/lib").mkdir(parents=True)

    def aktualizacja(self, plik, tresc):
        """Zapisuje plik, uruchamia to co hook (dwa razy) i zwraca wynik."""
        p = self.root / plik
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(tresc, encoding="utf-8")
        setup.apply_os_branding(self.root)
        raz = p.read_text(encoding="utf-8")
        setup.apply_os_branding(self.root)
        self.assertEqual(raz, p.read_text(encoding="utf-8"), "drugie uruchomienie zmienia plik")
        return raz


class Grub(Baza):
    PLIK = "etc/default/grub"

    def parametry(self, tresc):
        linie = re.findall(r'^GRUB_CMDLINE_LINUX_DEFAULT=["\'](.*)["\']', tresc, re.M)
        self.assertEqual(len(linie), 1, tresc)
        return linie[0].split()

    def test_parametry_uzytkownika_zostaja(self):
        moje = ["loglevel=7", "resume=UUID=abcd", "mem_sleep_default=deep", "nvidia_drm.modeset=1", "zswap.enabled=1"]
        wynik = self.aktualizacja(self.PLIK, f'GRUB_CMDLINE_LINUX_DEFAULT="{" ".join(moje)}"\n')
        p = self.parametry(wynik)
        self.assertEqual(p[:len(moje)], moje)
        # wartości użytkownika wygrywają, brakujące są dopisane raz
        self.assertNotIn("loglevel=3", p)
        self.assertNotIn("zswap.enabled=0", p)
        self.assertEqual(p.count("nowatchdog"), 1)

    def test_swiezy_system_dostaje_parametry(self):
        wynik = self.aktualizacja(self.PLIK, 'GRUB_CMDLINE_LINUX_DEFAULT="loglevel=3 quiet"\n#GRUB_DISABLE_OS_PROBER=false\n')
        for x in ("quiet", "loglevel=3", "udev.log_level=3", "nowatchdog", "zswap.enabled=0"):
            self.assertIn(x, self.parametry(wynik))
        self.assertIn("\nGRUB_DISABLE_OS_PROBER=false\n", wynik)

    def test_pojedyncze_cudzyslowy_i_komentarz(self):
        wynik = self.aktualizacja(self.PLIK, "GRUB_CMDLINE_LINUX_DEFAULT='resume=/dev/sda2' # moje\n")
        self.assertIn("resume=/dev/sda2", self.parametry(wynik))
        self.assertIn("' # moje\n", wynik)

    def test_nietypowej_linii_nie_rusza(self):
        linia = 'GRUB_CMDLINE_LINUX_DEFAULT="resume=x "$MOJE\n'
        self.assertIn(linia, self.aktualizacja(self.PLIK, linia))

    def test_wylaczony_os_prober_zostaje(self):
        wynik = self.aktualizacja(self.PLIK, "GRUB_DISABLE_OS_PROBER=true\n")
        self.assertIn("GRUB_DISABLE_OS_PROBER=true\n", wynik)
        self.assertNotIn("GRUB_DISABLE_OS_PROBER=false", wynik)


class IgnorePkg(Baza):
    PLIK = "etc/pacman.conf"
    OGON = "\n[core]\nInclude = /etc/pacman.d/mirrorlist\n\n[multilib]\nInclude = /etc/pacman.d/mirrorlist\n"

    def ignorowane(self, tresc):
        opcje = tresc.split("[core]")[0]
        return [x for l in re.findall(r"^\s*IgnorePkg\s*=(.*)$", opcje, re.M) for x in l.split()]

    def sprawdz(self, opcje, maja_byc):
        wynik = self.aktualizacja(self.PLIK, "[options]\n" + opcje + self.OGON)
        self.assertEqual(sorted(self.ignorowane(wynik)), sorted(maja_byc), wynik)
        return wynik

    def test_wpisy_uzytkownika_zostaja(self):
        self.sprawdz("IgnorePkg = linux linux-headers nvidia-dkms mesa\n",
                     ["linux", "linux-headers", "nvidia-dkms", "mesa"])

    def test_brakujacy_wpis_jest_dopisany(self):
        wynik = self.sprawdz("IgnorePkg = linux-firmware  mesa\n", ["linux-firmware", "mesa", "linux", "linux-headers"])
        self.assertIn("IgnorePkg = linux-firmware  mesa\n", wynik)

    def test_kilka_linii(self):
        self.sprawdz("IgnorePkg = mesa\nIgnorePkg = linux linux-headers\n", ["mesa", "linux", "linux-headers"])

    def test_brak_linii_i_linia_zakomentowana(self):
        for opcje in ("", "#IgnorePkg   =\n"):
            with self.subTest(opcje=opcje):
                self.sprawdz(opcje, ["linux", "linux-headers"])


if __name__ == "__main__":
    unittest.main()
