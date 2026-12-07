use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::error::CoreError;
use crate::ops::{
    copy_recursive, delete_permanently, home_dir, move_entry, trash_entries, unique_destination,
    validate_entry_name,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Directory,
    File,
    Symlink,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub name_lower: String,
    pub path: PathBuf,
    pub kind: EntryKind,
    pub extension: String,
    pub size: u64,
    pub modified_secs: u64,
    pub is_hidden: bool,
    type_label_cached: String,
    modified_label_cached: String,
    icon_key_cached: String,
}

impl FileEntry {
    pub fn is_dir(&self) -> bool {
        self.kind == EntryKind::Directory
    }

    pub fn type_label(&self) -> &str {
        &self.type_label_cached
    }

    pub fn modified_label(&self) -> &str {
        &self.modified_label_cached
    }

    pub fn icon_key(&self) -> &str {
        &self.icon_key_cached
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    #[default]
    Name,
    Size,
    Modified,
    Type,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortOrder {
    #[default]
    Asc,
    Desc,
}

impl SortOrder {
    pub fn flip(self) -> Self {
        match self {
            SortOrder::Asc => SortOrder::Desc,
            SortOrder::Desc => SortOrder::Asc,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardOp {
    Copy,
    Cut,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileClipboard {
    pub op: ClipboardOp,
    pub paths: Vec<PathBuf>,
}

/// Core file browser state, completely decoupled from any GUI framework.
#[derive(Debug, Clone)]
pub struct Browser {
    current_dir: PathBuf,
    all_entries: Vec<FileEntry>,
    entries: Vec<FileEntry>,
    selected: BTreeSet<PathBuf>,
    cursor: Option<usize>,
    anchor: Option<usize>,
    history: Vec<PathBuf>,
    history_pos: usize,
    sort_key: SortKey,
    sort_order: SortOrder,
    show_hidden: bool,
    filter: String,
    clipboard: Option<FileClipboard>,
}

impl Browser {
    pub fn open(start_dir: impl AsRef<Path>) -> Result<Self, CoreError> {
        let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let dir = normalize_dir_path(start_dir.as_ref(), &base);
        let mut browser = Self {
            current_dir: dir.clone(),
            all_entries: Vec::new(),
            entries: Vec::new(),
            selected: BTreeSet::new(),
            cursor: None,
            anchor: None,
            history: vec![dir],
            history_pos: 0,
            sort_key: SortKey::Name,
            sort_order: SortOrder::Asc,
            show_hidden: false,
            filter: String::new(),
            clipboard: None,
        };
        browser.refresh()?;
        Ok(browser)
    }

    pub fn open_default() -> Result<Self, CoreError> {
        let dir = home_dir()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        Self::open(dir)
    }

    pub fn current_dir(&self) -> &Path {
        &self.current_dir
    }

    pub fn entries(&self) -> &[FileEntry] {
        &self.entries
    }

    pub fn selected(&self) -> &BTreeSet<PathBuf> {
        &self.selected
    }

    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    pub fn sort_key(&self) -> SortKey {
        self.sort_key
    }

    pub fn sort_order(&self) -> SortOrder {
        self.sort_order
    }

    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    pub fn clipboard(&self) -> Option<&FileClipboard> {
        self.clipboard.as_ref()
    }

    pub fn can_go_back(&self) -> bool {
        self.history_pos > 0
    }

    pub fn can_go_forward(&self) -> bool {
        self.history_pos + 1 < self.history.len()
    }

    pub fn breadcrumbs(&self) -> Vec<(String, PathBuf)> {
        let mut crumbs = Vec::new();
        let mut acc = PathBuf::new();
        for comp in self.current_dir.components() {
            match comp {
                Component::Prefix(p) => {
                    acc.push(p.as_os_str());
                }
                Component::RootDir => {
                    acc.push(comp.as_os_str());
                    let label = if acc.as_os_str() == "/" {
                        "/".to_owned()
                    } else {
                        acc.display().to_string()
                    };
                    crumbs.push((label, acc.clone()));
                }
                Component::Normal(seg) => {
                    acc.push(seg);
                    crumbs.push((seg.to_string_lossy().into_owned(), acc.clone()));
                }
                Component::CurDir | Component::ParentDir => {}
            }
        }
        if crumbs.is_empty() {
            crumbs.push((
                self.current_dir.display().to_string(),
                self.current_dir.clone(),
            ));
        }
        crumbs
    }

    pub fn navigate(&mut self, dir: impl AsRef<Path>) -> Result<(), CoreError> {
        let dir = normalize_dir_path(dir.as_ref(), &self.current_dir);
        let listed = read_dir_entries(&dir)?;
        self.current_dir = dir.clone();
        self.all_entries = listed;
        self.filter.clear();
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;

        if self.history.get(self.history_pos) != Some(&dir) {
            self.history.truncate(self.history_pos + 1);
            self.history.push(dir);
            self.history_pos = self.history.len() - 1;
        }

        self.rebuild_visible();
        crate::diag::info(&format!(
            "navigated to '{}' ({} items)",
            self.current_dir.display(),
            self.entries.len()
        ));
        Ok(())
    }

    pub fn go_back(&mut self) -> Result<(), CoreError> {
        if !self.can_go_back() {
            return Ok(());
        }
        let target = self.history[self.history_pos - 1].clone();
        let listed = read_dir_entries(&target)?;
        self.history_pos -= 1;
        self.current_dir = target;
        self.all_entries = listed;
        self.filter.clear();
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        self.rebuild_visible();
        Ok(())
    }

    pub fn go_forward(&mut self) -> Result<(), CoreError> {
        if !self.can_go_forward() {
            return Ok(());
        }
        let target = self.history[self.history_pos + 1].clone();
        let listed = read_dir_entries(&target)?;
        self.history_pos += 1;
        self.current_dir = target;
        self.all_entries = listed;
        self.filter.clear();
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        self.rebuild_visible();
        Ok(())
    }

    pub fn go_up(&mut self) -> Result<(), CoreError> {
        let Some(parent) = self.current_dir.parent().map(Path::to_path_buf) else {
            return Ok(());
        };
        if parent == self.current_dir {
            return Ok(());
        }
        let prev_child = self.current_dir.clone();
        self.navigate(parent)?;
        if let Some(idx) = self.entries.iter().position(|e| e.path == prev_child) {
            self.select_only(idx);
        }
        Ok(())
    }

    pub fn refresh(&mut self) -> Result<(), CoreError> {
        let listed = read_dir_entries(&self.current_dir)?;
        self.all_entries = listed;
        self.rebuild_visible();
        Ok(())
    }

    pub fn set_sort(&mut self, key: SortKey) {
        if self.sort_key == key {
            self.sort_order = self.sort_order.flip();
        } else {
            self.sort_key = key;
            self.sort_order = match key {
                SortKey::Modified | SortKey::Size => SortOrder::Desc,
                SortKey::Name | SortKey::Type => SortOrder::Asc,
            };
        }
        self.rebuild_visible();
    }

    pub fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.rebuild_visible();
    }

    pub fn set_filter(&mut self, query: String) {
        self.filter = query;
        self.rebuild_visible();
    }

    pub fn select_only(&mut self, idx: usize) {
        self.selected.clear();
        if let Some(entry) = self.entries.get(idx) {
            self.selected.insert(entry.path.clone());
            self.cursor = Some(idx);
            self.anchor = Some(idx);
        }
    }

    pub fn toggle_select(&mut self, idx: usize) {
        if let Some(entry) = self.entries.get(idx) {
            if !self.selected.remove(&entry.path) {
                self.selected.insert(entry.path.clone());
            }
            self.cursor = Some(idx);
            self.anchor = Some(idx);
        }
    }

    pub fn extend_select(&mut self, idx: usize) {
        if self.entries.is_empty() {
            return;
        }
        let clamped = idx.min(self.entries.len() - 1);
        let anchor = self.anchor.unwrap_or(clamped).min(self.entries.len() - 1);
        let (lo, hi) = if anchor <= clamped {
            (anchor, clamped)
        } else {
            (clamped, anchor)
        };
        self.selected.clear();
        for entry in &self.entries[lo..=hi] {
            self.selected.insert(entry.path.clone());
        }
        self.cursor = Some(clamped);
    }

    pub fn select_all(&mut self) {
        self.selected.clear();
        for entry in &self.entries {
            self.selected.insert(entry.path.clone());
        }
        if !self.entries.is_empty() && self.cursor.is_none() {
            self.cursor = Some(0);
            self.anchor = Some(0);
        }
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
    }

    pub fn move_cursor(&mut self, delta: isize, extend: bool) {
        if self.entries.is_empty() {
            return;
        }
        let last = self.entries.len() - 1;
        let next = match self.cursor {
            None => {
                if delta >= 0 {
                    0
                } else {
                    last
                }
            }
            Some(c) => {
                if delta < 0 {
                    c.saturating_sub(delta.unsigned_abs())
                } else {
                    c.saturating_add(delta as usize).min(last)
                }
            }
        };
        if extend {
            self.extend_select(next);
        } else {
            self.select_only(next);
        }
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.entries
            .iter()
            .filter(|e| self.selected.contains(&e.path))
            .map(|e| e.path.clone())
            .collect()
    }

    pub fn focused_entry(&self) -> Option<&FileEntry> {
        self.cursor.and_then(|i| self.entries.get(i))
    }

    pub fn create_folder(&mut self, raw_name: &str) -> Result<PathBuf, CoreError> {
        let name = validate_entry_name(raw_name)?;
        let target = self.current_dir.join(name);
        if fs::symlink_metadata(&target).is_ok() {
            return Err(CoreError::AlreadyExists(target));
        }
        fs::create_dir(&target)?;
        crate::diag::info(&format!("created folder '{}'", target.display()));
        self.refresh()?;
        if let Some(idx) = self.entries.iter().position(|e| e.path == target) {
            self.select_only(idx);
        }
        Ok(target)
    }

    pub fn rename_path(&mut self, src: &Path, raw_new_name: &str) -> Result<PathBuf, CoreError> {
        let name = validate_entry_name(raw_new_name)?;
        let parent = src.parent().unwrap_or(&self.current_dir);
        let dst = parent.join(name);
        if dst == src {
            return Ok(dst);
        }
        let is_case_only_on_ci_fs = cfg!(any(target_os = "windows", target_os = "macos"))
            && src.parent() == dst.parent()
            && src
                .file_name()
                .and_then(|s| s.to_str())
                .zip(dst.file_name().and_then(|s| s.to_str()))
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
        if fs::symlink_metadata(&dst).is_ok() && !is_case_only_on_ci_fs {
            return Err(CoreError::AlreadyExists(dst));
        }
        fs::rename(src, &dst)?;
        crate::diag::info(&format!(
            "renamed '{}' -> '{}'",
            src.display(),
            dst.display()
        ));
        self.refresh()?;
        if let Some(idx) = self.entries.iter().position(|e| e.path == dst) {
            self.select_only(idx);
        }
        Ok(dst)
    }

    pub fn copy_selected(&mut self) -> usize {
        let paths = self.selected_paths();
        let n = paths.len();
        if n > 0 {
            self.clipboard = Some(FileClipboard {
                op: ClipboardOp::Copy,
                paths,
            });
        }
        n
    }

    pub fn cut_selected(&mut self) -> usize {
        let paths = self.selected_paths();
        let n = paths.len();
        if n > 0 {
            self.clipboard = Some(FileClipboard {
                op: ClipboardOp::Cut,
                paths,
            });
        }
        n
    }

    pub fn paste_into_current(&mut self) -> Result<usize, CoreError> {
        let Some(clip) = self.clipboard.clone() else {
            return Ok(0);
        };
        let cur_canon =
            fs::canonicalize(&self.current_dir).unwrap_or_else(|_| self.current_dir.clone());
        let mut pasted = Vec::new();
        let mut completed_cut: BTreeSet<PathBuf> = BTreeSet::new();
        let mut first_err: Option<CoreError> = None;

        for src in &clip.paths {
            let Some(name) = src.file_name() else {
                continue;
            };
            match clip.op {
                ClipboardOp::Copy => {
                    let dst = match unique_destination(&self.current_dir, name) {
                        Ok(d) => d,
                        Err(e) => {
                            first_err = Some(e);
                            break;
                        }
                    };
                    if let Err(e) = copy_recursive(src, &dst) {
                        first_err = Some(e);
                        break;
                    }
                    pasted.push(dst);
                }
                ClipboardOp::Cut => {
                    let same_dir = src.parent().is_some_and(|p| {
                        let p_canon = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
                        p_canon == cur_canon
                    });
                    if same_dir {
                        completed_cut.insert(src.clone());
                        continue;
                    }
                    let dst = match unique_destination(&self.current_dir, name) {
                        Ok(d) => d,
                        Err(e) => {
                            first_err = Some(e);
                            break;
                        }
                    };
                    if src != &dst {
                        if let Err(e) = move_entry(src, &dst) {
                            first_err = Some(e);
                            break;
                        }
                        pasted.push(dst);
                    }
                    completed_cut.insert(src.clone());
                }
            }
        }

        if clip.op == ClipboardOp::Cut {
            let remaining: Vec<PathBuf> = clip
                .paths
                .iter()
                .filter(|p| !completed_cut.contains(*p))
                .cloned()
                .collect();
            if remaining.is_empty() {
                self.clipboard = None;
            } else {
                self.clipboard = Some(FileClipboard {
                    op: ClipboardOp::Cut,
                    paths: remaining,
                });
            }
        }

        let count = pasted.len();
        if count > 0 {
            crate::diag::info(&format!(
                "pasted {count} item(s) ({:?}) into '{}'",
                clip.op,
                self.current_dir.display()
            ));
        }

        let refresh_res = self.refresh();
        if !pasted.is_empty() {
            self.selected.clear();
            for p in &pasted {
                self.selected.insert(p.clone());
            }
            if let Some(first) = pasted.first()
                && let Some(idx) = self.entries.iter().position(|e| &e.path == first)
            {
                self.cursor = Some(idx);
                self.anchor = Some(idx);
            }
        }

        if let Some(err) = first_err {
            return Err(err);
        }
        refresh_res?;
        Ok(count)
    }

    pub fn trash_selected(&mut self) -> Result<usize, CoreError> {
        let paths = self.selected_paths();
        self.trash_paths(&paths)
    }

    pub fn trash_paths(&mut self, paths: &[PathBuf]) -> Result<usize, CoreError> {
        if paths.is_empty() {
            return Ok(0);
        }
        let count = paths.len();
        let res = trash_entries(paths);
        if res.is_ok() {
            crate::diag::info(&format!("trashed {count} item(s)"));
            for p in paths {
                self.selected.remove(p);
            }
        }
        let refresh_res = self.refresh();
        res?;
        refresh_res?;
        Ok(count)
    }

    pub fn delete_selected_permanently(&mut self) -> Result<usize, CoreError> {
        let paths = self.selected_paths();
        self.delete_paths_permanently(&paths)
    }

    pub fn delete_paths_permanently(&mut self, paths: &[PathBuf]) -> Result<usize, CoreError> {
        if paths.is_empty() {
            return Ok(0);
        }
        let count = paths.len();
        let res = delete_permanently(paths);
        if res.is_ok() {
            crate::diag::info(&format!("permanently deleted {count} item(s)"));
            for p in paths {
                self.selected.remove(p);
            }
        }
        let refresh_res = self.refresh();
        res?;
        refresh_res?;
        Ok(count)
    }

    fn rebuild_visible(&mut self) {
        let prev_cursor_path = self
            .cursor
            .and_then(|i| self.entries.get(i))
            .map(|e| e.path.clone());
        let prev_anchor_path = self
            .anchor
            .and_then(|i| self.entries.get(i))
            .map(|e| e.path.clone());

        let query = self.filter.to_lowercase();
        let mut visible: Vec<FileEntry> = self
            .all_entries
            .iter()
            .filter(|e| self.show_hidden || !e.is_hidden)
            .filter(|e| query.is_empty() || e.name_lower.contains(&query))
            .cloned()
            .collect();

        let key = self.sort_key;
        let order = self.sort_order;
        visible.sort_by(|a, b| {
            // Directories always appear before files
            let dir_cmp = b.is_dir().cmp(&a.is_dir());
            if dir_cmp != std::cmp::Ordering::Equal {
                return dir_cmp;
            }
            let primary = match key {
                SortKey::Name => a
                    .name_lower
                    .cmp(&b.name_lower)
                    .then_with(|| a.name.cmp(&b.name)),
                SortKey::Size => a
                    .size
                    .cmp(&b.size)
                    .then_with(|| a.name_lower.cmp(&b.name_lower)),
                SortKey::Modified => a
                    .modified_secs
                    .cmp(&b.modified_secs)
                    .then_with(|| a.name_lower.cmp(&b.name_lower)),
                SortKey::Type => a
                    .extension
                    .to_lowercase()
                    .cmp(&b.extension.to_lowercase())
                    .then_with(|| a.name_lower.cmp(&b.name_lower)),
            };
            match order {
                SortOrder::Asc => primary,
                SortOrder::Desc => primary.reverse(),
            }
        });

        self.entries = visible;
        // Prune selections no longer present
        let present: BTreeSet<&Path> = self.entries.iter().map(|e| e.path.as_path()).collect();
        self.selected.retain(|p| present.contains(p.as_path()));
        self.cursor = prev_cursor_path.and_then(|p| self.entries.iter().position(|e| e.path == p));
        self.anchor = prev_anchor_path.and_then(|p| self.entries.iter().position(|e| e.path == p));
    }
}

fn normalize_dir_path(path: &Path, base: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    };
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() && !out.has_root() {
                    out.push(comp.as_os_str());
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    if out.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        out
    }
}

fn read_dir_entries(dir: &Path) -> Result<Vec<FileEntry>, CoreError> {
    let mut out = Vec::new();
    for item in fs::read_dir(dir)? {
        let Ok(entry) = item else {
            continue;
        };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(sym_meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        let is_symlink = sym_meta.file_type().is_symlink();
        let meta = if is_symlink {
            fs::metadata(&path).unwrap_or(sym_meta)
        } else {
            sym_meta
        };

        let kind = if meta.is_dir() {
            EntryKind::Directory
        } else if is_symlink {
            EntryKind::Symlink
        } else {
            EntryKind::File
        };

        let extension = if kind == EntryKind::Directory {
            String::new()
        } else {
            path.extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_owned()
        };

        let size = if kind == EntryKind::Directory {
            0
        } else {
            meta.len()
        };

        let modified_secs = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let is_hidden = is_entry_hidden(&name, &meta);
        let name_lower = name.to_lowercase();
        let type_label_cached = match kind {
            EntryKind::Directory => "Folder".to_owned(),
            EntryKind::Symlink => "Link".to_owned(),
            EntryKind::File => {
                if extension.is_empty() {
                    "File".to_owned()
                } else {
                    extension.to_uppercase()
                }
            }
        };
        let modified_label_cached = format_modified_time(modified_secs);
        let icon_key_cached = crate::icon::icon_cache_key(&path, kind);

        out.push(FileEntry {
            name,
            name_lower,
            path,
            kind,
            extension,
            size,
            modified_secs,
            is_hidden,
            type_label_cached,
            modified_label_cached,
            icon_key_cached,
        });
    }
    Ok(out)
}

#[cfg(target_os = "windows")]
fn is_entry_hidden(name: &str, meta: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    const FILE_ATTRIBUTE_SYSTEM: u32 = 0x4;
    let attrs = meta.file_attributes();
    (attrs & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM)) != 0 || name.starts_with('.')
}

#[cfg(not(target_os = "windows"))]
fn is_entry_hidden(name: &str, _meta: &fs::Metadata) -> bool {
    name.starts_with('.')
}

/// Format a UNIX epoch timestamp (seconds) as `YYYY-MM-DD HH:MM` in local time on Windows
/// (and UTC on non-Windows without extra dependencies). Returns empty string for `0`.
pub fn format_modified_time(unix_secs: u64) -> String {
    if unix_secs == 0 {
        return String::new();
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(s) = format_windows_local_time(unix_secs) {
            return s;
        }
    }
    format_utc_time(unix_secs)
}

#[cfg(target_os = "windows")]
fn format_windows_local_time(unix_secs: u64) -> Option<String> {
    use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};

    // Windows FILETIME epoch is 1601-01-01 in 100-nanosecond intervals.
    const UNIX_TO_WINDOWS_EPOCH_SECS: u64 = 11_644_473_600;
    let ticks = unix_secs
        .checked_add(UNIX_TO_WINDOWS_EPOCH_SECS)?
        .checked_mul(10_000_000)?;
    let utc_ft = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let mut utc_st = SYSTEMTIME::default();
    let mut local_st = SYSTEMTIME::default();
    // SAFETY: Standard Win32 UTC FILETIME -> UTC SYSTEMTIME -> DST-accurate local SYSTEMTIME.
    unsafe {
        FileTimeToSystemTime(&utc_ft, &mut utc_st).ok()?;
        SystemTimeToTzSpecificLocalTime(None, &utc_st, &mut local_st).ok()?;
    }
    Some(format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        local_st.wYear, local_st.wMonth, local_st.wDay, local_st.wHour, local_st.wMinute
    ))
}

fn format_utc_time(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let rem = unix_secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    // Howard Hinnant's civil-from-days algorithm
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn navigation_history_sorting_and_filtering() {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("b.txt"), "hello").unwrap();
        fs::write(dir.path().join("a.rs"), "fn main() {}").unwrap();
        fs::write(dir.path().join(".secret"), "hidden").unwrap();

        let mut b = Browser::open(dir.path()).unwrap();
        // Directories first, hidden excluded by default
        let names: Vec<&str> = b.entries().iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["sub", "a.rs", "b.txt"]);

        // Toggle hidden
        b.toggle_hidden();
        assert!(b.entries().iter().any(|e| e.name == ".secret"));

        // Filter
        b.set_filter("rs".to_owned());
        assert_eq!(b.entries().len(), 1);
        assert_eq!(b.entries()[0].name, "a.rs");
        b.set_filter(String::new());

        // Navigate into sub, then back and forward
        let sub = dir.path().join("sub");
        b.navigate(&sub).unwrap();
        assert_eq!(b.current_dir(), sub.as_path());
        assert!(b.can_go_back());

        b.go_back().unwrap();
        assert_eq!(b.current_dir(), dir.path());
        assert!(b.can_go_forward());

        b.go_forward().unwrap();
        assert_eq!(b.current_dir(), sub.as_path());

        b.go_up().unwrap();
        assert_eq!(b.current_dir(), dir.path());
    }

