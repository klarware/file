use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::CoreError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub label: String,
    pub path: PathBuf,
    pub is_drive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryProperties {
    pub name: String,
    pub path: PathBuf,
    pub kind_label: String,
    pub is_file: bool,
    pub size_bytes: u64,
    pub dir_counts: Option<(usize, usize)>,
    pub truncated: bool,
    pub modified_secs: Option<u64>,
    pub created_secs: Option<u64>,
    pub readonly: bool,
    pub hidden: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HashAlgo {
    Sha256,
    Sha1,
    Md5,
}

impl HashAlgo {
    pub const ALL: [Self; 3] = [Self::Sha256, Self::Sha1, Self::Md5];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sha256 => "SHA-256",
            Self::Sha1 => "SHA-1",
            Self::Md5 => "MD5",
        }
    }
}

/// Stream-hash `path` using the requested algorithm and return its lowercase hex digest.
pub fn compute_file_hash(path: &Path, algo: HashAlgo) -> Result<String, CoreError> {
    use md5::Md5;
    use sha1::Sha1;
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    use std::io::Read as _;

    fn hash_stream<D: Digest>(mut file: fs::File) -> Result<String, CoreError> {
        let mut hasher = D::new();
        let mut buf = [0u8; 65_536];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let digest = hasher.finalize();
        let mut s = String::with_capacity(digest.len() * 2);
        for b in digest {
            let _ = write!(&mut s, "{b:02x}");
        }
        Ok(s)
    }

    let file = fs::File::open(path)?;
    match algo {
        HashAlgo::Sha256 => hash_stream::<Sha256>(file),
        HashAlgo::Sha1 => hash_stream::<Sha1>(file),
        HashAlgo::Md5 => hash_stream::<Md5>(file),
    }
}

/// Inspect metadata and (for folders) bounded recursive size/counts for `path`.
pub fn inspect_properties(path: &Path) -> Result<EntryProperties, CoreError> {
    use std::time::UNIX_EPOCH;

    const MAX_WALK_ENTRIES: usize = 50_000;

    let sym_meta = fs::symlink_metadata(path)?;
    let is_symlink = sym_meta.file_type().is_symlink();
    let meta = fs::metadata(path).unwrap_or(sym_meta);

    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());

    let kind_label = if is_symlink {
        if meta.is_dir() {
            "Folder (Symbolic Link)".to_owned()
        } else {
            "Symbolic Link".to_owned()
        }
    } else if meta.is_dir() {
        "Folder".to_owned()
    } else if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        format!("{} File", ext.to_ascii_uppercase())
    } else {
        "File".to_owned()
    };

    let modified_secs = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    let created_secs = meta
        .created()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    let readonly = meta.permissions().readonly();

    #[cfg(target_os = "windows")]
    let hidden = {
        use std::os::windows::fs::MetadataExt;
        (meta.file_attributes() & 0x2) != 0
    };
    #[cfg(not(target_os = "windows"))]
    let hidden = name.starts_with('.');

    let (size_bytes, dir_counts, truncated) = if meta.is_dir() && !is_symlink {
        let mut total_bytes: u64 = 0;
        let mut files: usize = 0;
        let mut folders: usize = 0;
        let mut visited: usize = 0;
        let mut truncated = false;
        let mut stack = vec![path.to_path_buf()];

        'walk: while let Some(dir) = stack.pop() {
            let Ok(rd) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in rd.flatten() {
                visited += 1;
                if visited > MAX_WALK_ENTRIES {
                    truncated = true;
                    break 'walk;
                }
                let Ok(ft) = entry.file_type() else {
                    continue;
                };
                if ft.is_symlink() {
                    files += 1;
                } else if ft.is_dir() {
                    folders += 1;
                    stack.push(entry.path());
                } else {
                    files += 1;
                    if let Ok(m) = entry.metadata() {
                        total_bytes = total_bytes.saturating_add(m.len());
                    }
                }
            }
        }
        (total_bytes, Some((files, folders)), truncated)
    } else {
        (meta.len(), None, false)
    };

    Ok(EntryProperties {
        name,
        path: path.to_path_buf(),
        kind_label,
        is_file: meta.is_file(),
        size_bytes,
        dir_counts,
        truncated,
        modified_secs,
        created_secs,
        readonly,
        hidden,
    })
}

