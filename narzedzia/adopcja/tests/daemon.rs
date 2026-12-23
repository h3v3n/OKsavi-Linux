//! Test daemona na prawdziwym fanotify. Wymaga roota (CAP_SYS_ADMIN), więc
//! jest domyślnie pomijany:
//!
//! ```sh
//! cargo test --test daemon --no-run && sudo target/debug/deps/daemon-* --ignored
//! ```
//!
//! Wszystko dzieje się w katalogu tymczasowym (`--root`) w `/var/tmp`
//! (nie tmpfs: tryb FID wymaga systemu plików z uchwytami, np. ext4/btrfs).
//! Scenariusz opisany w TESTY-VM.md.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::process::{Command, Stdio};
use std::time::Duration;

#[test]
#[ignore = "wymaga roota (fanotify)"]
fn daemon_records_session_from_fanotify() {
    if fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(1) != 0 {
        eprintln!("pomijam: test wymaga roota");
        return;
    }
    let dir = tempfile::tempdir_in("/var/tmp").unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("srv/app")).unwrap();
    // Katalog przygotowany poza obserwowanym drzewem, potem przeniesiony jednym rename.
    fs::create_dir_all(root.join("staging/tool2/bin")).unwrap();
    fs::write(root.join("staging/tool2/bin/tool2"), "b").unwrap();
    fs::create_dir_all(root.join("var/lib/pacman/local")).unwrap();
    let cfg = root.join("adopcja.toml");
    fs::write(&cfg, "watch = [\"/srv\"]\nidle_timeout_secs = 1\n").unwrap();

    let mut daemon = Command::new(env!("CARGO_BIN_EXE_adopcja"))
        .arg("--root")
        .arg(root)
        .arg("--config")
        .arg(&cfg)
        .arg("daemon")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));

    let script = format!(
        "echo a > {r}/srv/app/tool && ln -s tool {r}/srv/app/tool-link && echo t > {r}/srv/app/x.tmp \
         && mv {r}/staging/tool2 {r}/srv/app/tool2 && chmod +x {r}/srv/app/tool",
        r = root.display()
    );
    let st = Command::new("sh").args(["-c", &script]).status().unwrap();
    assert!(st.success());
    std::thread::sleep(Duration::from_secs(4));

    Command::new("kill")
        .arg(daemon.id().to_string())
        .status()
        .unwrap();
    daemon.wait().unwrap();

    let pending: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.join("var/lib/adopcja/pending.json")).unwrap(),
    )
    .unwrap();
    let files: Vec<&str> = pending["candidates"][0]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f.as_str().unwrap())
        .collect();
    assert_eq!(
        files,
        vec![
            "/srv/app/tool",
            "/srv/app/tool-link",
            "/srv/app/tool2/bin/tool2",
            // Pozostałość w katalogu instalacji: bez niej coś zostałoby po pacman -R.
            "/srv/app/x.tmp"
        ]
    );
    assert_eq!(pending["candidates"][0]["source"], "daemon");
}