    #[test]
    fn mkdir_rename_copy_paste_cut_paste_and_self_copy_guard() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("note.txt"), "klarware").unwrap();

        let mut b = Browser::open(dir.path()).unwrap();
        let folder = b.create_folder("docs").unwrap();
        assert!(folder.is_dir());

        // Select note.txt, copy, paste in same folder -> note (copy).txt
        let idx = b
            .entries()
            .iter()
            .position(|e| e.name == "note.txt")
            .unwrap();
        b.select_only(idx);
        assert_eq!(b.copy_selected(), 1);
        assert_eq!(b.paste_into_current().unwrap(), 1);
        assert!(dir.path().join("note (copy).txt").is_file());

        // Rename note (copy).txt -> moved.txt
        let copied = dir.path().join("note (copy).txt");
        let renamed = b.rename_path(&copied, "moved.txt").unwrap();
        assert_eq!(renamed, dir.path().join("moved.txt"));

        // Cut moved.txt and paste into docs/
        assert_eq!(b.cut_selected(), 1);
        b.navigate(&folder).unwrap();
        assert_eq!(b.paste_into_current().unwrap(), 1);
        assert!(folder.join("moved.txt").is_file());
        assert!(!dir.path().join("moved.txt").exists());

        // Self-copy guard: cannot copy docs/ into docs/sub/
        let err = copy_recursive(&folder, &folder.join("inside")).unwrap_err();
        assert!(matches!(err, CoreError::CopyIntoSelf));

        // Invalid names rejected
        assert!(b.create_folder("../evil").is_err());
        assert!(b.create_folder("").is_err());
    }

    #[test]
    fn cut_paste_same_directory_is_noop() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("stay.txt"), "hello").unwrap();

        let mut b = Browser::open(dir.path()).unwrap();
        b.select_only(0);
        assert_eq!(b.cut_selected(), 1);
        assert_eq!(b.paste_into_current().unwrap(), 0);
        assert!(dir.path().join("stay.txt").is_file());
        assert!(!dir.path().join("stay (copy).txt").exists());
        assert!(b.clipboard().is_none());
    }

    #[test]
    fn cursor_tracks_entry_across_sort_filter_and_clear_selection() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a.txt"), "1").unwrap();
        fs::write(dir.path().join("b.txt"), "22").unwrap();
        fs::write(dir.path().join("c.txt"), "333").unwrap();

        let mut b = Browser::open(dir.path()).unwrap();
        // Select a.txt (index 0)
        b.select_only(0);
        assert_eq!(b.focused_entry().unwrap().name, "a.txt");

        // Reverse sort by Name -> a.txt moves to index 2, cursor should follow it
        b.set_sort(SortKey::Name);
        assert_eq!(b.focused_entry().unwrap().name, "a.txt");
        assert_eq!(b.cursor(), Some(2));

        // Filter out a.txt -> cursor becomes None
        b.set_filter("b".to_owned());
        assert_eq!(b.cursor(), None);

        // Select b.txt then clear_selection -> cursor also cleared
        b.select_only(0);
        assert_eq!(b.cursor(), Some(0));
        b.clear_selection();
        assert_eq!(b.cursor(), None);
        assert!(b.selected().is_empty());
    }

    #[test]
    fn relative_open_and_parent_navigation_normalize_cleanly() {
        let dir = TempDir::new().unwrap();
        let sub = dir.path().join("child");
        fs::create_dir(&sub).unwrap();

        let mut b = Browser::open(sub.join("..").join("child")).unwrap();
        assert_eq!(b.current_dir(), sub.as_path());
        assert!(!b.breadcrumbs().is_empty());

        b.go_up().unwrap();
        assert_eq!(b.current_dir(), dir.path());
    }

    #[test]
    fn multi_select_extend_toggle_and_batch_delete_permanently() {
        let dir = TempDir::new().unwrap();
        for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
            fs::write(dir.path().join(name), name).unwrap();
        }

        let mut b = Browser::open(dir.path()).unwrap();
        b.select_only(0);
        b.extend_select(2);
        assert_eq!(b.selected().len(), 3); // a, b, c

        b.toggle_select(1); // deselect b
        assert_eq!(b.selected().len(), 2); // a, c

        let deleted = b.delete_selected_permanently().unwrap();
        assert_eq!(deleted, 2);
        assert!(!dir.path().join("a.txt").exists());
        assert!(dir.path().join("b.txt").is_file());
        assert!(!dir.path().join("c.txt").exists());
        assert!(dir.path().join("d.txt").is_file());
        assert!(b.selected().is_empty());
    }

    #[test]
    fn hidden_files_toggle_and_move_cursor_with_extend() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join(".secret"), "shh").unwrap();
        fs::write(dir.path().join("alpha.txt"), "a").unwrap();
        fs::write(dir.path().join("beta.txt"), "b").unwrap();

        let mut b = Browser::open(dir.path()).unwrap();
        assert!(!b.show_hidden());
        assert_eq!(b.entries().len(), 2);

        b.toggle_hidden();
        assert!(b.show_hidden());
        assert_eq!(b.entries().len(), 3);

        b.select_only(0);
        b.move_cursor(1, true);
        assert_eq!(b.selected().len(), 2);
        assert_eq!(b.cursor(), Some(1));
    }
}