/// Compute a lightweight fingerprint of `dir` (directory mtime, entry count, and a hash of
/// entry names + sizes/mtimes) for live auto-refresh without holding open OS directory handles.
pub fn dir_fingerprint(dir: &Path) -> Option<(u64, usize, u64)> {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    use std::time::UNIX_EPOCH;

    let dir_mtime = fs::metadata(dir)
        .ok()?
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());

    let rd = fs::read_dir(dir).ok()?;
    let mut count: usize = 0;
    let mut combined: u64 = 0;
    for entry in rd.flatten() {
        count += 1;
        let mut h = DefaultHasher::new();
        entry.file_name().hash(&mut h);
        if let Ok(meta) = entry.metadata() {
            meta.len().hash(&mut h);
            if let Ok(m) = meta.modified()
                && let Ok(d) = m.duration_since(UNIX_EPOCH)
            {
                d.as_secs().hash(&mut h);
            }
        }
        // Order-independent combine so directory iteration order differences don't trigger refresh
        combined ^= h.finish();
    }
    Some((dir_mtime, count, combined))
}

/// Validate a single file or folder name (not a path).
pub fn validate_entry_name(raw: &str) -> Result<&str, CoreError> {
    let name = raw.trim();
    if name.is_empty() || name == "." || name == ".." {
        return Err(CoreError::InvalidName(raw.to_owned()));
    }
    if name.contains('/') || name.contains('\\') || name.chars().any(|c| c <= '\x1f') {
        return Err(CoreError::InvalidName(raw.to_owned()));
    }
    #[cfg(target_os = "windows")]
    if name
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        || name.ends_with('.')
        || is_windows_reserved_name(name)
    {
        return Err(CoreError::InvalidName(raw.to_owned()));
    }
    Ok(name)
}

pub(crate) fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Choose a non-colliding destination path in `dir` for `file_name`.
/// If `dir/foo.txt` exists (including as a broken symlink), returns `dir/foo (copy).txt`, etc.
pub fn unique_destination(dir: &Path, file_name: &OsStr) -> Result<PathBuf, CoreError> {
    let direct = dir.join(file_name);
    if fs::symlink_metadata(&direct).is_err() {
        return Ok(direct);
    }
    let name_path = Path::new(file_name);
    let stem = name_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| file_name.to_string_lossy().into_owned());
    let ext = name_path
        .extension()
        .map(|e| e.to_string_lossy().into_owned());

    for n in 1usize..10_000 {
        let suffix = if n == 1 {
            " (copy)".to_owned()
        } else {
            format!(" (copy {n})")
        };
        let candidate_name = match &ext {
            Some(e) => format!("{stem}{suffix}.{e}"),
            None => format!("{stem}{suffix}"),
        };
        let candidate = dir.join(candidate_name);
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err(CoreError::NameCollisionLimit(dir.to_path_buf()))
}

fn ensure_not_copy_into_self(src: &Path, dst: &Path) -> Result<(), CoreError> {
    let meta = fs::symlink_metadata(src)?;
    if !meta.is_dir() {
        return Ok(());
    }
    let Ok(src_canon) = fs::canonicalize(src) else {
        return Ok(());
    };
    let mut ancestor = Some(dst);
    while let Some(dir) = ancestor {
        if let Ok(canon) = fs::canonicalize(dir) {
            if canon.starts_with(&src_canon) {
                return Err(CoreError::CopyIntoSelf);
            }
            break;
        }
        ancestor = dir.parent();
    }
    Ok(())
}

/// Recursively copy a file, symlink, or directory from `src` to `dst`,
/// refusing to copy a directory into itself.
pub fn copy_recursive(src: &Path, dst: &Path) -> Result<(), CoreError> {
    ensure_not_copy_into_self(src, dst)?;
    copy_recursive_inner(src, dst)
}

