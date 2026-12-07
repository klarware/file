//! OS-native file-type & default-application icon extraction.
//!
//! Keys regular files by lowercase extension (e.g. `ext:pdf`) and folders by a shared
//! `dir` key so opening a directory with thousands of files only extracts ~10-20 unique
//! icons, while per-file icon types (`.exe`, `.lnk`, `.ico`, `.url`) are keyed by path.

use std::path::Path;

use crate::browser::EntryKind;

#[derive(Debug, Clone)]
pub struct IconBitmap {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Compute a fast cache key for a file-manager entry's icon.
pub fn icon_cache_key(path: &Path, kind: EntryKind) -> String {
    if kind == EntryKind::Directory {
        return "dir".to_owned();
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    if matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "cur" | "msi") {
        format!("path:{}", path.display())
    } else if ext.is_empty() {
        "ext:".to_owned()
    } else {
        format!("ext:{ext}")
    }
}

/// Extract the OS-native icon for a file or directory (default associated application icon).
pub fn extract_entry_icon(path: &Path, kind: EntryKind) -> Option<IconBitmap> {
    #[cfg(target_os = "windows")]
    {
        extract_windows_icon(path, kind)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (path, kind);
        None
    }
}

pub fn bgra_to_rgba_with_mask_fallback(bgra: &[u8], mask_bgra: Option<&[u8]>) -> Vec<u8> {
    let mut rgba = vec![0u8; bgra.len()];
    let mut has_nonzero_alpha = false;
    for (src, dst) in bgra
        .as_chunks::<4>()
        .0
        .iter()
        .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
    {
        dst[0] = src[2];
        dst[1] = src[1];
        dst[2] = src[0];
        dst[3] = src[3];
        if src[3] != 0 {
            has_nonzero_alpha = true;
        }
    }
    if !has_nonzero_alpha {
        if let Some(mask) = mask_bgra
            && mask.len() == rgba.len()
        {
            for (m, dst) in mask
                .as_chunks::<4>()
                .0
                .iter()
                .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
            {
                dst[3] = if m[0] == 0 { 255 } else { 0 };
            }
        } else {
            for dst in rgba.as_chunks_mut::<4>().0 {
                dst[3] = 255;
            }
        }
    }
    rgba
}

#[cfg(target_os = "windows")]
fn extract_windows_icon(path: &Path, kind: EntryKind) -> Option<IconBitmap> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAP, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC,
        DeleteObject, GetDIBits, GetObjectW, HBITMAP, HDC,
    };
    use windows::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
    };
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::UI::Shell::{
        SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, ICONINFO};
    use windows::core::PCWSTR;

    fn read_dib_bgra(hdc: HDC, hbm: HBITMAP, w: i32, h: i32) -> Option<Vec<u8>> {
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        // SAFETY: `buf` is sized for `w * h * 4` bytes matching `bmi`.
        let lines = unsafe {
            GetDIBits(
                hdc,
                hbm,
                0,
                h as u32,
                Some(buf.as_mut_ptr() as *mut c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            )
        };
        if lines == 0 { None } else { Some(buf) }
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();
    let per_file = matches!(ext.as_str(), "exe" | "lnk" | "ico" | "url" | "cur" | "msi");

    let (wide, attrs, flags): (Vec<u16>, FILE_FLAGS_AND_ATTRIBUTES, _) =
        if kind == EntryKind::Directory {
            (
                "folder\0".encode_utf16().collect(),
                FILE_ATTRIBUTE_DIRECTORY,
                SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
            )
        } else if per_file {
            (
                path.as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect(),
                FILE_FLAGS_AND_ATTRIBUTES(0),
                SHGFI_ICON | SHGFI_LARGEICON,
            )
        } else {
            let synthetic = if ext.is_empty() {
                "file\0".to_owned()
            } else {
                format!("file.{ext}\0")
            };
            (
                synthetic.encode_utf16().collect(),
                FILE_ATTRIBUTE_NORMAL,
                SHGFI_ICON | SHGFI_LARGEICON | SHGFI_USEFILEATTRIBUTES,
            )
        };

    // SAFETY: Standard Win32 shell/GDI icon extraction with deterministic cleanup.
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let need_uninit = hr.is_ok();

        let result = (|| -> Option<IconBitmap> {
            let mut shfi = SHFILEINFOW::default();
            let ok = SHGetFileInfoW(
                PCWSTR(wide.as_ptr()),
                attrs,
                Some(&mut shfi),
                std::mem::size_of::<SHFILEINFOW>() as u32,
                flags,
            );
            if ok == 0 || shfi.hIcon.is_invalid() {
                return None;
            }
            let hicon = shfi.hIcon;
            let mut info = ICONINFO::default();
            let got_info = GetIconInfo(hicon, &mut info).is_ok();
            let _ = DestroyIcon(hicon);
            if !got_info {
                return None;
            }

            let bitmap_res = (|| -> Option<IconBitmap> {
                if info.hbmColor.is_invalid() {
                    return None;
                }
                let mut bm = BITMAP::default();
                let sz = GetObjectW(
                    info.hbmColor,
                    std::mem::size_of::<BITMAP>() as i32,
                    Some((&mut bm as *mut BITMAP).cast::<c_void>()),
                );
                if sz == 0
                    || bm.bmWidth <= 0
                    || bm.bmHeight <= 0
                    || bm.bmWidth > 256
                    || bm.bmHeight > 256
                {
                    return None;
                }
                let hdc = CreateCompatibleDC(HDC::default());
                if hdc.is_invalid() {
                    return None;
                }
                let bgra = read_dib_bgra(hdc, info.hbmColor, bm.bmWidth, bm.bmHeight);
                let mask = if !info.hbmMask.is_invalid() {
                    read_dib_bgra(hdc, info.hbmMask, bm.bmWidth, bm.bmHeight)
                } else {
                    None
                };
                let _ = DeleteDC(hdc);

                let bgra = bgra?;
                let rgba = bgra_to_rgba_with_mask_fallback(&bgra, mask.as_deref());
                Some(IconBitmap {
                    width: bm.bmWidth as u32,
                    height: bm.bmHeight as u32,
                    rgba,
                })
            })();

            if !info.hbmColor.is_invalid() {
                let _ = DeleteObject(info.hbmColor);
            }
            if !info.hbmMask.is_invalid() {
                let _ = DeleteObject(info.hbmMask);
            }
            bitmap_res
        })();

        if need_uninit {
            CoUninitialize();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_cache_key_groups_extensions_and_separates_executables() {
        assert_eq!(
            icon_cache_key(Path::new("/a/one.PDF"), EntryKind::File),
            "ext:pdf"
        );
        assert_eq!(
            icon_cache_key(Path::new("/b/two.pdf"), EntryKind::File),
            "ext:pdf"
        );
        assert_eq!(
            icon_cache_key(Path::new("/a/folder"), EntryKind::Directory),
            "dir"
        );
        assert_ne!(
            icon_cache_key(Path::new("/a/foo.exe"), EntryKind::File),
            icon_cache_key(Path::new("/a/bar.exe"), EntryKind::File)
        );
    }

    #[test]
    fn bgra_swizzles_with_mask_fallback() {
        let bgra = [10, 20, 30, 0, 40, 50, 60, 0];
        let mask = [0, 0, 0, 0, 255, 255, 255, 0];
        assert_eq!(
            bgra_to_rgba_with_mask_fallback(&bgra, Some(&mask)),
            vec![30, 20, 10, 255, 60, 50, 40, 0]
        );
    }
}
