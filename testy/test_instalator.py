#!/usr/bin/env python3
"""Instalator ma odrzucić złe dane PRZED czyszczeniem dysku. Bez roota: wszystkie
polecenia zastępują atrapy, żaden dysk nie jest dotykany.

    python3 -I testy/test_instalator.py
"""
import contextlib
import importlib.machinery
import importlib.util
import io
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.dont_write_bytecode = True
SKRYPT = Path(__file__).resolve().parents[1] / "profil/airootfs/usr/local/bin/oksavi-install"
loader = importlib.machinery.SourceFileLoader("oksavi_install", str(SKRYPT))
inst = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
loader.exec_module(inst)


class DotarlDoDysku(Exception):
    pass


class Baza(unittest.TestCase):
    DYSK = "/dev/null"  # ścieżka, która istnieje; lsblk i tak jest atrapą

    def setUp(self):
        self.lsblk = "disk 0 500000000000\n"
        self.polecenia = []
        self.cfg = {"filesystem": "btrfs", "hostname": "oksavi", "timezone": "UTC", "kb_layout": "pl",
                    "sys_locale": "pl_PL.UTF-8", "desktop": "kde", "nvidia": "none", "disk": self.DYSK,
                    "user": {"username": "jan"}}
        self.haslo = "tajne"

        def run(cmd, *args, **kwargs):
            self.polecenia.append(cmd[0])
            out = self.lsblk if cmd[0] == "lsblk" else ""
            return subprocess.CompletedProcess(cmd, 0, out, "")

        def run_critical(cmd, desc, **kwargs):
            self.polecenia.append(cmd[0])
            raise DotarlDoDysku(cmd[0])

        for patch in (mock.patch.object(inst.subprocess, "run", run),
                      mock.patch.object(inst, "run_critical", run_critical),
                      mock.patch.object(inst, "prepare_pacman_locks", lambda: None),
                      mock.patch.object(inst, "get_live_media_disks", lambda: set()),
                      mock.patch.object(inst.os, "system", lambda *_: 0),
                      mock.patch.object(inst.time, "sleep", lambda *_: None)):
            patch.start()
            self.addCleanup(patch.stop)

    def instaluj(self):
        with tempfile.TemporaryDirectory() as cel, contextlib.redirect_stdout(io.StringIO()):
            inst.run_installation_steps({"password": self.haslo}, self.cfg,
                                        {"users": [{"password": self.haslo}]}, self.cfg["disk"], Path(cel))

    def odrzucone(self):
        with self.assertRaises(inst.InstallError):
            self.instaluj()
        self.assertNotIn("wipefs", self.polecenia)


class PrzedCzyszczeniem(Baza):
    def test_dobre_dane_dochodza_do_dysku(self):
        with self.assertRaises(DotarlDoDysku):
            self.instaluj()

    def test_zle_nazwy_uzytkownika(self):
        for nazwa in ("michał", "łukasz", "root", "bin", "mail", "users", "audio", "gdm", "sddm", "wheel",
                      "Jan", "1jan", "jan kowalski", "jan:x", "a" * 32, ""):
            with self.subTest(nazwa=nazwa):
                self.cfg["user"] = {"username": nazwa}
                self.odrzucone()
                self.assertFalse(inst.validate_username(nazwa)[0])

    def test_dobre_nazwy_uzytkownika(self):
        for nazwa in ("jan", "anna-maria", "kuba_2", "oksavi", "a" * 31):
            with self.subTest(nazwa=nazwa):
                self.assertTrue(inst.validate_username(nazwa)[0])

    def test_pozostale_dane(self):
        dobre = dict(self.cfg)
        for klucz, wartosc in (("hostname", "mój komputer"), ("hostname", "-x"), ("timezone", "Europa/Warszawa"),
                               ("timezone", "../../etc/passwd"), ("kb_layout", "xx"), ("sys_locale", "polski"),
                               ("filesystem", "ntfs"), ("desktop", "cinnamon"), ("nvidia", "stary")):
            with self.subTest(klucz=klucz, wartosc=wartosc):
                self.cfg = dict(dobre, **{klucz: wartosc})
                self.odrzucone()

    def test_haslo(self):
        for haslo in ("a\nroot:b", "a\rb"):
            with self.subTest(haslo=haslo):
                self.haslo = haslo
                self.odrzucone()

    def test_dysk(self):
        for opis in ("disk 0 8000000000\n", "disk 1 500000000000\n", "part 0 500000000000\n", ""):
            with self.subTest(lsblk=opis):
                self.lsblk = opis
                self.odrzucone()

    def test_nie_pyta_o_potwierdzenie_przy_zlych_danych(self):
        self.cfg["user"] = {"username": "michał"}
        stan = {"password": self.haslo}
        with tempfile.TemporaryDirectory() as tmp, \
                mock.patch.object(inst, "generate_install_configs", lambda s: None), \
                mock.patch.object(inst, "CONFIG_PATH", Path(tmp, "c.json")), \
                mock.patch.object(inst, "CREDS_PATH", Path(tmp, "h.json")), \
                mock.patch.object(inst, "confirm_disk_wipe") as potwierdz, \
                mock.patch("builtins.input", lambda *_: ""), contextlib.redirect_stdout(io.StringIO()):
            potwierdz.return_value = False
            inst.CONFIG_PATH.write_text(inst.json.dumps(self.cfg))
            inst.CREDS_PATH.write_text(inst.json.dumps({"users": [{"password": self.haslo}]}))
            self.assertFalse(inst.execute_oksavi_installation(stan))
        potwierdz.assert_not_called()


if __name__ == "__main__":
    unittest.main()
