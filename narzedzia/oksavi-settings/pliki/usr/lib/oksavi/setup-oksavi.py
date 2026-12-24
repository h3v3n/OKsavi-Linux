#!/usr/bin/env python3

import argparse
import os
import re
import shutil
import sys
from pathlib import Path

# Adres repozytorium Oksavi na GitHubie - jedyne miejsce do zmiany (czytaja go tez build.sh i instalator).
# "UZUPELNIJ" w adresie = jeszcze nieustawiony; wtedy system nie dostaje repozytorium pacmana.
REPO_URL = "https://github.com/h3v3n/OKsavi-Linux"

OS_RELEASE_CONTENT = f"""NAME="OKsavi Linux"
PRETTY_NAME="OKsavi Linux"
VERSION="1.0"
VERSION_ID="1.0"
ID=oksavi
ID_LIKE=arch
BUILD_ID=rolling
ANSI_COLOR="1;32"
HOME_URL="{REPO_URL}"
DOCUMENTATION_URL="{REPO_URL}#readme"
SUPPORT_URL="{REPO_URL}/issues"
BUG_REPORT_URL="{REPO_URL}/issues"
LOGO=oksavilinux
"""

LSB_RELEASE_CONTENT = """DISTRIB_ID="OKsavi"
DISTRIB_RELEASE="rolling"
DISTRIB_DESCRIPTION="OKsavi Linux (linux-lts)"
"""

ISSUE_CONTENT = """OKsavi Linux (linux-lts) \\r (\\l)

"""

ZRAM_GENERATOR_CONTENT = """[zram0]
zram-size = ram
compression-algorithm = zstd
swap-priority = 100
fs-type = swap
"""

BASH_FASTFETCH_SNIPPET = """
if [[ $- == *i* ]] && [[ -z "${OKSAVI_FASTFETCH_SHOWN:-}" ]] && [[ "$(tty 2>/dev/null)" != "/dev/tty1" ]]; then
    if command -v fastfetch >/dev/null 2>&1; then
        export OKSAVI_FASTFETCH_SHOWN=1
        fastfetch
    fi
fi
"""

ZSH_FASTFETCH_SNIPPET = """
if [[ -o interactive ]] && [[ -z "${OKSAVI_FASTFETCH_SHOWN:-}" ]] && [[ "$(tty 2>/dev/null)" != "/dev/tty1" ]]; then
    if command -v fastfetch >/dev/null 2>&1; then
        export OKSAVI_FASTFETCH_SHOWN=1
        fastfetch
    fi
fi
"""


def cpu_is_amd():
    """True, gdy procesor to AMD (vendor_id AuthenticAMD w /proc/cpuinfo).
    Skrypt dziala na nosniku live tego samego komputera, wiec CPU hosta = CPU celu."""
    try:
        with open("/proc/cpuinfo", "r", encoding="utf-8", errors="ignore") as f:
            for line in f:
                if line.startswith("vendor_id"):
                    return "AuthenticAMD" in line
    except OSError:
        pass
    return False


def kernel_tuning_params():
    """Parametry strojenia jadra wspolne dla GRUB i systemd-boot.
    zswap.enabled=0 - brak podwojnej kompresji (swap obsluguje zRAM),
    amd_pstate=active - tylko na procesorach AMD."""
    params = ["nowatchdog", "split_lock_mitigate=0", "transparent_hugepage=madvise", "zswap.enabled=0"]
    if cpu_is_amd():
        params.insert(0, "amd_pstate=active")
    return " ".join(params)


def add_missing_kernel_params(content, params):
    """Dopisuje do GRUB_CMDLINE_LINUX_DEFAULT tylko parametry, których nazwy tam nie ma.
    Nic nie usuwa i nie zmienia wartości. Linii o nietypowej składni nie rusza."""
    key = re.compile(r"^[ \t]*GRUB_CMDLINE_LINUX_DEFAULT[ \t]*=", flags=re.MULTILINE)
    if not key.search(content):
        if content and not content.endswith("\n"):
            content += "\n"
        return content + f'GRUB_CMDLINE_LINUX_DEFAULT="{params}"\n'

    def extend(match):
        value = match.group("value")
        have = {item.split("=", 1)[0] for item in value.split()}
        missing = [item for item in params.split() if item.split("=", 1)[0] not in have]
        if not missing:
            return match.group(0)
        value = " ".join([value.rstrip(), *missing]).strip()
        return f'{match.group("head")}{match.group("q")}{value}{match.group("q")}{match.group("tail")}'

    return re.sub(
        r"""^(?P<head>[ \t]*GRUB_CMDLINE_LINUX_DEFAULT=)(?P<q>["'])(?P<value>(?:(?!(?P=q))[^\n])*)(?P=q)(?P<tail>[ \t]*(?:#[^\n]*)?)$""",
        extend,
        content,
        flags=re.MULTILINE,
    )