fn copy_recursive_inner(src: &Path, dst: &Path) -> Result<(), CoreError> {
    let meta = fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        let target = fs::read_link(src)?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&target, dst)?;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::{FileTypeExt, symlink_dir, symlink_file};
            if meta.file_type().is_symlink_dir() {
                symlink_dir(&target, dst)?;
            } else {
                symlink_file(&target, dst)?;
            }
        }
        Ok(())
    } else if meta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let child_src = entry.path();
            let child_dst = dst.join(entry.file_name());
            copy_recursive_inner(&child_src, &child_dst)?;
        }
        Ok(())
    } else if meta.is_file() {
        fs::copy(src, dst)?;
        Ok(())
    } else {
        Err(CoreError::UnsupportedFileType(src.to_path_buf()))
    }
}

fn is_cross_device_error(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(unix)]
    if err.raw_os_error() == Some(18) {
        return true;
    }
    #[cfg(windows)]
    if err.raw_os_error() == Some(17) {
        return true;
    }
    false
}

fn remove_entry(path: &Path) -> Result<(), CoreError> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if meta.file_type().is_symlink_dir() {
            fs::remove_dir(path)?;
        } else if meta.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
    }
    #[cfg(not(windows))]
    {
        if meta.file_type().is_symlink() {
            fs::remove_file(path)?;
        } else if meta.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// Move a file or directory, falling back to recursive copy + delete across filesystems.
pub fn move_entry(src: &Path, dst: &Path) -> Result<(), CoreError> {
    if src == dst {
        return Ok(());
    }
    ensure_not_copy_into_self(src, dst)?;
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device_error(&err) => {
            copy_recursive(src, dst)?;
            remove_entry(src)?;
            Ok(())
        }
        Err(err) => Err(err.into()),
    }
}

/// Move files/directories to the OS Recycle Bin / Trash.
pub fn trash_entries(paths: &[PathBuf]) -> Result<(), CoreError> {
    if paths.is_empty() {
        return Ok(());
    }
    trash::delete_all(paths).map_err(|e| CoreError::Trash(e.to_string()))
}

/// Permanently delete files/directories from disk.
pub fn delete_permanently(paths: &[PathBuf]) -> Result<(), CoreError> {
    for path in paths {
        remove_entry(path)?;
    }
    Ok(())
}

/// Open a file or folder with the OS's default handler.
pub fn open_with_os(path: &Path) -> Result<(), CoreError> {
    open::that_detached(path).map_err(|source| CoreError::Open {
        path: path.to_path_buf(),
        source,
    })
}

/// Reveal a file or folder in the native OS file manager (Windows Explorer / Finder / xdg-open).
pub fn reveal_in_system_explorer(path: &Path) -> Result<(), CoreError> {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let raw = path.to_string_lossy();
        let trimmed = raw.trim_end_matches(['\\', '/']);
        // Drive roots like "C:\" cannot be selected; open the root folder directly.
        let is_drive_root = trimmed.len() == 2 && trimmed.ends_with(':');
        if is_drive_root || raw.ends_with('\\') && path.parent().is_none() {
            Command::new("explorer.exe")
                .arg(path)
                .spawn()
                .map_err(|source| CoreError::Open {
                    path: path.to_path_buf(),
                    source,
                })?;
        } else {
            let escaped = trimmed.replace('"', "\"\"");
            Command::new("explorer.exe")
                .raw_arg(format!("/select,\"{escaped}\""))
                .spawn()
                .map_err(|source| CoreError::Open {
                    path: path.to_path_buf(),
                    source,
                })?;
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn()
            .map_err(|source| CoreError::Open {
                path: path.to_path_buf(),
                source,
            })?;
        Ok(())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let dir = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        open_with_os(dir)
    }
}

