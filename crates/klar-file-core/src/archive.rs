use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::error::CoreError;
use crate::ops::{is_windows_reserved_name, unique_destination};

const MAX_EXTRACT_ENTRIES: usize = 100_000;
const MAX_EXTRACT_BYTES: u64 = 4 * 1024 * 1024 * 1024; // 4 GiB

fn validate_zip_rel_path(rel_path: &Path) -> Result<(), CoreError> {
    for comp in rel_path.components() {
        let Component::Normal(os_name) = comp else {
            return Err(CoreError::Archive(format!(
                "unsafe path component in archive: '{}'",
                rel_path.display()
            )));
        };
        let Some(name) = os_name.to_str() else {
            return Err(CoreError::Archive(format!(
                "non-UTF-8 path in archive: '{}'",
                rel_path.display()
            )));
        };
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.ends_with('.')
            || name.ends_with(' ')
            || name.chars().any(|c| {
                c <= '\x1f' || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
            })
            || is_windows_reserved_name(name)
        {
            return Err(CoreError::Archive(format!(
                "unsafe or invalid filename in archive: '{name}'"
            )));
        }
    }
    Ok(())
}

/// Extract a `.zip` archive into a new folder named after the archive without its `.zip` suffix.
///
/// If a folder with that name already exists next to the archive, a unique suffix is appended.
/// Enforces Zip-Slip protection, cross-platform filename validation, symlink rejection,
/// entry/size limits, and cleans up partial extraction on error.
pub fn extract_zip_to_named_folder(zip_path: &Path) -> Result<PathBuf, CoreError> {
    let parent = zip_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let stem = zip_path
        .file_stem()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| OsStr::new("extracted"));

    let dest_dir = unique_destination(parent, stem)?;

    let file = File::open(zip_path)?;
    let mut archive = ZipArchive::new(file).map_err(|e| CoreError::Archive(e.to_string()))?;

    if archive.len() > MAX_EXTRACT_ENTRIES {
        return Err(CoreError::Archive(format!(
            "archive has too many entries ({}, limit {MAX_EXTRACT_ENTRIES})",
            archive.len()
        )));
    }

    // Pre-validate all entry paths before touching the filesystem
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| CoreError::Archive(e.to_string()))?;
        if entry.is_symlink() {
            return Err(CoreError::Archive(format!(
                "archive contains unsupported symlink entry: '{}'",
                entry.name()
            )));
        }
        let Some(rel_path) = entry.enclosed_name() else {
            return Err(CoreError::Archive(format!(
                "unsafe path in archive: '{}'",
                entry.name()
            )));
        };
        validate_zip_rel_path(&rel_path)?;
    }

    fs::create_dir(&dest_dir)?;

    let extract_res = (|| -> Result<(), CoreError> {
        let mut total_written: u64 = 0;

        for i in 0..archive.len() {
            let entry = archive
                .by_index(i)
                .map_err(|e| CoreError::Archive(e.to_string()))?;
            let Some(rel_path) = entry.enclosed_name() else {
                return Err(CoreError::Archive(format!(
                    "unsafe path in archive: '{}'",
                    entry.name()
                )));
            };
            let out_path = dest_dir.join(rel_path);

            if entry.is_dir() {
                fs::create_dir_all(&out_path)?;
            } else {
                if let Some(p) = out_path.parent() {
                    fs::create_dir_all(p)?;
                }
                let remaining = MAX_EXTRACT_BYTES.saturating_sub(total_written);
                let mut limited = entry.take(remaining.saturating_add(1));
                let mut out_file = File::create(&out_path)?;
                let copied = io::copy(&mut limited, &mut out_file)?;
                if copied > remaining {
                    return Err(CoreError::Archive(format!(
                        "archive exceeds maximum extracted size ({MAX_EXTRACT_BYTES} bytes)"
                    )));
                }
                total_written = total_written.saturating_add(copied);
            }
        }
        Ok(())
    })();

    if let Err(err) = extract_res {
        let _ = fs::remove_dir_all(&dest_dir);
        return Err(err);
    }

    Ok(dest_dir)
}

/// Compress one or more files/folders into a `.zip` archive inside `dest_dir`.
pub fn compress_to_zip(paths: &[PathBuf], dest_dir: &Path) -> Result<PathBuf, CoreError> {
    if paths.is_empty() {
        return Err(CoreError::Archive("no items selected".to_owned()));
    }

    let archive_name = if paths.len() == 1 {
        let p = &paths[0];
        let base = if p.is_dir() {
            p.file_name()
        } else {
            p.file_stem().or_else(|| p.file_name())
        }
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "archive".to_owned());
        format!("{base}.zip")
    } else {
        "archive.zip".to_owned()
    };

    let dest_zip = unique_destination(dest_dir, OsStr::new(&archive_name))?;
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&dest_zip)?;
    let dest_zip_canon = fs::canonicalize(&dest_zip).ok();
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let result = (|| -> Result<(), CoreError> {
        for path in paths {
            let root_name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .ok_or_else(|| CoreError::InvalidName(path.display().to_string()))?;
            add_path_recursive(
                &mut writer,
                path,
                &root_name,
                options,
                dest_zip_canon.as_deref(),
            )?;
        }
        writer
            .finish()
            .map_err(|e| CoreError::Archive(e.to_string()))?;
        Ok(())
    })();

    if let Err(err) = result {
        let _ = fs::remove_file(&dest_zip);
        return Err(err);
    }

    Ok(dest_zip)
}