def add_missing_ignored(content, packages=("linux", "linux-headers")):
    """Dopisuje brakujące pakiety do IgnorePkg w [options] osobną linią (pacman sumuje linie).
    Istniejących linii nie zmienia."""
    lines = content.split("\n")
    section, header, last, present = None, None, None, set()
    for number, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("[") and stripped.endswith("]"):
            section = stripped[1:-1]
            if section == "options" and header is None:
                header = number
            continue
        match = re.match(r"[ \t]*(\x23[ \t]*)?IgnorePkg[ \t]*=(.*)", line)
        if section == "options" and match:
            last = number
            if not match.group(1):
                present.update(match.group(2).split("#")[0].split())
    missing = [name for name in packages if name not in present]
    if header is None or not missing:
        return content
    lines.insert((header if last is None else last) + 1, "IgnorePkg   = " + " ".join(missing))
    return "\n".join(lines)


def enforce_pacman_kernel_lock_and_multilib(root_dir):
    pacman_conf = root_dir / "etc" / "pacman.conf"
    if not pacman_conf.is_file():
        return
    try:
        content = pacman_conf.read_text(encoding="utf-8")
        updated = add_missing_ignored(content)

        if not re.search(r"^\s*\[multilib\]", updated, flags=re.MULTILINE):
            updated = re.sub(
                r"^\s*\x23\s*\[multilib\]\s*\n\s*\x23\s*Include\s*=\s*/etc/pacman\.d/mirrorlist",
                "[multilib]\nInclude = /etc/pacman.d/mirrorlist",
                updated,
                flags=re.MULTILINE,
            )
            if not re.search(r"^\s*\[multilib\]", updated, flags=re.MULTILINE):
                updated = updated.rstrip() + "\n\n[multilib]\nInclude = /etc/pacman.d/mirrorlist\n"

        if updated != content:
            pacman_conf.write_text(updated, encoding="utf-8")
    except OSError:
        pass


def enforce_memory_and_gaming_services(root_dir):
    zram_conf = root_dir / "etc" / "systemd" / "zram-generator.conf"
    try:
        zram_conf.parent.mkdir(parents=True, exist_ok=True)
        zram_conf.write_text(ZRAM_GENERATOR_CONTENT, encoding="utf-8")
    except OSError:
        pass

    wants_dir = root_dir / "etc" / "systemd" / "system" / "multi-user.target.wants"
    oomd_link = wants_dir / "systemd-oomd.service"
    dbus_link = root_dir / "etc" / "systemd" / "system" / "dbus-org.freedesktop.oom1.service"
    for link_path in (oomd_link, dbus_link):
        try:
            link_path.parent.mkdir(parents=True, exist_ok=True)
            if link_path.exists() and not link_path.is_symlink():
                link_path.unlink()
            if not link_path.exists() and not link_path.is_symlink():
                os.symlink("/usr/lib/systemd/system/systemd-oomd.service", link_path)
        except OSError:
            pass

    is_live_iso_build = (root_dir / "etc" / "mkinitcpio.conf.d" / "archiso.conf").is_file()
    target_services = ("oksavi-rfkill-unblock.service",) if is_live_iso_build else (
        "oksavi-rfkill-unblock.service",
        "oksavi-flathub.service",
    )

    for sys_svc in target_services:
        svc_file = root_dir / "usr" / "lib" / "systemd" / "system" / sys_svc
        svc_link = wants_dir / sys_svc
        if svc_file.is_file():
            try:
                wants_dir.mkdir(parents=True, exist_ok=True)
                if svc_link.exists() and not svc_link.is_symlink():
                    svc_link.unlink()
                if not svc_link.exists() and not svc_link.is_symlink():
                    os.symlink(f"/usr/lib/systemd/system/{sys_svc}", svc_link)
            except OSError:
                pass

    user_wants_dir = root_dir / "etc" / "systemd" / "user" / "default.target.wants"
    gamemode_link = user_wants_dir / "gamemoded.service"
    try:
        if gamemode_link.exists() or gamemode_link.is_symlink():
            gamemode_link.unlink()
    except OSError:
        pass


