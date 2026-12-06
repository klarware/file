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

/// Validate a single file or folder name (not a path).
pub fn validate_entry_name(raw: &str) -> Result<&str, CoreError> {
    let name = raw.trim();
    if name.is_empty() || name == "." || name == ".." {
        return Err(CoreError::InvalidName(raw.to_owned()));
    }
    if name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(CoreError::InvalidName(raw.to_owned()));
    }
    #[cfg(target_os = "windows")]
    if name
        .chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
    {
        return Err(CoreError::InvalidName(raw.to_owned()));
    }
    Ok(name)
}

/// Choose a non-colliding destination path in `dir` for `file_name`.
/// If `dir/foo.txt` exists, returns `dir/foo (copy).txt`, `dir/foo (copy 2).txt`, etc.
pub fn unique_destination(dir: &Path, file_name: &OsStr) -> PathBuf {
    let direct = dir.join(file_name);
    if !direct.exists() {
        return direct;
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
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem} (copy)"))
}

/// Recursively copy a file or directory from `src` to `dst`, refusing to copy a directory into itself.
pub fn copy_recursive(src: &Path, dst: &Path) -> Result<(), CoreError> {
    let src_canon = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    if let Some(dst_parent) = dst.parent() {
        let dst_parent_canon =
            fs::canonicalize(dst_parent).unwrap_or_else(|_| dst_parent.to_path_buf());
        if dst_parent_canon.starts_with(&src_canon) && src.is_dir() {
            return Err(CoreError::CopyIntoSelf);
        }
    }

    let meta = fs::symlink_metadata(src)?;
    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let child_src = entry.path();
            let child_dst = dst.join(entry.file_name());
            copy_recursive(&child_src, &child_dst)?;
        }
    } else if meta.is_file() {
        fs::copy(src, dst)?;
    }
    Ok(())
}

/// Move a file or directory, falling back to recursive copy + delete across filesystems.
pub fn move_entry(src: &Path, dst: &Path) -> Result<(), CoreError> {
    if src == dst {
        return Ok(());
    }
    let src_canon = fs::canonicalize(src).unwrap_or_else(|_| src.to_path_buf());
    if let Some(dst_parent) = dst.parent() {
        let dst_parent_canon =
            fs::canonicalize(dst_parent).unwrap_or_else(|_| dst_parent.to_path_buf());
        if dst_parent_canon.starts_with(&src_canon) && src.is_dir() {
            return Err(CoreError::CopyIntoSelf);
        }
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_recursive(src, dst)?;
    let meta = fs::symlink_metadata(src)?;
    if meta.is_dir() {
        fs::remove_dir_all(src)?;
    } else {
        fs::remove_file(src)?;
    }
    Ok(())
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
        let meta = fs::symlink_metadata(path)?;
        if meta.is_dir() {
            fs::remove_dir_all(path)?;
        } else {
            fs::remove_file(path)?;
        }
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
        Command::new("explorer.exe")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .map_err(|source| CoreError::Open {
                path: path.to_path_buf(),
                source,
            })?;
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
        if Command::new("wt.exe").args(["-d"]).arg(dir).spawn().is_ok() {
            return Ok(());
        }
        Command::new("powershell.exe")
            .args(["-NoExit", "-Command", "Set-Location -LiteralPath $args[0]"])
            .arg(dir)
            .spawn()
            .map_err(|source| CoreError::Open {
                path: dir.to_path_buf(),
                source,
            })?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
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
        for letter in b'A'..=b'Z' {
            let drive = PathBuf::from(format!("{}:\\", letter as char));
            if drive.exists() {
                places.push(Place {
                    label: format!("Drive ({}:)", letter as char),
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
