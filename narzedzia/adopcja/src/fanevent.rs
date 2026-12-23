//! Zdarzenia fanotify w trybie FID (`FAN_REPORT_DFID_NAME`): parsowanie
//! surowego bufora z `read(2)`. W tym trybie jądro nie daje deskryptora
//! pliku, tylko uchwyt katalogu (`file_handle`) i nazwę wpisu – dzięki temu
//! widać też `FAN_CREATE` (dowiązania symboliczne), `FAN_MOVED_TO` i `FAN_ATTRIB`.

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Handle {
    pub fsid: [u8; 8],
    pub handle_type: i32,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FidEvent {
    pub mask: u64,
    pub pid: i32,
    /// Uchwyt katalogu, w którym nastąpiło zdarzenie.
    pub dir: Option<Handle>,
    /// Nazwa wpisu w tym katalogu (bez `.` dla zdarzeń na samym katalogu).
    pub name: Option<Vec<u8>>,
}

/// `sizeof(struct fanotify_event_metadata)`.
const META_LEN: usize = 24;
const METADATA_VERSION: u8 = 3;
const INFO_TYPE_DFID_NAME: u8 = 2;
const INFO_TYPE_DFID: u8 = 3;

fn bytes<const N: usize>(b: &[u8], off: usize) -> Option<[u8; N]> {
    b.get(off..off.checked_add(N)?)?.try_into().ok()
}

fn u16_at(b: &[u8], off: usize) -> Option<u16> {
    bytes(b, off).map(u16::from_ne_bytes)
}

fn u32_at(b: &[u8], off: usize) -> Option<u32> {
    bytes(b, off).map(u32::from_ne_bytes)
}

fn i32_at(b: &[u8], off: usize) -> Option<i32> {
    bytes(b, off).map(i32::from_ne_bytes)
}

/// `fanotify_event_info_fid`: nagłówek (4), fsid (8), `file_handle`
/// (handle_bytes: 4, handle_type: 4, f_handle), reszta rekordu (nazwa).
fn parse_fid(rec: &[u8]) -> Option<(Handle, &[u8])> {
    let fsid = bytes::<8>(rec, 4)?;
    let len = u32_at(rec, 12)? as usize;
    let handle_type = i32_at(rec, 16)?;
    let end = 20usize.checked_add(len)?;
    let handle = rec.get(20..end)?;
    Some((
        Handle {
            fsid,
            handle_type,
            bytes: handle.to_vec(),
        },
        &rec[end..],
    ))
}

/// Wszystkie poprawne zdarzenia z bufora; uszkodzony rekord kończy parsowanie.
/// Długości pochodzą od jądra, ale i tak każda jest sprawdzana względem bufora.
pub fn parse(buf: &[u8]) -> Vec<FidEvent> {
    let mut out = Vec::new();
    let mut off = 0usize;
    while off + META_LEN <= buf.len() {
        let Some(len) = u32_at(buf, off).map(|l| l as usize) else {
            break;
        };
        if len < META_LEN || len > buf.len() - off || buf[off + 4] != METADATA_VERSION {
            break;
        }
        let ev = &buf[off..off + len];
        let meta_len = u16_at(ev, 6).unwrap_or(0) as usize;
        let (Some(mask), Some(pid)) = (bytes::<8>(ev, 8).map(u64::from_ne_bytes), i32_at(ev, 20))
        else {
            break;
        };
        if meta_len < META_LEN || meta_len > len {
            break;
        }
        let mut event = FidEvent {
            mask,
            pid,
            dir: None,
            name: None,
        };
        let mut i = meta_len;
        while i + 4 <= len {
            let info_type = ev[i];
            let info_len = u16_at(ev, i + 2).unwrap_or(0) as usize;
            if info_len < 4 || info_len > len - i {
                break;
            }
            let rec = &ev[i..i + info_len];
            if matches!(info_type, INFO_TYPE_DFID_NAME | INFO_TYPE_DFID)
                && event.dir.is_none()
                && let Some((handle, rest)) = parse_fid(rec)
            {
                event.dir = Some(handle);
                if info_type == INFO_TYPE_DFID_NAME {
                    let name = rest.split(|b| *b == 0).next().unwrap_or(&[]);
                    if !name.is_empty() && name != b"." {
                        event.name = Some(name.to_vec());
                    }
                }
            }
            i += info_len;
        }
        out.push(event);
        off += len;
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Rekord `fanotify_event_metadata` + `fanotify_event_info_fid` (DFID_NAME).
    pub fn record(mask: u64, pid: i32, handle: &[u8], name: &str) -> Vec<u8> {
        let mut info = Vec::new();
        info.push(2u8); // FAN_EVENT_INFO_TYPE_DFID_NAME
        info.push(0u8);
        info.extend_from_slice(&0u16.to_ne_bytes()); // len – uzupełniane niżej
        info.extend_from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]); // fsid
        info.extend_from_slice(&(handle.len() as u32).to_ne_bytes());
        info.extend_from_slice(&1i32.to_ne_bytes()); // handle_type
        info.extend_from_slice(handle);
        info.extend_from_slice(name.as_bytes());
        info.push(0);
        while info.len() % 4 != 0 {
            info.push(0);
        }
        let len = info.len() as u16;
        info[2..4].copy_from_slice(&len.to_ne_bytes());
        let mut ev = Vec::new();
        ev.extend_from_slice(&((24 + info.len()) as u32).to_ne_bytes());
        ev.push(3); // FANOTIFY_METADATA_VERSION
        ev.push(0);
        ev.extend_from_slice(&24u16.to_ne_bytes());
        ev.extend_from_slice(&mask.to_ne_bytes());
        ev.extend_from_slice(&(-1i32).to_ne_bytes()); // FAN_NOFD
        ev.extend_from_slice(&pid.to_ne_bytes());
        ev.extend(info);
        ev
    }

    #[test]
    fn parses_dfid_name_records() {
        let mut buf = record(0x100, 4242, &[9, 9, 9, 9, 9, 9, 9, 9], "tool-link");
        buf.extend(record(0x80, 77, &[1, 2, 3], "app"));
        let evs = parse(&buf);
        assert_eq!(evs.len(), 2, "{evs:?}");
        assert_eq!(evs[0].mask, 0x100);
        assert_eq!(evs[0].pid, 4242);
        assert_eq!(evs[0].name.as_deref(), Some(&b"tool-link"[..]));
        let h = evs[0].dir.as_ref().unwrap();
        assert_eq!(h.fsid, [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(h.handle_type, 1);
        assert_eq!(h.bytes, [9; 8]);
        assert_eq!(evs[1].dir.as_ref().unwrap().bytes, [1, 2, 3]);
        assert_eq!(evs[1].name.as_deref(), Some(&b"app"[..]));
    }

    #[test]
    fn rejects_truncated_and_lying_records() {
        let buf = record(0x8, 1, &[1, 2, 3, 4], "x");
        assert!(parse(&buf[..buf.len() - 3]).is_empty(), "ucięty rekord");
        let mut lying = buf.clone();
        lying[0..4].copy_from_slice(&10_000u32.to_ne_bytes());
        assert!(parse(&lying).is_empty(), "event_len poza buforem");
        let mut bad_handle = buf.clone();
        bad_handle[24 + 12..24 + 16].copy_from_slice(&4000u32.to_ne_bytes());
        let evs = parse(&bad_handle);
        assert!(
            evs.iter().all(|e| e.dir.is_none()),
            "handle_bytes poza rekordem"
        );
        // Przepełnienie kolejki: sam nagłówek, bez rekordów info.
        let mut ovf = Vec::new();
        ovf.extend_from_slice(&24u32.to_ne_bytes());
        ovf.extend_from_slice(&[3, 0]);
        ovf.extend_from_slice(&24u16.to_ne_bytes());
        ovf.extend_from_slice(&0x4000u64.to_ne_bytes());
        ovf.extend_from_slice(&(-1i32).to_ne_bytes());
        ovf.extend_from_slice(&0i32.to_ne_bytes());
        let evs = parse(&ovf);
        assert_eq!(evs.len(), 1);
        assert_eq!(evs[0].mask, 0x4000);
        assert!(evs[0].dir.is_none());
    }

    #[test]
    fn self_name_dot_means_the_directory_itself() {
        let evs = parse(&record(0x4, 1, &[1], "."));
        assert_eq!(evs[0].name, None);
    }
}