def configure_shell_fastfetch(root_dir):
    bash_rc = root_dir / "etc" / "bash.bashrc"
    if bash_rc.is_file():
        try:
            b_txt = bash_rc.read_text(encoding="utf-8")
            if "OKSAVI_FASTFETCH_SHOWN" not in b_txt:
                bash_rc.write_text(b_txt.rstrip() + "\n" + BASH_FASTFETCH_SNIPPET, encoding="utf-8")
        except OSError:
            pass

    zsh_rc = root_dir / "etc" / "zsh" / "zshrc"
    if zsh_rc.is_file():
        try:
            z_txt = zsh_rc.read_text(encoding="utf-8")
            if "OKSAVI_FASTFETCH_SHOWN" not in z_txt:
                zsh_rc.write_text(z_txt.rstrip() + "\n" + ZSH_FASTFETCH_SNIPPET, encoding="utf-8")
        except OSError:
            pass


def apply_os_branding(root_dir):
    if not root_dir.exists():
        return

    usr_lib_os_release = root_dir / "usr" / "lib" / "os-release"
    etc_os_release = root_dir / "etc" / "os-release"
    etc_lsb_release = root_dir / "etc" / "lsb-release"
    etc_issue = root_dir / "etc" / "issue"

    try:
        usr_lib_os_release.parent.mkdir(parents=True, exist_ok=True)
        usr_lib_os_release.write_text(OS_RELEASE_CONTENT, encoding="utf-8")

        etc_os_release.parent.mkdir(parents=True, exist_ok=True)
        if not etc_os_release.is_symlink() and not etc_os_release.exists():
            os.symlink("../usr/lib/os-release", etc_os_release)
        elif etc_os_release.exists() and not etc_os_release.is_symlink():
            etc_os_release.write_text(OS_RELEASE_CONTENT, encoding="utf-8")

        etc_lsb_release.write_text(LSB_RELEASE_CONTENT, encoding="utf-8")
        etc_issue.write_text(ISSUE_CONTENT, encoding="utf-8")
    except OSError as exc:
        print(f"[OKsavi] Blad zapisu w {root_dir}: {exc}", file=sys.stderr)

    enforce_pacman_kernel_lock_and_multilib(root_dir)
    enforce_memory_and_gaming_services(root_dir)
    configure_shell_fastfetch(root_dir)

    kcm_about = root_dir / "etc" / "xdg" / "kcm-about-distrorc"
    try:
        kcm_about.parent.mkdir(parents=True, exist_ok=True)
        kcm_about.write_text(
            f"[General]\nLogoPath=/usr/share/pixmaps/oksavilinux.png\nWebsite={REPO_URL}\nVariant=LTS Gaming Edition (linux-lts)\n",
            encoding="utf-8",
        )
    except OSError:
        pass

    default_grub = root_dir / "etc" / "default" / "grub"
    if default_grub.is_file():
        try:
            content = default_grub.read_text(encoding="utf-8")
            updated = re.sub(
                r"^GRUB_DISTRIBUTOR=.*$",
                'GRUB_DISTRIBUTOR="OKsavi"',  # GRUB sam dopisuje "Linux"
                content,
                flags=re.MULTILINE,
            )
            cmdline = f"quiet loglevel=3 udev.log_level=3 {kernel_tuning_params()}"
            updated = add_missing_kernel_params(updated, cmdline)
            if "GRUB_COLOR_NORMAL" not in updated:
                updated += '\nGRUB_COLOR_NORMAL="light-green/black"\nGRUB_COLOR_HIGHLIGHT="black/green"\n'
            if "GRUB_BACKGROUND" not in updated and (root_dir / "usr" / "share" / "pixmaps" / "oksavi-splash.png").is_file():
                updated += 'GRUB_BACKGROUND="/usr/share/pixmaps/oksavi-splash.png"\n'
            # /boot lezy w subwolumenie "@" - grub-btrfs ma uzyc domyslnego wykrywania partycji startowej.
            updated = re.sub(r"^\s*GRUB_BTRFS_OVERRIDE_BOOT_PARTITION_DETECTION\s*=.*\n?", "", updated, flags=re.MULTILINE)
            # Ustawione przez użytkownika (linia bez #) zostaje; domyślną, zakomentowaną włączamy.
            if not re.search(r"^[ \t]*GRUB_DISABLE_OS_PROBER[ \t]*=", updated, flags=re.MULTILINE):
                updated, found = re.subn(
                    r"^[ \t]*\x23[ \t]*GRUB_DISABLE_OS_PROBER[ \t]*=.*$",
                    "GRUB_DISABLE_OS_PROBER=false",
                    updated,
                    count=1,
                    flags=re.MULTILINE,
                )
                if not found:
                    updated += "GRUB_DISABLE_OS_PROBER=false\n"
            if updated != content:
                default_grub.write_text(updated, encoding="utf-8")
        except OSError:
            pass


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--root", default="/")
    args = parser.parse_args()
    root_path = Path(args.root).resolve()

    apply_os_branding(root_path)


if __name__ == "__main__":
    main()