fn add_path_recursive(
    writer: &mut ZipWriter<File>,
    src: &Path,
    zip_name: &str,
    options: SimpleFileOptions,
    skip_canon: Option<&Path>,
) -> Result<(), CoreError> {
    if let Some(skip) = skip_canon
        && fs::canonicalize(src).ok().as_deref() == Some(skip)
    {
        return Ok(());
    }

    let meta = fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        return Ok(());
    }

    if meta.is_dir() {
        let dir_entry = if zip_name.ends_with('/') {
            zip_name.to_owned()
        } else {
            format!("{zip_name}/")
        };
        writer
            .add_directory(&dir_entry, options)
            .map_err(|e| CoreError::Archive(e.to_string()))?;

        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let child_name = entry.file_name().to_string_lossy().into_owned();
            let child_zip = format!("{dir_entry}{child_name}");
            add_path_recursive(writer, &entry.path(), &child_zip, options, skip_canon)?;
        }
    } else if meta.is_file() {
        let file_opts = options.large_file(meta.len() >= u64::from(u32::MAX));
        writer
            .start_file(zip_name, file_opts)
            .map_err(|e| CoreError::Archive(e.to_string()))?;
        let mut f = File::open(src)?;
        io::copy(&mut f, writer)?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    #[test]
    fn compress_and_extract_to_named_folder_round_trip() {
        let dir = TempDir::new().unwrap();
        let src_folder = dir.path().join("project");
        fs::create_dir_all(src_folder.join("sub")).unwrap();
        fs::write(src_folder.join("readme.txt"), "hello zip").unwrap();
        fs::write(src_folder.join("sub").join("data.bin"), [1u8, 2, 3, 4]).unwrap();

        let out_dir = TempDir::new().unwrap();
        let zip_path = compress_to_zip(std::slice::from_ref(&src_folder), out_dir.path()).unwrap();
        assert_eq!(zip_path, out_dir.path().join("project.zip"));
        assert!(zip_path.is_file());

        // First extraction creates folder named "project" (same as zip without .zip suffix)
        let extracted = extract_zip_to_named_folder(&zip_path).unwrap();
        assert_eq!(extracted, out_dir.path().join("project"));
        assert_eq!(
            fs::read_to_string(extracted.join("project").join("readme.txt")).unwrap(),
            "hello zip"
        );
        assert_eq!(
            fs::read(extracted.join("project").join("sub").join("data.bin")).unwrap(),
            vec![1u8, 2, 3, 4]
        );

        // Second extraction does not clobber the existing folder
        let extracted2 = extract_zip_to_named_folder(&zip_path).unwrap();
        assert_eq!(extracted2, out_dir.path().join("project (copy)"));
    }

    #[test]
    fn compress_into_source_dir_skips_output_zip() {
        let dir = TempDir::new().unwrap();
        let folder = dir.path().join("docs");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("a.txt"), "hello").unwrap();

        // Writing dest zip inside the folder being compressed must not loop infinitely
        let zip_path = compress_to_zip(std::slice::from_ref(&folder), &folder).unwrap();
        assert_eq!(zip_path, folder.join("docs.zip"));
        assert!(zip_path.is_file());
    }

    #[test]
    fn extract_rejects_zip_slip_and_windows_reserved_names() {
        let dir = TempDir::new().unwrap();
        let bad_zip = dir.path().join("evil.zip");
        {
            let file = File::create(&bad_zip).unwrap();
            let mut w = ZipWriter::new(file);
            w.start_file("../escape.txt", SimpleFileOptions::default())
                .unwrap();
            w.write_all(b"pwned").unwrap();
            w.finish().unwrap();
        }

        let err = extract_zip_to_named_folder(&bad_zip).unwrap_err();
        assert!(matches!(err, CoreError::Archive(_)));
        assert!(!dir.path().join("evil").exists());
        assert!(!dir.path().join("escape.txt").exists());

        let reserved_zip = dir.path().join("reserved.zip");
        {
            let file = File::create(&reserved_zip).unwrap();
            let mut w = ZipWriter::new(file);
            w.start_file("sub/CON .txt", SimpleFileOptions::default())
                .unwrap();
            w.write_all(b"nope").unwrap();
            w.finish().unwrap();
        }
        let err2 = extract_zip_to_named_folder(&reserved_zip).unwrap_err();
        assert!(matches!(err2, CoreError::Archive(_)));
        assert!(!dir.path().join("reserved").exists());
    }
}