/// Launch a terminal window rooted at `dir`.
pub fn open_terminal_at(dir: &Path) -> Result<(), CoreError> {
    #[cfg(target_os = "windows")]
    {
        if Command::new("wt.exe")
            .args(["-d", "."])
            .current_dir(dir)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        Command::new("powershell.exe")
            .arg("-NoExit")
            .current_dir(dir)
            .spawn()
            .map_err(|source| CoreError::Open {
                path: dir.to_path_buf(),
                source,
            })?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .args(["-a", "Terminal"])
            .arg(dir)
            .spawn()
            .map_err(|source| CoreError::Open {
                path: dir.to_path_buf(),
                source,
            })?;
        Ok(())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        for term in [
            "x-terminal-emulator",
            "kitty",
            "alacritty",
            "gnome-terminal",
            "xterm",
        ] {
            if Command::new(term).current_dir(dir).spawn().is_ok() {
                return Ok(());
            }
        }
        Err(CoreError::Open {
            path: dir.to_path_buf(),
            source: std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "no terminal emulator found on PATH",
            ),
        })
    }
}

/// Return user home directory if discoverable from standard env vars.
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

/// Discover Quick Access folders and available drives/mounts.
pub fn list_places() -> Vec<Place> {
    let mut places = Vec::new();
    if let Some(home) = home_dir() {
        places.push(Place {
            label: "Home".to_owned(),
            path: home.clone(),
            is_drive: false,
        });
        for sub in [
            "Desktop",
            "Documents",
            "Downloads",
            "Pictures",
            "Music",
            "Videos",
        ] {
            let p = home.join(sub);
            if p.is_dir() {
                places.push(Place {
                    label: sub.to_owned(),
                    path: p,
                    is_drive: false,
                });
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        unsafe extern "system" {
            fn GetLogicalDrives() -> u32;
        }
        // SAFETY: GetLogicalDrives takes no arguments and returns a bitmask of mounted drives.
        let mask = unsafe { GetLogicalDrives() };
        for i in 0u32..26 {
            if (mask & (1 << i)) != 0 {
                let letter = (b'A' + i as u8) as char;
                let drive = PathBuf::from(format!("{letter}:\\"));
                places.push(Place {
                    label: format!("Drive ({letter}:)"),
                    path: drive,
                    is_drive: true,
                });
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        places.push(Place {
            label: "Root (/)".to_owned(),
            path: PathBuf::from("/"),
            is_drive: true,
        });
        if let Ok(entries) = fs::read_dir("/mnt") {
            let mut mounts: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            mounts.sort();
            for m in mounts {
                if let Some(name) = m.file_name().and_then(|s| s.to_str()) {
                    places.push(Place {
                        label: format!("/mnt/{name}"),
                        path: m,
                        is_drive: true,
                    });
                }
            }
        }
    }

    places
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn validate_entry_name_rejects_control_chars_and_separators() {
        assert!(validate_entry_name("good.txt").is_ok());
        assert!(validate_entry_name("").is_err());
        assert!(validate_entry_name(".").is_err());
        assert!(validate_entry_name("..").is_err());
        assert!(validate_entry_name("a/b").is_err());
        assert!(validate_entry_name("a\\b").is_err());
        assert!(validate_entry_name("bad\nname").is_err());
        assert!(validate_entry_name("bad\x00name").is_err());
        assert!(is_windows_reserved_name("CON"));
        assert!(is_windows_reserved_name("nul.txt"));
        assert!(is_windows_reserved_name("com1"));
        assert!(!is_windows_reserved_name("console.txt"));
    }

    #[test]
    fn self_copy_guard_catches_nonexistent_nested_dst() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("folder");
        fs::create_dir(&src).unwrap();
        let nested_dst = src.join("a").join("b").join("copy");
        let err = copy_recursive(&src, &nested_dst).unwrap_err();
        assert!(matches!(err, CoreError::CopyIntoSelf));
    }

    #[cfg(unix)]
    #[test]
    fn copy_recursive_preserves_symlinks_and_unique_destination_sees_broken_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = TempDir::new().unwrap();
        let src_dir = dir.path().join("src");
        fs::create_dir(&src_dir).unwrap();
        symlink("/nonexistent/target", src_dir.join("broken_link")).unwrap();

        // unique_destination must not collide with broken symlinks
        let unique = unique_destination(&src_dir, OsStr::new("broken_link")).unwrap();
        assert_eq!(unique, src_dir.join("broken_link (copy)"));

        // copy_recursive preserves symlinks instead of silently dropping them
        let dst_dir = dir.path().join("dst");
        copy_recursive(&src_dir, &dst_dir).unwrap();
        let copied_link = dst_dir.join("broken_link");
        assert!(
            fs::symlink_metadata(&copied_link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            fs::read_link(&copied_link).unwrap(),
            PathBuf::from("/nonexistent/target")
        );
    }

    #[test]
    fn delete_permanently_and_unique_destination_incrementing() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("report.txt");
        fs::write(&file, "v1").unwrap();
        let copy1 = unique_destination(dir.path(), OsStr::new("report.txt")).unwrap();
        assert_eq!(copy1, dir.path().join("report (copy).txt"));
        fs::write(&copy1, "v2").unwrap();
        let copy2 = unique_destination(dir.path(), OsStr::new("report.txt")).unwrap();
        assert_eq!(copy2, dir.path().join("report (copy 2).txt"));

        let nested = dir.path().join("folder");
        fs::create_dir_all(nested.join("inner")).unwrap();
        fs::write(nested.join("inner").join("leaf.txt"), "leaf").unwrap();

        delete_permanently(&[file.clone(), nested.clone()]).unwrap();
        assert!(!file.exists());
        assert!(!nested.exists());
        assert!(copy1.is_file());
    }

    #[test]
    fn dir_fingerprint_detects_create_rename_and_delete() {
        let dir = TempDir::new().unwrap();
        let fp0 = dir_fingerprint(dir.path()).unwrap();

        let a = dir.path().join("alpha.txt");
        fs::write(&a, "hello").unwrap();
        let fp1 = dir_fingerprint(dir.path()).unwrap();
        assert_ne!(fp0, fp1);

        let b = dir.path().join("beta.txt");
        fs::rename(&a, &b).unwrap();
        let fp2 = dir_fingerprint(dir.path()).unwrap();
        assert_ne!(fp1, fp2);

        fs::remove_file(&b).unwrap();
        let fp3 = dir_fingerprint(dir.path()).unwrap();
        assert_ne!(fp2, fp3);
        assert_eq!(fp3.1, 0);
    }

    #[test]
    fn inspect_properties_file_and_folder() {
        let dir = TempDir::new().unwrap();
        let sub = dir.path().join("docs");
        fs::create_dir(&sub).unwrap();
        let f1 = sub.join("notes.md");
        let f2 = dir.path().join("readme.txt");
        fs::write(&f1, "hello world").unwrap();
        fs::write(&f2, "12345").unwrap();

        let file_props = inspect_properties(&f1).unwrap();
        assert_eq!(file_props.name, "notes.md");
        assert_eq!(file_props.kind_label, "MD File");
        assert_eq!(file_props.size_bytes, 11);
        assert_eq!(file_props.dir_counts, None);
        assert!(!file_props.truncated);
        assert!(file_props.modified_secs.is_some());

        let dir_props = inspect_properties(dir.path()).unwrap();
        assert_eq!(dir_props.kind_label, "Folder");
        assert!(!dir_props.is_file);
        assert_eq!(dir_props.size_bytes, 16);
        assert_eq!(dir_props.dir_counts, Some((2, 1)));
        assert!(!dir_props.truncated);
    }

    #[test]
    fn compute_file_hash_matches_known_vectors() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("sample.txt");
        fs::write(&file, b"hello world").unwrap();

        assert_eq!(
            compute_file_hash(&file, HashAlgo::Sha256).unwrap(),
            "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
        );
        assert_eq!(
            compute_file_hash(&file, HashAlgo::Sha1).unwrap(),
            "2aae6c35c94fcfb415dbe95f408b9ce91ee846ed"
        );
        assert_eq!(
            compute_file_hash(&file, HashAlgo::Md5).unwrap(),
            "5eb63bbbe01eeed093cb22bb8f5acdc3"
        );
    }
}
