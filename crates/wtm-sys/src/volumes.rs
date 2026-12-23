//! Drive letters with their label, file system and free space.

use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW,
};
use windows::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetThreadErrorMode, THREAD_ERROR_MODE,
};
use windows::core::PCWSTR;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    Optical,
    RamDisk,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Volume {
    /// Root path, e.g. `C:\`.
    pub root: String,
    pub label: String,
    pub file_system: String,
    pub kind: DriveKind,
    pub total: u64,
    /// Free space available to the calling user (quotas applied).
    pub free: u64,
}

impl Volume {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.free)
    }

    /// Share of the volume in use, 0..=100.
    pub fn used_percent(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.used() as f64 / self.total as f64 * 100.0) as f32
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn text(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Every drive letter with media. Drives without media (an empty card reader
/// or DVD drive) and drives that do not answer are left out. A network drive
/// that is slow to answer delays the call, so call it off the UI thread.
pub fn volumes() -> Vec<Volume> {
    let mut buf = [0u16; 512];
    // SAFETY: `buf` is writable for its length.
    let len = unsafe { GetLogicalDriveStringsW(Some(&mut buf)) } as usize;
    let roots: Vec<String> = if len == 0 || len > buf.len() {
        Vec::new()
    } else {
        buf[..len]
            .split(|&c| c == 0)
            .filter(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect()
    };
    volumes_at(&roots)
}

/// The volumes at these roots (`C:\`) only, such as the letters of local
/// physical disks, which answer at once; roots without media are left out.
pub fn volumes_at(roots: &[String]) -> Vec<Volume> {
    let mut previous = THREAD_ERROR_MODE::default();
    // SAFETY: plain FFI; suppresses "insert a disk" dialogs on this thread
    // only, and the previous mode is restored below.
    let _ = unsafe {
        SetThreadErrorMode(
            SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX,
            Some(&mut previous),
        )
    };
    let list = roots.iter().take(26).filter_map(|r| volume(r)).collect();
    // SAFETY: restores the mode saved above.
    let _ = unsafe { SetThreadErrorMode(previous, None) };
    list
}

/// The drive root of an absolute `X:\...` path, such as `C:\`; `None` for
/// relative, UNC and device paths.
fn drive_root(path: &str) -> Option<String> {
    let mut chars = path.chars();
    match (chars.next(), chars.next(), chars.next()) {
        (Some(letter), Some(':'), Some('\\')) if letter.is_ascii_alphabetic() => {
            Some(format!("{}:\\", letter.to_ascii_uppercase()))
        }
        _ => None,
    }
}

/// Whether `path` is on a local fixed drive, so reading it answers at once:
/// not a mapped network drive (a lost share can stall for many seconds),
/// a removable or optical drive (an empty one can ask for media), or a
/// UNC or device path. Asking Windows the drive type touches no media.
pub fn on_fixed_drive(path: &str) -> bool {
    let Some(root) = drive_root(path) else {
        return false;
    };
    let root = wide(&root);
    // SAFETY: `root` is NUL-terminated and outlives the call.
    unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) == 3 }
}

/// Whether `path` is on a local fixed drive and still is once every link in
/// it is followed. A folder can be replaced by a link to another computer
/// after a program was started from it; opening the path then sends that
/// computer this account's sign-in.
///
/// The links are read, not followed, so asking contacts nobody. A link made
/// between this and the opening is not seen.
pub fn stays_on_fixed_drives(path: &str) -> bool {
    on_fixed_drive(path)
        && links_stay_local(
            path,
            |p| match std::fs::symlink_metadata(p) {
                Ok(meta) if meta.file_type().is_symlink() => std::fs::read_link(p)
                    .map(|target| Some(target.to_string_lossy().into_owned()))
                    .map_err(drop),
                Ok(_) => Ok(None),
                Err(_) => Err(()),
            },
            on_fixed_drive,
        )
}

/// Longer chains than any real one, and those that go in a circle.
const MAX_LINKS: usize = 32;

/// `link` gives a path's target when its last part is a link.
fn links_stay_local(
    path: &str,
    link: impl Fn(&std::path::Path) -> Result<Option<String>, ()>,
    fixed: impl Fn(&str) -> bool,
) -> bool {
    use std::path::{Component, Path, PathBuf};
    let mut todo = PathBuf::from(path);
    'links: for _ in 0..MAX_LINKS {
        let mut done = PathBuf::new();
        let parts: Vec<_> = todo.components().collect();
        for (i, part) in parts.iter().enumerate() {
            match part {
                Component::Prefix(_) | Component::RootDir => {
                    done.push(part);
                    continue;
                }
                Component::CurDir => continue,
                Component::ParentDir => {
                    done.pop();
                    continue;
                }
                Component::Normal(name) => {
                    // Windows drops a dot or space at the end of a path but
                    // not inside one, so such a folder would be looked up here
                    // under another name than it is opened by. A colon names
                    // a stream. No installed program has either.
                    let name = name.to_string_lossy();
                    if name.ends_with(['.', ' ']) || name.contains(':') {
                        return false;
                    }
                    done.push(name.as_ref());
                }
            }
            let target = match link(&done) {
                Err(()) => return false,
                Ok(None) => continue,
                Ok(Some(target)) => target,
            };
            // Absolute targets come with or without this prefix; after it, only
            // a drive is accepted, not `UNC\server` or a volume by name.
            let (target, verbatim) = match target.strip_prefix(r"\\?\") {
                Some(rest) => (rest, true),
                None => (target.as_str(), false),
            };
            if verbatim && !fixed(target) {
                return false;
            }
            let mut next = if Path::new(target).is_absolute() {
                if !fixed(target) {
                    return false;
                }
                PathBuf::from(target)
            } else if target.starts_with(['\\', '/']) || target.contains(':') {
                // On this drive's root, or a volume or device by name.
                return false;
            } else {
                done.parent().unwrap_or(Path::new("")).join(target)
            };
            next.extend(&parts[i + 1..]);
            todo = next;
            continue 'links;
        }
        return true;
    }
    false
}

