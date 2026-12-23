//! Jedyne miejsce w adopcji z kodem `unsafe`: `open_by_handle_at(2)`.
//!
//! fanotify w trybie FID (`FAN_REPORT_DFID_NAME`) zgłasza katalog jako
//! `file_handle`, a nie deskryptor. Ani `nix`, ani `rustix`, ani biblioteka
//! standardowa nie mają bezpiecznego opakowania tego wywołania, a obce małe
//! crate'y w daemonie działającym jako root to ryzyko łańcucha dostaw – więc
//! ten jeden blok jest tutaj, wydzielony i opisany. Główny crate ma
//! `unsafe_code = "forbid"`.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

/// `MAX_HANDLE_SZ` z `<linux/exportfs.h>`.
pub const MAX_HANDLE_SZ: usize = 128;

/// Otwiera obiekt opisany uchwytem (`handle_type`, `handle`) na systemie
/// plików, do którego należy `mount`. `flags` jak w `open(2)` (np. `O_PATH`);
/// `O_CLOEXEC` jest dodawane zawsze. Wymaga `CAP_DAC_READ_SEARCH`.
pub fn open_by_handle_at(
    mount: BorrowedFd<'_>,
    handle_type: i32,
    handle: &[u8],
    flags: i32,
) -> io::Result<OwnedFd> {
    if handle.is_empty() || handle.len() > MAX_HANDLE_SZ {
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    // struct file_handle { unsigned int handle_bytes; int handle_type;
    //                      unsigned char f_handle[]; } – wyrównanie 4 bajty,
    // więc bufor z u32: nagłówek w dwóch słowach, potem bajty uchwytu.
    let mut buf = vec![0u32; 2 + handle.len().div_ceil(4)];
    buf[0] = handle.len() as u32;
    buf[1] = u32::from_ne_bytes(handle_type.to_ne_bytes());
    for (k, chunk) in handle.chunks(4).enumerate() {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        buf[2 + k] = u32::from_ne_bytes(word);
    }
    // SAFETY: `buf` to zainicjalizowany, wyrównany do 4 bajtów obszar
    // o rozmiarze 8 + handle_bytes (zaokrąglonym w górę), czyli poprawna
    // `struct file_handle` z `handle_bytes` bajtami `f_handle`; jądro czyta
    // najwyżej tyle bajtów (sprawdzamy MAX_HANDLE_SZ). `mount` jest ważnym
    // deskryptorem przez cały czas wywołania (pożyczka `BorrowedFd`).
    let fd = unsafe {
        libc::open_by_handle_at(
            mount.as_raw_fd(),
            buf.as_mut_ptr().cast::<libc::file_handle>(),
            flags | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` to nowy deskryptor zwrócony przez jądro, którego nikt
    // inny nie posiada – przejmujemy go na własność.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    #[test]
    fn rejects_bad_sizes_without_a_syscall() {
        let dir = std::fs::File::open("/").unwrap();
        for h in [&[][..], &[0u8; MAX_HANDLE_SZ + 1][..]] {
            let e = open_by_handle_at(dir.as_fd(), 1, h, libc::O_PATH).unwrap_err();
            assert_eq!(e.raw_os_error(), Some(libc::EINVAL));
        }
    }

    /// Bez roota jądro odmawia (EPERM) zanim zinterpretuje uchwyt – to
    /// potwierdza, że wywołanie dochodzi do jądra z poprawnym buforem.
    #[test]
    fn unprivileged_call_is_refused_by_the_kernel() {
        if std::fs::metadata("/proc/self")
            .map(|m| std::os::unix::fs::MetadataExt::uid(&m) == 0)
            .unwrap_or(true)
        {
            return;
        }
        let dir = std::fs::File::open("/").unwrap();
        let e =
            open_by_handle_at(dir.as_fd(), 1, &[1, 2, 3, 4, 5, 6, 7, 8], libc::O_PATH).unwrap_err();
        assert_eq!(e.raw_os_error(), Some(libc::EPERM), "{e}");
    }
}