fn volume(root: &str) -> Option<Volume> {
    let path = wide(root);
    // SAFETY: `path` is NUL-terminated and outlives the call.
    let kind = match unsafe { GetDriveTypeW(PCWSTR(path.as_ptr())) } {
        2 => DriveKind::Removable,
        3 => DriveKind::Fixed,
        4 => DriveKind::Network,
        5 => DriveKind::Optical,
        6 => DriveKind::RamDisk,
        // 0 unknown, 1 no root directory.
        1 => return None,
        _ => DriveKind::Unknown,
    };
    let mut label = [0u16; 261];
    let mut fs = [0u16; 261];
    // SAFETY: both buffers are writable for their lengths; the optional
    // out-pointers are not requested.
    unsafe {
        GetVolumeInformationW(
            PCWSTR(path.as_ptr()),
            Some(&mut label),
            None,
            None,
            None,
            Some(&mut fs),
        )
    }
    .ok()?;
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: the out-pointers reference live u64s.
    unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(path.as_ptr()),
            Some(&mut free),
            Some(&mut total),
            None,
        )
    }
    .ok()?;
    Some(Volume {
        root: root.to_owned(),
        label: text(&label),
        file_system: text(&fs),
        kind,
        total,
        free,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_followed_on_paper_and_may_not_leave_the_local_drives() {
        let links = |p: &std::path::Path| {
            Ok(match p.to_str().unwrap() {
                r"C:\Apps\moved" => Some(r"\\?\D:\Apps".to_owned()),
                r"C:\Apps\shared" => Some(r"\\?\UNC\server\share".to_owned()),
                r"C:\Apps\unc" => Some(r"\\server\share".to_owned()),
                r"C:\Apps\mapped" => Some(r"Z:\share".to_owned()),
                r"C:\Apps\sibling" => Some(r"..\Apps\moved".to_owned()),
                r"C:\Apps\around" => Some(r"C:\Apps\around".to_owned()),
                r"C:\Apps\volume" => Some(r"\\?\Volume{0123}\Apps".to_owned()),
                r"D:\Apps\out" => Some(r"\\server\share".to_owned()),
                _ => None,
            })
        };
        let fixed = |p: &str| p.starts_with("C:") || p.starts_with("D:");
        let stays = |p: &str| links_stay_local(p, links, fixed);
        assert!(stays(r"C:\Apps\plain\a.exe"));
        assert!(stays(r"C:\Apps\moved\a.exe"));
        assert!(stays(r"C:\Apps\sibling\a.exe"));
        for path in [
            r"C:\Apps\shared\a.exe",
            r"C:\Apps\unc\a.exe",
            r"C:\Apps\mapped\a.exe",
            // Behind a harmless link.
            r"C:\Apps\moved\out\a.exe",
            r"C:\Apps\around\a.exe",
            r"C:\Apps\volume\a.exe",
        ] {
            assert!(!stays(path), "{path}");
        }
        assert!(
            !links_stay_local(r"C:\a.exe", |_| Err(()), fixed),
            "unreadable"
        );
        // Names that Windows reads differently at the end of a path.
        for path in [
            r"C:\Apps\plain \a.exe",
            r"C:\Apps\plain.\a.exe",
            r"C:\Apps\a.exe:stream",
        ] {
            assert!(!stays(path), "{path}");
        }
    }

    #[test]
    fn a_real_junction_is_resolved() {
        let root = std::env::temp_dir().join(format!("wtm-links-{}", std::process::id()));
        let (real, link) = (root.join("real"), root.join("link"));
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("a.txt"), b"x").unwrap();
        // A junction needs no special rights, unlike a symbolic link.
        let made = std::process::Command::new("cmd")
            .args(["/d", "/c", "mklink", "/J"])
            .args([&link, &real])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        let ok = stays_on_fixed_drives(&link.join("a.txt").to_string_lossy());
        let gone = stays_on_fixed_drives(&link.join("no.txt").to_string_lossy());
        std::fs::remove_dir(&link).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(ok, "both ends are on this drive");
        assert!(!gone);
    }

    #[test]
    fn only_absolute_drive_paths_have_a_root() {
        assert_eq!(drive_root(r"c:\Apps\a.exe").as_deref(), Some(r"C:\"));
        for path in [
            r"C:a.exe",
            r"\\server\share\a.exe",
            r"\\?\C:\a.exe",
            "a.exe",
            "",
        ] {
            assert_eq!(drive_root(path), None, "{path:?}");
        }
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        assert!(on_fixed_drive(&format!(r"{system}\Windows\notepad.exe")));
        assert!(!on_fixed_drive(r"\\server\share\a.exe"));
    }

    #[test]
    fn lists_the_system_drive_with_its_space() {
        let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let list = volumes();
        let c = list
            .iter()
            .find(|v| v.root.eq_ignore_ascii_case(&format!("{system}\\")))
            .expect("the system drive is listed");
        assert_eq!(c.kind, DriveKind::Fixed);
        assert!(c.total > 0 && c.free <= c.total, "{c:?}");
        assert!(!c.file_system.is_empty());
        assert!((0.0..=100.0).contains(&c.used_percent()));
    }

    #[test]
    fn a_missing_root_is_skipped() {
        assert_eq!(volume(r"\\?\no-such-volume\"), None);
        let empty = Volume {
            root: "X:\\".into(),
            label: String::new(),
            file_system: String::new(),
            kind: DriveKind::Unknown,
            total: 0,
            free: 0,
        };
        assert_eq!(empty.used_percent(), 0.0);
    }
}
