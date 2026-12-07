use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use iced::event::{self, Event};
use iced::keyboard::{self, Key, Modifiers, key::Named};
use iced::mouse;
use iced::widget::image as iced_image;
use iced::widget::scrollable::RelativeOffset;
use iced::widget::{
    button, center, column, container, horizontal_rule, horizontal_space, mouse_area, opaque, row,
    scrollable, stack, text, text_input, vertical_rule,
};
use iced::{
    Alignment, Background, Border, Color, Element, Font, Length, Padding, Point, Size,
    Subscription, Task, Theme, time, window,
};
use klar_file_core::{
    Browser, ClipboardOp, EntryKind, EntryProperties, FileConfig, HashAlgo, IconBitmap, Place,
    SortKey, SortOrder, compress_to_zip, compute_file_hash, dir_fingerprint, extract_entry_icon,
    extract_zip_to_named_folder, format_modified_time, inspect_properties, open_terminal_at,
    open_with_os, reveal_in_system_explorer,
};

const ICON_RGBA_64: &[u8] = include_bytes!("../assets/klar-file-64.rgba");
const DOUBLE_CLICK_MS: u64 = 400;

// Shared Klarware dark palette
const BG_MAIN: Color = Color::from_rgb(0.118, 0.122, 0.133); // #1E1F22
const BG_SIDEBAR: Color = Color::from_rgb(0.137, 0.141, 0.157); // #232428
const BG_CHROME: Color = Color::from_rgb(0.149, 0.153, 0.169); // #26272B
const BG_MENU: Color = Color::from_rgb(0.169, 0.176, 0.192); // #2B2D31
const BG_HOVER: Color = Color::from_rgb(0.235, 0.251, 0.286); // #3C4049
const BG_SELECTED: Color = Color::from_rgb(0.180, 0.357, 0.600); // #2E5B99
const BG_DANGER: Color = Color::from_rgb(0.650, 0.220, 0.220);
const BORDER_SUBTLE: Color = Color::from_rgb(0.220, 0.231, 0.255); // #383B41
const BORDER_MENU: Color = Color::from_rgb(0.290, 0.306, 0.341); // #4A4E57
const FG_TEXT: Color = Color::from_rgb(0.902, 0.906, 0.918); // #E6E7EA
const FG_MUTED: Color = Color::from_rgb(0.600, 0.620, 0.667); // #999EAA
const FG_FOLDER: Color = Color::from_rgb(0.420, 0.690, 1.000); // #6BB0FF

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuKind {
    File,
    Edit,
    View,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum ContextMenuKind {
    Item,
    Background,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ContextMenu {
    kind: ContextMenuKind,
    pos: Point,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HashState {
    Computing,
    Ready(String),
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Modal {
    NewFolder {
        input: String,
    },
    Rename {
        target: PathBuf,
        input: String,
    },
    ConfirmDelete {
        paths: Vec<PathBuf>,
        permanent: bool,
    },
    Properties {
        props: EntryProperties,
        hashes: HashMap<HashAlgo, HashState>,
    },
}

#[derive(Debug, Clone)]
enum Message {
    KeyEvent {
        key: Key,
        modified_key: Key,
        modifiers: Modifiers,
        captured: bool,
    },
    ModifiersChanged(Modifiers),
    ToggleMenu(MenuKind),
    HoverMenu(MenuKind),
    CloseMenu,
    OpenRowContextMenu(usize),
    OpenBgContextMenu,
    CloseContextMenu,
    CursorMoved(Point),
    WindowResized(Size),
    Navigate(PathBuf),
    GoBack,
    GoForward,
    GoUp,
    Refresh,
    TogglePinCurrent,
    StartEditPath,
    PathInputChanged(String),
    SubmitPath,
    CancelEditPath,
    FocusFilter,
    FilterChanged(String),
    ClearFilter,
    SetSort(SortKey),
    ToggleHidden,
    ClickRow(usize),
    ActivateFocused,
    OpenTerminal,
    RevealInExplorer(Option<PathBuf>),
    CopySelected,
    CutSelected,
    Paste,
    CopyPath,
    CopyText {
        label: &'static str,
        value: String,
    },
    SelectAll,
    OpenNewFolderModal,
    OpenRenameModal,
    OpenProperties(Option<PathBuf>),
    PropertiesLoaded {
        req_id: u64,
        result: Result<EntryProperties, String>,
    },
    ComputeHash(HashAlgo),
    HashComputed {
        req_id: u64,
        algo: HashAlgo,
        result: Result<String, String>,
    },
    ExtractZip(PathBuf),
    CompressSelected,
    ArchiveFinished(Result<String, String>),
    RequestDelete {
        permanent: bool,
    },
    ModalInputChanged(String),
    ModalSubmit,
    ModalCancel,
    IconsLoaded(Vec<(String, Option<IconBitmap>)>),
    WatchTick,
    WatchChecked(u64, PathBuf, Option<(u64, usize, u64)>),
    ExitApp,
}

enum LazyClipboard {
    Uninit,
    Ready(arboard::Clipboard),
    Disabled,
}

impl LazyClipboard {
    fn get_mut(&mut self) -> Option<&mut arboard::Clipboard> {
        if matches!(self, Self::Uninit) {
            *self = match arboard::Clipboard::new() {
                Ok(cb) => Self::Ready(cb),
                Err(_) => Self::Disabled,
            };
        }
        match self {
            Self::Ready(cb) => Some(cb),
            Self::Uninit | Self::Disabled => None,
        }
    }
}

struct GuiApp {
    browser: Browser,
    config: FileConfig,
    config_path: Option<PathBuf>,
    places: Vec<Place>,
    modifiers: Modifiers,
    open_menu: Option<MenuKind>,
    context_menu: Option<ContextMenu>,
    last_row_rclick: Option<Instant>,
    cursor_pos: Point,
    window_size: Size,
    modal: Option<Modal>,
    modal_input_id: text_input::Id,
    editing_path: bool,
    path_input: String,
    path_input_id: text_input::Id,
    filter_input_id: text_input::Id,
    list_scroll_id: scrollable::Id,
    last_click: Option<(Instant, PathBuf)>,
    clipboard: LazyClipboard,
    status_msg: String,
    icon_cache: HashMap<String, Option<iced_image::Handle>>,
    icons_in_flight: HashSet<String>,
    last_dir_fingerprint: Option<(u64, usize, u64)>,
    watch_in_flight: bool,
    watch_gen: u64,
    properties_req_id: u64,
    active_archive_ops: usize,
}

impl GuiApp {
    fn new(browser: Browser) -> Self {
        let path_str = browser.current_dir().display().to_string();
        let config_path = FileConfig::default_config_path();
        let config = config_path
            .as_deref()
            .map(FileConfig::load_or_init)
            .unwrap_or_default();
        let places = config.resolve_places();
        Self {
            browser,
            config,
            config_path,
            places,
            modifiers: Modifiers::empty(),
            open_menu: None,
            context_menu: None,
            last_row_rclick: None,
            cursor_pos: Point::ORIGIN,
            window_size: Size::new(1024.0, 768.0),
            modal: None,
            modal_input_id: text_input::Id::unique(),
            editing_path: false,
            path_input: path_str,
            path_input_id: text_input::Id::unique(),
            filter_input_id: text_input::Id::unique(),
            list_scroll_id: scrollable::Id::unique(),
            last_click: None,
            clipboard: LazyClipboard::Uninit,
            status_msg: String::new(),
            icon_cache: HashMap::new(),
            icons_in_flight: HashSet::new(),
            last_dir_fingerprint: None,
            watch_in_flight: false,
            watch_gen: 0,
            properties_req_id: 0,
            active_archive_ops: 0,
        }
    }

    fn bump_watch_gen(&mut self) {
        self.watch_gen = self.watch_gen.wrapping_add(1);
        self.last_dir_fingerprint = None;
    }

    fn scroll_cursor_into_view(&self) -> Task<Message> {
        let len = self.browser.entries().len();
        let Some(cursor) = self.browser.cursor() else {
            return Task::none();
        };
        if len <= 1 {
            return Task::none();
        }
        let y = (cursor as f32 / (len - 1) as f32).clamp(0.0, 1.0);
        scrollable::snap_to(self.list_scroll_id.clone(), RelativeOffset { x: 0.0, y })
    }

    fn request_missing_icons(&mut self) -> Task<Message> {
        let mut missing = Vec::new();
        for entry in self.browser.entries() {
            let key = entry.icon_key();
            if !self.icon_cache.contains_key(key) && self.icons_in_flight.insert(key.to_owned()) {
                missing.push((key.to_owned(), entry.path.clone(), entry.kind));
            }
        }
        if missing.is_empty() {
            return Task::none();
        }
        let fallback_keys: Vec<String> = missing.iter().map(|(k, _, _)| k.clone()).collect();
        Task::perform(
            async move {
                match tokio::task::spawn_blocking(move || {
                    missing
                        .into_iter()
                        .map(|(k, p, kind)| (k, extract_entry_icon(&p, kind)))
                        .collect()
                })
                .await
                {
                    Ok(v) => v,
                    Err(_) => fallback_keys.into_iter().map(|k| (k, None)).collect(),
                }
            },
            Message::IconsLoaded,
        )
    }

    fn title(&self) -> String {
        let dir = self
            .browser
            .current_dir()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.browser.current_dir().display().to_string());
        format!("{dir} — Klar File")
    }

    fn sync_path_input(&mut self) {
        self.path_input = self.browser.current_dir().display().to_string();
        self.editing_path = false;
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match &message {
            Message::ToggleMenu(_)
            | Message::HoverMenu(_)
            | Message::CloseMenu
            | Message::OpenRowContextMenu(_)
            | Message::OpenBgContextMenu
            | Message::CloseContextMenu
            | Message::CursorMoved(_)
            | Message::WindowResized(_)
            | Message::ModifiersChanged(_)
            | Message::IconsLoaded(_)
            | Message::WatchTick
            | Message::WatchChecked(_, _, _)
            | Message::PropertiesLoaded { .. }
            | Message::HashComputed { .. }
            | Message::KeyEvent { .. } => {}
            _ => {
                self.open_menu = None;
                self.context_menu = None;
                self.status_msg.clear();
            }
        }

        match message {
            Message::ModifiersChanged(mods) => {
                self.modifiers = mods;
            }
            Message::ToggleMenu(kind) => {
                self.open_menu = if self.open_menu == Some(kind) {
                    None
                } else {
                    Some(kind)
                };
            }
            Message::HoverMenu(kind) => {
                if self.open_menu.is_some() {
                    self.open_menu = Some(kind);
                }
            }
            Message::CloseMenu => {
                self.open_menu = None;
            }
            Message::OpenRowContextMenu(idx) => {
                if self.modal.is_some() {
                    return Task::none();
                }
                self.open_menu = None;
                self.last_row_rclick = Some(Instant::now());
                if let Some(entry) = self.browser.entries().get(idx)
                    && !self.browser.selected().contains(&entry.path)
                {
                    self.browser.select_only(idx);
                }
                self.context_menu = Some(ContextMenu {
                    kind: ContextMenuKind::Item,
                    pos: self.cursor_pos,
                });
            }
            Message::OpenBgContextMenu => {
                if self.modal.is_some() {
                    return Task::none();
                }
                if self
                    .last_row_rclick
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(50))
                {
                    return Task::none();
                }
                self.open_menu = None;
                self.context_menu = Some(ContextMenu {
                    kind: ContextMenuKind::Background,
                    pos: self.cursor_pos,
                });
            }
            Message::CloseContextMenu => {
                self.context_menu = None;
            }
            Message::CursorMoved(pos) => {
                self.cursor_pos = pos;
            }
            Message::WindowResized(size) => {
                if size.width > 0.0 && size.height > 0.0 {
                    self.window_size = size;
                }
            }
            Message::Navigate(path) => match self.browser.navigate(&path) {
                Ok(()) => {
                    self.last_click = None;
                    self.bump_watch_gen();
                    self.sync_path_input();
                    return self.request_missing_icons();
                }
                Err(e) => self.status_msg = format!("Cannot open '{}': {e}", path.display()),
            },
            Message::GoBack => {
                if self.modal.is_some() || !self.browser.can_go_back() {
                    return Task::none();
                }
                if let Err(e) = self.browser.go_back() {
                    self.status_msg = format!("Back failed: {e}");
                } else {
                    self.last_click = None;
                    self.bump_watch_gen();
                    self.sync_path_input();
                    return self.request_missing_icons();
                }
            }
            Message::GoForward => {
                if self.modal.is_some() || !self.browser.can_go_forward() {
                    return Task::none();
                }
                if let Err(e) = self.browser.go_forward() {
                    self.status_msg = format!("Forward failed: {e}");
                } else {
                    self.last_click = None;
                    self.bump_watch_gen();
                    self.sync_path_input();
                    return self.request_missing_icons();
                }
            }
            Message::GoUp => {
                if let Err(e) = self.browser.go_up() {
                    self.status_msg = format!("Up failed: {e}");
                } else {
                    self.last_click = None;
                    self.bump_watch_gen();
                    self.sync_path_input();
                    return self.request_missing_icons();
                }
            }
            Message::Refresh => {
                self.last_click = None;
                self.bump_watch_gen();
                if let Some(ref p) = self.config_path {
                    self.config = FileConfig::load_or_init(p);
                }
                self.places = self.config.resolve_places();
                if let Err(e) = self.browser.refresh() {
                    self.status_msg = format!("Refresh failed: {e}");
                } else {
                    self.status_msg = "Refreshed".to_owned();
                    return self.request_missing_icons();
                }
            }
            Message::TogglePinCurrent => {
                let cur = self.browser.current_dir().to_path_buf();
                let pinned = if self.config.is_pinned(&cur) {
                    self.config.unpin_place(&cur);
                    false
                } else {
                    self.config.pin_place(cur);
                    true
                };
                if let Some(ref p) = self.config_path
                    && let Err(e) = self.config.save(p)
                {
                    self.status_msg = format!("Config save failed: {e}");
                } else {
                    self.status_msg = if pinned {
                        "Pinned to Places".to_owned()
                    } else {
                        "Removed from Places".to_owned()
                    };
                }
                self.places = self.config.resolve_places();
            }
            Message::StartEditPath => {
                self.editing_path = true;
                self.path_input = self.browser.current_dir().display().to_string();
                return text_input::focus(self.path_input_id.clone());
            }
            Message::PathInputChanged(val) => {
                self.path_input = val;
            }
            Message::SubmitPath => {
                let raw = PathBuf::from(self.path_input.trim());
                let target = if raw.is_relative() {
                    self.browser.current_dir().join(raw)
                } else {
                    raw
                };
                if target.is_dir() {
                    return self.update(Message::Navigate(target));
                } else if target.is_file() {
                    if let Err(e) = open_with_os(&target) {
                        self.status_msg = format!("Open failed: {e}");
                    }
                    self.sync_path_input();
                } else {
                    self.status_msg = format!("Path not found: {}", target.display());
                }
            }
            Message::CancelEditPath => {
                self.sync_path_input();
            }
            Message::FocusFilter => {
                return text_input::focus(self.filter_input_id.clone());
            }
            Message::FilterChanged(q) => {
                self.last_click = None;
                self.browser.set_filter(q);
            }
            Message::ClearFilter => {
                self.last_click = None;
                self.browser.set_filter(String::new());
            }
            Message::SetSort(key) => {
                self.last_click = None;
                self.browser.set_sort(key);
            }
            Message::ToggleHidden => {
                self.last_click = None;
                self.browser.toggle_hidden();
                return self.request_missing_icons();
            }
            Message::ClickRow(idx) => {
                self.editing_path = false;
                if self.modifiers.shift() {
                    self.browser.extend_select(idx);
                    self.last_click = None;
                } else if self.modifiers.command() {
                    self.browser.toggle_select(idx);
                    self.last_click = None;
                } else {
                    let now = Instant::now();
                    let clicked_path = self.browser.entries().get(idx).map(|e| e.path.clone());
                    let is_double = clicked_path.as_ref().is_some_and(|p| {
                        self.last_click.as_ref().is_some_and(|(t, prev_path)| {
                            prev_path == p
                                && now.duration_since(*t) <= Duration::from_millis(DOUBLE_CLICK_MS)
                        })
                    });
                    self.browser.select_only(idx);
                    if is_double {
                        self.last_click = None;
                        return self.update(Message::ActivateFocused);
                    }
                    self.last_click = clicked_path.map(|p| (now, p));
                }
            }
            Message::ActivateFocused => {
                if let Some(entry) = self.browser.focused_entry().cloned() {
                    if entry.is_dir() {
                        return self.update(Message::Navigate(entry.path));
                    } else if let Err(e) = open_with_os(&entry.path) {
                        self.status_msg = format!("Open failed: {e}");
                    }
                }
            }
            Message::OpenTerminal => {
                if let Err(e) = open_terminal_at(self.browser.current_dir()) {
                    self.status_msg = format!("Terminal failed: {e}");
                }
            }
            Message::RevealInExplorer(explicit) => {
                let target = explicit
                    .or_else(|| self.browser.focused_entry().map(|e| e.path.clone()))
                    .unwrap_or_else(|| self.browser.current_dir().to_path_buf());
                if let Err(e) = reveal_in_system_explorer(&target) {
                    self.status_msg = format!("Reveal failed: {e}");
                }
            }
            Message::CopySelected => {
                let n = self.browser.copy_selected();
                if n > 0 {
                    self.status_msg = format!("Copied {n} item(s)");
                }
            }
            Message::CutSelected => {
                let n = self.browser.cut_selected();
                if n > 0 {
                    self.status_msg = format!("Cut {n} item(s)");
                }
            }
            Message::Paste => match self.browser.paste_into_current() {
                Ok(n) if n > 0 => {
                    self.bump_watch_gen();
                    self.status_msg = format!("Pasted {n} item(s)");
                    return self.request_missing_icons();
                }
                Ok(_) => {}
                Err(e) => self.status_msg = format!("Paste failed: {e}"),
            },
            Message::CopyPath => {
                let paths = self.browser.selected_paths();
                let text = if paths.is_empty() {
                    self.browser.current_dir().display().to_string()
                } else {
                    paths
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                if let Some(cb) = self.clipboard.get_mut() {
                    let _ = cb.set_text(text);
                    self.status_msg = "Path copied to clipboard".to_owned();
                }
            }
            Message::SelectAll => {
                self.browser.select_all();
            }
            Message::OpenNewFolderModal => {
                self.properties_req_id = self.properties_req_id.wrapping_add(1);
                self.modal = Some(Modal::NewFolder {
                    input: "New Folder".to_owned(),
                });
                return text_input::focus(self.modal_input_id.clone());
            }
            Message::OpenRenameModal => {
                if let Some(entry) = self.browser.focused_entry().cloned() {
                    self.properties_req_id = self.properties_req_id.wrapping_add(1);
                    self.modal = Some(Modal::Rename {
                        target: entry.path,
                        input: entry.name,
                    });
                    return text_input::focus(self.modal_input_id.clone());
                }
            }
            Message::RequestDelete { permanent } => {
                let paths = self.browser.selected_paths();
                if !paths.is_empty() {
                    self.properties_req_id = self.properties_req_id.wrapping_add(1);
                    self.modal = Some(Modal::ConfirmDelete { paths, permanent });
                }
            }
            Message::ModalInputChanged(val) => match &mut self.modal {
                Some(Modal::NewFolder { input }) | Some(Modal::Rename { input, .. }) => {
                    *input = val;
                }
                _ => {}
            },
            Message::ModalSubmit => {
                let Some(modal) = self.modal.take() else {
                    return Task::none();
                };
                match modal {
                    Modal::NewFolder { input } => match self.browser.create_folder(&input) {
                        Ok(_) => {
                            self.bump_watch_gen();
                            self.status_msg = format!("Created folder '{input}'");
                            return self.request_missing_icons();
                        }
                        Err(e) => {
                            self.status_msg = format!("Create folder failed: {e}");
                            self.modal = Some(Modal::NewFolder { input });
                        }
                    },
                    Modal::Rename { target, input } => {
                        match self.browser.rename_path(&target, &input) {
                            Ok(_) => {
                                self.bump_watch_gen();
                                self.status_msg = format!("Renamed to '{input}'");
                                return self.request_missing_icons();
                            }
                            Err(e) => {
                                self.status_msg = format!("Rename failed: {e}");
                                self.modal = Some(Modal::Rename { target, input });
                            }
                        }
                    }
                    Modal::ConfirmDelete { paths, permanent } => {
                        let res = if permanent {
                            self.browser.delete_paths_permanently(&paths)
                        } else {
                            self.browser.trash_paths(&paths)
                        };
                        match res {
                            Ok(n) => {
                                self.bump_watch_gen();
                                self.status_msg = if permanent {
                                    format!("Permanently deleted {n} item(s)")
                                } else {
                                    format!("Moved {n} item(s) to Trash")
                                };
                            }
                            Err(e) => self.status_msg = format!("Delete failed: {e}"),
                        }
                    }
                    Modal::Properties { .. } => {}
                }
            }
            Message::CopyText { label, value } => {
                if let Some(cb) = self.clipboard.get_mut() {
                    if cb.set_text(value).is_ok() {
                        self.status_msg = format!("Copied {label} to clipboard");
                    } else {
                        self.status_msg = "Failed to access clipboard".to_owned();
                    }
                }
            }
            Message::OpenProperties(target) => {
                let path = target
                    .or_else(|| self.browser.focused_entry().map(|e| e.path.clone()))
                    .or_else(|| self.browser.selected_paths().into_iter().next())
                    .unwrap_or_else(|| self.browser.current_dir().to_path_buf());
                self.properties_req_id = self.properties_req_id.wrapping_add(1);
                let req_id = self.properties_req_id;
                self.status_msg = "Inspecting properties...".to_owned();
                return Task::perform(
                    async move {
                        let result = tokio::task::spawn_blocking(move || inspect_properties(&path))
                            .await
                            .map_err(|e| e.to_string())
                            .and_then(|r| r.map_err(|e| e.to_string()));
                        Message::PropertiesLoaded { req_id, result }
                    },
                    |msg| msg,
                );
            }
            Message::PropertiesLoaded { req_id, result } => {
                if req_id != self.properties_req_id {
                    return Task::none();
                }
                match result {
                    Ok(props) => {
                        self.status_msg.clear();
                        self.modal = Some(Modal::Properties {
                            props,
                            hashes: HashMap::new(),
                        });
                    }
                    Err(e) => {
                        self.status_msg = format!("Properties failed: {e}");
                    }
                }
            }
            Message::ComputeHash(algo) => {
                let Some(Modal::Properties { props, hashes }) = &mut self.modal else {
                    return Task::none();
                };
                if !props.is_file || matches!(hashes.get(&algo), Some(HashState::Computing)) {
                    return Task::none();
                }
                let path = props.path.clone();
                let req_id = self.properties_req_id;
                hashes.insert(algo, HashState::Computing);
                return Task::perform(
                    async move {
                        let result =
                            tokio::task::spawn_blocking(move || compute_file_hash(&path, algo))
                                .await
                                .map_err(|e| e.to_string())
                                .and_then(|r| r.map_err(|e| e.to_string()));
                        Message::HashComputed {
                            req_id,
                            algo,
                            result,
                        }
                    },
                    |msg| msg,
                );
            }
            Message::HashComputed {
                req_id,
                algo,
                result,
            } => {
                if req_id != self.properties_req_id {
                    return Task::none();
                }
                if let Some(Modal::Properties { hashes, .. }) = &mut self.modal {
                    let state = match result {
                        Ok(hex) => HashState::Ready(hex),
                        Err(e) => HashState::Error(e),
                    };
                    hashes.insert(algo, state);
                }
            }
            Message::ExtractZip(zip_path) => {
                let label = zip_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| zip_path.display().to_string());
                self.active_archive_ops += 1;
                self.status_msg = format!("Extracting '{label}'...");
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let dest = extract_zip_to_named_folder(&zip_path)?;
                            let folder = dest
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| dest.display().to_string());
                            Ok::<String, klar_file_core::CoreError>(format!(
                                "Extracted to '{folder}'"
                            ))
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                    },
                    Message::ArchiveFinished,
                );
            }
            Message::CompressSelected => {
                let paths = self.browser.selected_paths();
                if paths.is_empty() {
                    return Task::none();
                }
                let dest_dir = self.browser.current_dir().to_path_buf();
                self.active_archive_ops += 1;
                self.status_msg = "Compressing to .zip...".to_owned();
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || {
                            let zip_path = compress_to_zip(&paths, &dest_dir)?;
                            let name = zip_path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| zip_path.display().to_string());
                            Ok::<String, klar_file_core::CoreError>(format!("Created '{name}'"))
                        })
                        .await
                        .map_err(|e| e.to_string())
                        .and_then(|r| r.map_err(|e| e.to_string()))
                    },
                    Message::ArchiveFinished,
                );
            }
            Message::ArchiveFinished(res) => {
                self.active_archive_ops = self.active_archive_ops.saturating_sub(1);
                match res {
                    Ok(msg) => {
                        self.bump_watch_gen();
                        let _ = self.browser.refresh();
                        self.status_msg = msg;
                        return self.request_missing_icons();
                    }
                    Err(e) => {
                        self.status_msg = format!("Archive error: {e}");
                    }
                }
            }
            Message::ModalCancel => {
                self.properties_req_id = self.properties_req_id.wrapping_add(1);
                self.modal = None;
            }
            Message::IconsLoaded(loaded) => {
                for (key, bitmap) in loaded {
                    self.icons_in_flight.remove(&key);
                    if self.icon_cache.len() >= 512 {
                        // Evict per-file path icons first, preserving shared dir/ext icons
                        self.icon_cache.retain(|k, _| !k.starts_with("path:"));
                        if self.icon_cache.len() >= 512 {
                            let keep: HashSet<String> = self
                                .browser
                                .entries()
                                .iter()
                                .map(|e| e.icon_key().to_owned())
                                .collect();
                            self.icon_cache
                                .retain(|k, _| k == "dir" || keep.contains(k));
                        }
                    }
                    let handle =
                        bitmap.map(|b| iced_image::Handle::from_rgba(b.width, b.height, b.rgba));
                    self.icon_cache.insert(key, handle);
                }
            }
            Message::WatchTick => {
                if self.watch_in_flight
                    || self.modal.is_some()
                    || self.context_menu.is_some()
                    || self.open_menu.is_some()
                {
                    return Task::none();
                }
                self.watch_in_flight = true;
                let dir = self.browser.current_dir().to_path_buf();
                let watch_gen = self.watch_gen;
                return Task::perform(
                    async move {
                        let d = dir.clone();
                        let fp = tokio::task::spawn_blocking(move || dir_fingerprint(&d))
                            .await
                            .ok()
                            .flatten();
                        (watch_gen, dir, fp)
                    },
                    |(watch_gen, dir, fp)| Message::WatchChecked(watch_gen, dir, fp),
                );
            }
            Message::WatchChecked(watch_gen, dir, fp) => {
                self.watch_in_flight = false;
                if watch_gen != self.watch_gen
                    || dir != self.browser.current_dir()
                    || self.modal.is_some()
                    || self.context_menu.is_some()
                    || self.open_menu.is_some()
                {
                    return Task::none();
                }
                if let Some(new_fp) = fp {
                    if let Some(prev_fp) = self.last_dir_fingerprint {
                        if prev_fp != new_fp {
                            self.last_dir_fingerprint = Some(new_fp);
                            self.last_click = None;
                            if self.browser.refresh().is_ok() {
                                return self.request_missing_icons();
                            }
                        }
                    } else {
                        self.last_dir_fingerprint = Some(new_fp);
                    }
                }
            }
            Message::ExitApp => {
                if self.active_archive_ops > 0 {
                    self.status_msg =
                        "Archive operation in progress — please wait before closing".to_owned();
                    return Task::none();
                }
                return iced::exit();
            }
            Message::KeyEvent {
                key,
                modified_key,
                modifiers,
                captured,
            } => {
                self.modifiers = modifiers;
                return self.handle_key(key, modified_key, modifiers, captured);
            }
        }
        Task::none()
    }

    fn handle_key(
        &mut self,
        key: Key,
        modified_key: Key,
        modifiers: Modifiers,
        captured: bool,
    ) -> Task<Message> {
        if let Some(modal) = &self.modal {
            if let Key::Named(Named::Escape) = key {
                return self.update(Message::ModalCancel);
            }
            if matches!(modal, Modal::ConfirmDelete { .. })
                && let Key::Named(Named::Enter) = key
            {
                return self.update(Message::ModalSubmit);
            }
            if matches!(modal, Modal::Properties { .. })
                && let Key::Named(Named::Enter) = key
            {
                return self.update(Message::ModalCancel);
            }
            return Task::none();
        }

        let cmd_mod = modifiers.command();
        let shift = modifiers.shift();
        let alt = modifiers.alt();

        let logical_char = |k: &Key| -> Option<char> {
            let Key::Character(s) = k else {
                return None;
            };
            let mut chars = s.chars();
            let ch = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            if ('\x01'..='\x1a').contains(&ch) {
                Some(((ch as u8) - 1 + b'a') as char)
            } else {
                Some(ch.to_ascii_lowercase())
            }
        };

        let is_char = |target: char| -> bool {
            let t = target.to_ascii_lowercase();
            logical_char(&key) == Some(t) || logical_char(&modified_key) == Some(t)
        };

        // Escape priority: context menu -> menu -> path edit -> filter -> selection
        if let Key::Named(Named::Escape) = key {
            if self.context_menu.is_some() {
                self.context_menu = None;
                return Task::none();
            }
            if self.open_menu.is_some() {
                self.open_menu = None;
                return Task::none();
            }
            if self.editing_path {
                return self.update(Message::CancelEditPath);
            }
            if !self.browser.filter().is_empty() {
                return self.update(Message::ClearFilter);
            }
            self.browser.clear_selection();
            return Task::none();
        }

        // Alt navigation & menu shortcuts
        if alt && !cmd_mod {
            match key {
                Key::Named(Named::ArrowLeft) => return self.update(Message::GoBack),
                Key::Named(Named::ArrowRight) => return self.update(Message::GoForward),
                Key::Named(Named::ArrowUp) => return self.update(Message::GoUp),
                Key::Named(Named::Enter) => return self.update(Message::OpenProperties(None)),
                _ => {
                    if is_char('f') {
                        return self.update(Message::ToggleMenu(MenuKind::File));
                    }
                    if is_char('e') {
                        return self.update(Message::ToggleMenu(MenuKind::Edit));
                    }
                    if is_char('v') {
                        return self.update(Message::ToggleMenu(MenuKind::View));
                    }
                }
            }
        }

        // Global Ctrl/Cmd shortcuts
        if cmd_mod && !alt {
            if !shift && is_char('l') {
                return self.update(Message::StartEditPath);
            }
            if !shift && is_char('f') {
                return self.update(Message::FocusFilter);
            }
            if !shift && is_char('q') {
                return self.update(Message::ExitApp);
            }
            if !shift && is_char('h') {
                return self.update(Message::ToggleHidden);
            }
            if !shift && is_char('t') {
                return self.update(Message::OpenTerminal);
            }
            if shift && is_char('n') {
                return self.update(Message::OpenNewFolderModal);
            }
            if shift && is_char('c') {
                return self.update(Message::CopyPath);
            }
        }

        if let Key::Named(Named::F5) = key {
            return self.update(Message::Refresh);
        }

        if captured || self.editing_path {
            return Task::none();
        }

        // List-level Ctrl shortcuts
        if cmd_mod && !alt {
            if is_char('a') {
                return self.update(Message::SelectAll);
            }
            if is_char('c') {
                return self.update(Message::CopySelected);
            }
            if is_char('x') {
                return self.update(Message::CutSelected);
            }
            if is_char('v') {
                return self.update(Message::Paste);
            }
        }

        if !cmd_mod && !alt {
            match key {
                Key::Named(Named::ArrowDown) => {
                    self.open_menu = None;
                    self.context_menu = None;
                    self.browser.move_cursor(1, shift);
                    return self.scroll_cursor_into_view();
                }
                Key::Named(Named::ArrowUp) => {
                    self.open_menu = None;
                    self.context_menu = None;
                    self.browser.move_cursor(-1, shift);
                    return self.scroll_cursor_into_view();
                }
                Key::Named(Named::PageDown) => {
                    self.open_menu = None;
                    self.context_menu = None;
                    self.browser.move_cursor(15, shift);
                    return self.scroll_cursor_into_view();
                }
                Key::Named(Named::PageUp) => {
                    self.open_menu = None;
                    self.context_menu = None;
                    self.browser.move_cursor(-15, shift);
                    return self.scroll_cursor_into_view();
                }
                Key::Named(Named::Home) => {
                    self.open_menu = None;
                    self.context_menu = None;
                    if !self.browser.entries().is_empty() {
                        if shift {
                            self.browser.extend_select(0);
                        } else {
                            self.browser.select_only(0);
                        }
                        return self.scroll_cursor_into_view();
                    }
                }
                Key::Named(Named::End) => {
                    self.open_menu = None;
                    self.context_menu = None;
                    if !self.browser.entries().is_empty() {
                        let last = self.browser.entries().len() - 1;
                        if shift {
                            self.browser.extend_select(last);
                        } else {
                            self.browser.select_only(last);
                        }
                        return self.scroll_cursor_into_view();
                    }
                }
                Key::Named(Named::Enter) => return self.update(Message::ActivateFocused),
                Key::Named(Named::Backspace) => return self.update(Message::GoUp),
                Key::Named(Named::F2) => return self.update(Message::OpenRenameModal),
                Key::Named(Named::Delete) => {
                    return self.update(Message::RequestDelete { permanent: shift });
                }
                _ => {}
            }
        }

        Task::none()
    }

    fn subscription(&self) -> Subscription<Message> {
        let events = event::listen_with(|evt, status, _id| match evt {
            Event::Keyboard(keyboard::Event::KeyPressed {
                key,
                modified_key,
                modifiers,
                ..
            }) => Some(Message::KeyEvent {
                key,
                modified_key,
                modifiers,
                captured: status == event::Status::Captured,
            }),
            Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => {
                Some(Message::ModifiersChanged(mods))
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                Some(Message::CursorMoved(position))
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Back)) => Some(Message::GoBack),
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Forward)) => {
                Some(Message::GoForward)
            }
            Event::Window(window::Event::Resized(size)) => Some(Message::WindowResized(size)),
            _ => None,
        });
        let close = window::close_requests().map(|_| Message::ExitApp);
        let watch = time::every(Duration::from_millis(1500)).map(|_| Message::WatchTick);
        Subscription::batch([events, close, watch])
    }

    fn menu_bar_button(&self, label: &'static str, kind: MenuKind) -> Element<'_, Message> {
        let active = self.open_menu == Some(kind);
        let btn = button(text(label).size(12))
            .padding([3, 10])
            .style(move |_theme, status| {
                let bg = if active {
                    BG_HOVER
                } else {
                    match status {
                        button::Status::Hovered | button::Status::Pressed => BG_HOVER,
                        _ => Color::TRANSPARENT,
                    }
                };
                button::Style {
                    background: Some(Background::Color(bg)),
                    text_color: FG_TEXT,
                    border: Border::default(),
                    ..button::Style::default()
                }
            })
            .on_press(Message::ToggleMenu(kind));

        mouse_area(btn).on_enter(Message::HoverMenu(kind)).into()
    }

    fn menu_dropdown(&self, kind: MenuKind) -> Element<'_, Message> {
        let (left_offset, items): (f32, Vec<Element<'_, Message>>) = match kind {
            MenuKind::File => (
                4.0,
                vec![
                    menu_item("New Folder...", "Ctrl+Shift+N", Message::OpenNewFolderModal),
                    menu_divider(),
                    menu_item("Open in Terminal", "Ctrl+T", Message::OpenTerminal),
                    menu_item(
                        "Open in System Explorer",
                        "",
                        Message::RevealInExplorer(None),
                    ),
                    menu_item("Properties", "Alt+Enter", Message::OpenProperties(None)),
                    menu_item("Refresh", "F5", Message::Refresh),
                    menu_divider(),
                    menu_item("Exit", "Ctrl+Q", Message::ExitApp),
                ],
            ),
            MenuKind::Edit => (
                44.0,
                vec![
                    menu_item("Copy", "Ctrl+C", Message::CopySelected),
                    menu_item("Cut", "Ctrl+X", Message::CutSelected),
                    menu_item("Paste", "Ctrl+V", Message::Paste),
                    menu_item("Copy Path", "Ctrl+Shift+C", Message::CopyPath),
                    menu_divider(),
                    menu_item("Rename...", "F2", Message::OpenRenameModal),
                    menu_item("Select All", "Ctrl+A", Message::SelectAll),
                    menu_divider(),
                    menu_item(
                        "Move to Trash",
                        "Del",
                        Message::RequestDelete { permanent: false },
                    ),
                    menu_item(
                        "Delete Permanently",
                        "Shift+Del",
                        Message::RequestDelete { permanent: true },
                    ),
                ],
            ),
            MenuKind::View => (
                86.0,
                vec![
                    menu_item(
                        if self.browser.show_hidden() {
                            "[x] Show Hidden Files"
                        } else {
                            "[ ] Show Hidden Files"
                        },
                        "Ctrl+H",
                        Message::ToggleHidden,
                    ),
                    menu_item("Filter...", "Ctrl+F", Message::FocusFilter),
                    menu_item("Edit Path", "Ctrl+L", Message::StartEditPath),
                    menu_divider(),
                    menu_item("Sort by Name", "", Message::SetSort(SortKey::Name)),
                    menu_item("Sort by Type", "", Message::SetSort(SortKey::Type)),
                    menu_item("Sort by Size", "", Message::SetSort(SortKey::Size)),
                    menu_item("Sort by Modified", "", Message::SetSort(SortKey::Modified)),
                ],
            ),
        };

        let panel = container(column(items).spacing(1))
            .width(Length::Fixed(230.0))
            .padding(Padding::from([4, 4]))
            .style(|_theme| container::Style {
                background: Some(Background::Color(BG_MENU)),
                border: Border {
                    color: BORDER_MENU,
                    width: 1.0,
                    radius: 3.0.into(),
                },
                ..container::Style::default()
            });

        let backdrop = mouse_area(
            container(horizontal_space())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::CloseMenu);

        let positioned = container(opaque(panel))
            .padding(Padding {
                top: 0.0,
                right: 0.0,
                bottom: 0.0,
                left: left_offset,
            })
            .width(Length::Fill)
            .height(Length::Fill);

        stack![backdrop, positioned].into()
    }

    fn view(&self) -> Element<'_, Message> {
        let menu_bar = container(
            row![
                self.menu_bar_button("File", MenuKind::File),
                self.menu_bar_button("Edit", MenuKind::Edit),
                self.menu_bar_button("View", MenuKind::View),
                horizontal_space(),
                text(&self.status_msg).size(11).color(FG_MUTED),
            ]
            .spacing(2)
            .padding([2, 6]),
        )
        .width(Length::Fill)
        .style(|_theme| container::Style {
            background: Some(Background::Color(BG_CHROME)),
            ..container::Style::default()
        });

        // Navigation + breadcrumbs / path input + filter bar
        let back_btn = nav_button("←", self.browser.can_go_back(), Message::GoBack);
        let fwd_btn = nav_button("→", self.browser.can_go_forward(), Message::GoForward);
        let up_btn = nav_button("↑", true, Message::GoUp);
        let refresh_btn = nav_button("Refresh", true, Message::Refresh);

        let address_widget: Element<'_, Message> = if self.editing_path {
            text_input("Path...", &self.path_input)
                .id(self.path_input_id.clone())
                .on_input(Message::PathInputChanged)
                .on_submit(Message::SubmitPath)
                .padding([3, 6])
                .size(12)
                .width(Length::Fill)
                .into()
        } else {
            let mut crumb_row = row![].spacing(2);
            let crumbs = self.browser.breadcrumbs();
            for (i, (label, path)) in crumbs.into_iter().enumerate() {
                if i > 0 {
                    crumb_row = crumb_row.push(text("›").size(12).color(FG_MUTED));
                }
                crumb_row = crumb_row.push(
                    button(text(label).size(12).color(FG_TEXT))
                        .padding([2, 6])
                        .style(|_theme, status| {
                            let bg = match status {
                                button::Status::Hovered | button::Status::Pressed => BG_HOVER,
                                _ => Color::TRANSPARENT,
                            };
                            button::Style {
                                background: Some(Background::Color(bg)),
                                text_color: FG_TEXT,
                                border: Border {
                                    radius: 2.0.into(),
                                    ..Border::default()
                                },
                                ..button::Style::default()
                            }
                        })
                        .on_press(Message::Navigate(path)),
                );
            }
            let bar = container(row![crumb_row, horizontal_space()].width(Length::Fill))
                .padding([1, 4])
                .width(Length::Fill)
                .style(|_theme| container::Style {
                    background: Some(Background::Color(BG_MAIN)),
                    border: Border {
                        color: BORDER_SUBTLE,
                        width: 1.0,
                        radius: 2.0.into(),
                    },
                    ..container::Style::default()
                });
            mouse_area(bar).on_press(Message::StartEditPath).into()
        };

        let filter_box = text_input("Filter...", self.browser.filter())
            .id(self.filter_input_id.clone())
            .on_input(Message::FilterChanged)
            .padding([3, 6])
            .size(12)
            .width(Length::Fixed(180.0));

        let nav_bar = container(
            row![
                back_btn,
                fwd_btn,
                up_btn,
                refresh_btn,
                address_widget,
                filter_box,
            ]
            .spacing(4)
            .padding([4, 8]),
        )
        .width(Length::Fill)
        .style(|_theme| container::Style {
            background: Some(Background::Color(BG_CHROME)),
            ..container::Style::default()
        });

        // Sidebar: Quick Access + Drives
        let is_cur_pinned = self.config.is_pinned(self.browser.current_dir());
        let pin_btn = button(
            text(if is_cur_pinned { "Unpin" } else { "+ Pin" })
                .size(10)
                .color(FG_MUTED),
        )
        .padding([2, 6])
        .style(|_theme, status| {
            let bg = match status {
                button::Status::Hovered | button::Status::Pressed => BG_HOVER,
                _ => Color::TRANSPARENT,
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: FG_MUTED,
                border: Border {
                    radius: 2.0.into(),
                    ..Border::default()
                },
                ..button::Style::default()
            }
        })
        .on_press(Message::TogglePinCurrent);

        let mut sidebar_items: Vec<Element<'_, Message>> = Vec::new();
        sidebar_items.push(
            container(
                row![
                    text("PLACES").size(10).color(FG_MUTED),
                    horizontal_space(),
                    pin_btn,
                ]
                .align_y(iced::Alignment::Center),
            )
            .padding([6, 8])
            .into(),
        );
        let mut added_drives_hdr = false;
        for place in &self.places {
            if place.is_drive && !added_drives_hdr {
                added_drives_hdr = true;
                sidebar_items.push(container(horizontal_rule(1)).padding([4, 8]).into());
                sidebar_items.push(
                    container(text("DRIVES").size(10).color(FG_MUTED))
                        .padding([4, 10])
                        .into(),
                );
            }
            let active = self.browser.current_dir() == place.path.as_path();
            sidebar_items.push(
                button(text(&place.label).size(12).color(FG_TEXT))
                    .width(Length::Fill)
                    .padding([4, 10])
                    .style(move |_theme, status| {
                        let bg = if active {
                            BG_SELECTED
                        } else {
                            match status {
                                button::Status::Hovered | button::Status::Pressed => BG_HOVER,
                                _ => Color::TRANSPARENT,
                            }
                        };
                        button::Style {
                            background: Some(Background::Color(bg)),
                            text_color: FG_TEXT,
                            border: Border {
                                radius: 2.0.into(),
                                ..Border::default()
                            },
                            ..button::Style::default()
                        }
                    })
                    .on_press(Message::Navigate(place.path.clone()))
                    .into(),
            );
        }

        let sidebar = container(scrollable(column(sidebar_items).spacing(1).padding([2, 4])))
            .width(Length::Fixed(175.0))
            .height(Length::Fill)
            .style(|_theme| container::Style {
                background: Some(Background::Color(BG_SIDEBAR)),
                ..container::Style::default()
            });

        // Column header bar
        let sort_arrow = |k: SortKey| -> &'static str {
            if self.browser.sort_key() == k {
                match self.browser.sort_order() {
                    SortOrder::Asc => " ↑",
                    SortOrder::Desc => " ↓",
                }
            } else {
                ""
            }
        };

        let header_bar = container(
            row![
                col_header(
                    format!("Name{}", sort_arrow(SortKey::Name)),
                    Length::FillPortion(5),
                    SortKey::Name,
                ),
                col_header(
                    format!("Modified{}", sort_arrow(SortKey::Modified)),
                    Length::FillPortion(3),
                    SortKey::Modified,
                ),
                col_header(
                    format!("Type{}", sort_arrow(SortKey::Type)),
                    Length::FillPortion(2),
                    SortKey::Type,
                ),
                col_header(
                    format!("Size{}", sort_arrow(SortKey::Size)),
                    Length::FillPortion(2),
                    SortKey::Size,
                ),
            ]
            .padding([3, 8]),
        )
        .width(Length::Fill)
        .style(|_theme| container::Style {
            background: Some(Background::Color(BG_CHROME)),
            ..container::Style::default()
        });

        // File rows
        let cut_set: Option<&[PathBuf]> = self
            .browser
            .clipboard()
            .filter(|c| c.op == ClipboardOp::Cut)
            .map(|c| c.paths.as_slice());

        let mut list_rows: Vec<Element<'_, Message>> =
            Vec::with_capacity(self.browser.entries().len());
        for (idx, entry) in self.browser.entries().iter().enumerate() {
            let is_sel = self.browser.selected().contains(&entry.path);
            let is_cut = cut_set.is_some_and(|paths| paths.contains(&entry.path));
            let badge = if entry.is_dir() { ">" } else { "-" };
            let badge_color = if entry.is_dir() { FG_FOLDER } else { FG_MUTED };
            let name_color = if is_cut || entry.is_hidden {
                FG_MUTED
            } else {
                FG_TEXT
            };
            let size_str = if entry.is_dir() {
                String::new()
            } else {
                format_bytes(entry.size)
            };

            let leading: Element<'_, Message> =
                if let Some(Some(handle)) = self.icon_cache.get(entry.icon_key()) {
                    iced_image::Image::new(handle.clone())
                        .width(Length::Fixed(16.0))
                        .height(Length::Fixed(16.0))
                        .into()
                } else {
                    text(badge)
                        .size(12)
                        .color(badge_color)
                        .width(Length::Fixed(16.0))
                        .into()
                };

            let row_content = row![
                row![leading, text(&entry.name).size(12).color(name_color),]
                    .spacing(6)
                    .align_y(Alignment::Center)
                    .width(Length::FillPortion(5)),
                text(entry.modified_label())
                    .size(11)
                    .color(FG_MUTED)
                    .width(Length::FillPortion(3)),
                text(entry.type_label())
                    .size(11)
                    .color(FG_MUTED)
                    .width(Length::FillPortion(2)),
                text(size_str)
                    .size(11)
                    .color(FG_MUTED)
                    .width(Length::FillPortion(2)),
            ]
            .align_y(Alignment::Center)
            .padding([3, 8])
            .width(Length::Fill);

            let row_btn = button(row_content)
                .width(Length::Fill)
                .padding(0)
                .style(move |_theme, status| {
                    let bg = if is_sel {
                        BG_SELECTED
                    } else {
                        match status {
                            button::Status::Hovered | button::Status::Pressed => BG_HOVER,
                            _ => {
                                if idx.is_multiple_of(2) {
                                    BG_MAIN
                                } else {
                                    Color::from_rgb(0.128, 0.132, 0.145)
                                }
                            }
                        }
                    };
                    button::Style {
                        background: Some(Background::Color(bg)),
                        text_color: FG_TEXT,
                        border: Border::default(),
                        ..button::Style::default()
                    }
                })
                .on_press(Message::ClickRow(idx));

            list_rows.push(
                mouse_area(row_btn)
                    .on_right_press(Message::OpenRowContextMenu(idx))
                    .into(),
            );
        }

        let file_pane_inner: Element<'_, Message> = if list_rows.is_empty() {
            let empty_msg = if self.browser.filter().is_empty() {
                "Folder is empty"
            } else {
                "No matching items"
            };
            container(center(text(empty_msg).size(13).color(FG_MUTED)))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_theme| container::Style {
                    background: Some(Background::Color(BG_MAIN)),
                    ..container::Style::default()
                })
                .into()
        } else {
            container(scrollable(column(list_rows).spacing(0)).id(self.list_scroll_id.clone()))
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_theme| container::Style {
                    background: Some(Background::Color(BG_MAIN)),
                    ..container::Style::default()
                })
                .into()
        };

        let file_pane_body: Element<'_, Message> = mouse_area(file_pane_inner)
            .on_right_press(Message::OpenBgContextMenu)
            .into();

        let main_pane = column![header_bar, horizontal_rule(1), file_pane_body]
            .width(Length::Fill)
            .height(Length::Fill);

        let split_body = row![sidebar, vertical_rule(1), main_pane]
            .width(Length::Fill)
            .height(Length::Fill);

        let below_menu = column![nav_bar, horizontal_rule(1), split_body]
            .width(Length::Fill)
            .height(Length::Fill);

        let body: Element<'_, Message> = if let Some(kind) = self.open_menu {
            stack![below_menu, self.menu_dropdown(kind)].into()
        } else {
            below_menu.into()
        };

        // Status bar
        let total = self.browser.entries().len();
        let sel_count = self.browser.selected().len();
        let sel_bytes: u64 = self
            .browser
            .entries()
            .iter()
            .filter(|e| !e.is_dir() && self.browser.selected().contains(&e.path))
            .map(|e| e.size)
            .sum();

        let left_status = if sel_count > 0 {
            format!(
                "{total} items   |   {sel_count} selected ({})",
                format_bytes(sel_bytes)
            )
        } else {
            format!("{total} items")
        };

        let right_status = match self.browser.clipboard() {
            Some(c) => {
                let verb = match c.op {
                    ClipboardOp::Copy => "copied",
                    ClipboardOp::Cut => "cut",
                };
                format!("Clipboard: {} {verb}", c.paths.len())
            }
            None => String::new(),
        };

        let status_bar = container(
            row![
                text(left_status).size(11).color(FG_MUTED),
                horizontal_space(),
                text(right_status).size(11).color(FG_MUTED),
            ]
            .padding([3, 10]),
        )
        .width(Length::Fill)
        .style(|_theme| container::Style {
            background: Some(Background::Color(BG_CHROME)),
            ..container::Style::default()
        });

        let base = column![
            menu_bar,
            horizontal_rule(1),
            body,
            horizontal_rule(1),
            status_bar
        ]
        .width(Length::Fill)
        .height(Length::Fill);

        if let Some(modal) = &self.modal {
            stack![base, self.modal_overlay(modal)].into()
        } else if let Some(ctx) = self.context_menu {
            stack![base, self.context_menu_overlay(ctx)].into()
        } else {
            base.into()
        }
    }

    fn context_menu_overlay(&self, ctx: ContextMenu) -> Element<'_, Message> {
        let has_clip = self.browser.clipboard().is_some();
        let is_cur_pinned = self.config.is_pinned(self.browser.current_dir());
        let menu_w = 215.0_f32;

        let mut divider_count = 0usize;
        let items: Vec<Element<'_, Message>> = match ctx.kind {
            ContextMenuKind::Item => {
                let mut v = vec![
                    menu_item("Open", "Enter", Message::ActivateFocused),
                    menu_item("Rename", "F2", Message::OpenRenameModal),
                    menu_divider(),
                    menu_item("Copy", "Ctrl+C", Message::CopySelected),
                    menu_item("Cut", "Ctrl+X", Message::CutSelected),
                ];
                divider_count += 1;
                if has_clip {
                    v.push(menu_item("Paste", "Ctrl+V", Message::Paste));
                }
                v.push(menu_item("Copy Path", "Ctrl+Shift+C", Message::CopyPath));
                let selected = self.browser.selected_paths();
                if !selected.is_empty() {
                    v.push(menu_divider());
                    divider_count += 1;
                    if selected.len() == 1
                        && self
                            .browser
                            .entries()
                            .iter()
                            .find(|e| e.path == selected[0])
                            .is_some_and(|e| e.kind == EntryKind::File)
                        && selected[0]
                            .extension()
                            .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
                    {
                        let stem = selected[0]
                            .file_stem()
                            .map(|s| s.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "folder".to_owned());
                        v.push(menu_item(
                            format!("Extract to '{stem}'"),
                            "",
                            Message::ExtractZip(selected[0].clone()),
                        ));
                    }
                    v.push(menu_item("Compress to .zip", "", Message::CompressSelected));
                }
                v.push(menu_divider());
                divider_count += 1;
                v.push(menu_item(
                    "Move to Trash",
                    "Del",
                    Message::RequestDelete { permanent: false },
                ));
                v.push(menu_item(
                    "Delete Permanently",
                    "Shift+Del",
                    Message::RequestDelete { permanent: true },
                ));
                v.push(menu_divider());
                divider_count += 1;
                v.push(menu_item(
                    "Reveal in Explorer",
                    "",
                    Message::RevealInExplorer(None),
                ));
                v.push(menu_item(
                    "Properties",
                    "Alt+Enter",
                    Message::OpenProperties(None),
                ));
                v
            }
            ContextMenuKind::Background => {
                let mut v = vec![menu_item(
                    "New Folder",
                    "Ctrl+Shift+N",
                    Message::OpenNewFolderModal,
                )];
                if has_clip {
                    v.push(menu_item("Paste", "Ctrl+V", Message::Paste));
                }
                v.push(menu_divider());
                divider_count += 1;
                v.push(menu_item("Refresh", "F5", Message::Refresh));
                v.push(menu_item("Open Terminal Here", "", Message::OpenTerminal));
                v.push(menu_item(
                    if is_cur_pinned {
                        "Unpin Current Folder"
                    } else {
                        "Pin Current Folder"
                    },
                    "",
                    Message::TogglePinCurrent,
                ));
                v.push(menu_item(
                    "Reveal in Explorer",
                    "",
                    Message::RevealInExplorer(Some(self.browser.current_dir().to_path_buf())),
                ));
                v.push(menu_item(
                    "Properties",
                    "Alt+Enter",
                    Message::OpenProperties(Some(self.browser.current_dir().to_path_buf())),
                ));
                v
            }
        };
        let row_count = items.len().saturating_sub(divider_count);
        let est_h = (row_count as f32) * 26.0 + (divider_count as f32) * 7.0 + 12.0;
        let x = ctx
            .pos
            .x
            .min((self.window_size.width - menu_w - 8.0).max(4.0))
            .max(4.0);
        let y = ctx
            .pos
            .y
            .min((self.window_size.height - est_h - 8.0).max(4.0))
            .max(4.0);

        let panel = container(column(items).spacing(1).padding(4))
            .width(Length::Fixed(menu_w))
            .style(|_theme| container::Style {
                background: Some(Background::Color(BG_MENU)),
                border: Border {
                    color: BORDER_MENU,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..container::Style::default()
            });

        let backdrop = mouse_area(
            container(horizontal_space())
                .width(Length::Fill)
                .height(Length::Fill),
        )
        .on_press(Message::CloseContextMenu)
        .on_right_press(Message::CloseContextMenu);

        let positioned = container(opaque(panel))
            .padding(Padding {
                top: y,
                left: x,
                right: 0.0,
                bottom: 0.0,
            })
            .width(Length::Fill)
            .height(Length::Fill);

        stack![backdrop, positioned].into()
    }

    fn modal_overlay<'a>(&'a self, modal: &'a Modal) -> Element<'a, Message> {
        let dialog_content: Element<'a, Message> = match modal {
            Modal::NewFolder { input } => column![
                text("New Folder").size(15).color(FG_TEXT),
                text_input("Folder name", input)
                    .id(self.modal_input_id.clone())
                    .on_input(Message::ModalInputChanged)
                    .on_submit(Message::ModalSubmit)
                    .padding([5, 8])
                    .size(13),
                row![
                    horizontal_space(),
                    action_button("Create", BG_SELECTED, Message::ModalSubmit),
                    action_button("Cancel", BG_CHROME, Message::ModalCancel),
                ]
                .spacing(6),
            ]
            .spacing(12)
            .padding(18)
            .into(),
            Modal::Rename { input, .. } => column![
                text("Rename").size(15).color(FG_TEXT),
                text_input("New name", input)
                    .id(self.modal_input_id.clone())
                    .on_input(Message::ModalInputChanged)
                    .on_submit(Message::ModalSubmit)
                    .padding([5, 8])
                    .size(13),
                row![
                    horizontal_space(),
                    action_button("Rename", BG_SELECTED, Message::ModalSubmit),
                    action_button("Cancel", BG_CHROME, Message::ModalCancel),
                ]
                .spacing(6),
            ]
            .spacing(12)
            .padding(18)
            .into(),
            Modal::ConfirmDelete { paths, permanent } => {
                let title = if *permanent {
                    "Delete Permanently"
                } else {
                    "Move to Trash"
                };
                let msg = if paths.len() == 1 {
                    let name = paths[0]
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| paths[0].display().to_string());
                    if *permanent {
                        format!("Permanently delete '{name}'? This cannot be undone.")
                    } else {
                        format!("Move '{name}' to the Recycle Bin / Trash?")
                    }
                } else if *permanent {
                    format!(
                        "Permanently delete {} items? This cannot be undone.",
                        paths.len()
                    )
                } else {
                    format!("Move {} items to the Recycle Bin / Trash?", paths.len())
                };
                let confirm_color = if *permanent { BG_DANGER } else { BG_SELECTED };
                let confirm_label = if *permanent {
                    "Delete"
                } else {
                    "Move to Trash"
                };
                column![
                    text(title).size(15).color(FG_TEXT),
                    text(msg).size(13).color(FG_MUTED),
                    row![
                        horizontal_space(),
                        action_button(confirm_label, confirm_color, Message::ModalSubmit),
                        action_button("Cancel", BG_CHROME, Message::ModalCancel),
                    ]
                    .spacing(6),
                ]
                .spacing(14)
                .padding(18)
                .into()
            }
            Modal::Properties { props, hashes } => {
                let plus = if props.truncated { "+" } else { "" };
                let size_str = format!(
                    "{}{plus} ({}{plus} bytes)",
                    format_bytes(props.size_bytes),
                    format_commas(props.size_bytes),
                );
                let mut rows: Vec<Element<'a, Message>> = vec![
                    text(format!("Properties — {}", props.name))
                        .size(15)
                        .color(FG_TEXT)
                        .into(),
                    horizontal_rule(1).into(),
                    prop_row("Type", props.kind_label.clone()),
                    prop_row("Path", props.path.display().to_string()),
                    prop_row("Size", size_str),
                ];
                if let Some((files, folders)) = props.dir_counts {
                    rows.push(prop_row(
                        "Contents",
                        format!(
                            "{}{plus} file(s), {}{plus} folder(s)",
                            format_commas(files as u64),
                            format_commas(folders as u64),
                        ),
                    ));
                }
                let modified_str = props
                    .modified_secs
                    .map(format_modified_time)
                    .unwrap_or_else(|| "—".to_owned());
                let created_str = props
                    .created_secs
                    .map(format_modified_time)
                    .unwrap_or_else(|| "—".to_owned());
                rows.push(prop_row("Modified", modified_str));
                rows.push(prop_row("Created", created_str));

                let mut attrs = Vec::new();
                if props.readonly {
                    attrs.push("Read-only");
                }
                if props.hidden {
                    attrs.push("Hidden");
                }
                let attr_str = if attrs.is_empty() {
                    "Normal".to_owned()
                } else {
                    attrs.join(", ")
                };
                rows.push(prop_row("Attributes", attr_str));

                if props.is_file {
                    rows.push(horizontal_rule(1).into());
                    let mut hash_btns = row![
                        text("Checksums")
                            .size(12)
                            .color(FG_MUTED)
                            .width(Length::Fixed(80.0)),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center);
                    for algo in HashAlgo::ALL {
                        let computing = matches!(hashes.get(&algo), Some(HashState::Computing));
                        let label = if computing {
                            format!("{}...", algo.label())
                        } else {
                            algo.label().to_owned()
                        };
                        hash_btns = hash_btns.push(
                            button(text(label).size(11).color(FG_TEXT))
                                .padding([3, 10])
                                .style(|_theme, status| {
                                    let bg = match status {
                                        button::Status::Hovered | button::Status::Pressed => {
                                            BG_HOVER
                                        }
                                        _ => BG_CHROME,
                                    };
                                    button::Style {
                                        background: Some(Background::Color(bg)),
                                        text_color: FG_TEXT,
                                        border: Border {
                                            color: BORDER_SUBTLE,
                                            width: 1.0,
                                            radius: 2.0.into(),
                                        },
                                        ..button::Style::default()
                                    }
                                })
                                .on_press(Message::ComputeHash(algo)),
                        );
                    }
                    rows.push(hash_btns.into());

                    for algo in HashAlgo::ALL {
                        if let Some(state) = hashes.get(&algo) {
                            let val_row: Element<'a, Message> = match state {
                                HashState::Computing => row![
                                    text(algo.label())
                                        .size(11)
                                        .color(FG_MUTED)
                                        .width(Length::Fixed(80.0)),
                                    text("Computing...").size(11).color(FG_MUTED),
                                ]
                                .spacing(8)
                                .align_y(Alignment::Center)
                                .into(),
                                HashState::Ready(hex) => row![
                                    text(algo.label())
                                        .size(11)
                                        .color(FG_MUTED)
                                        .width(Length::Fixed(80.0)),
                                    text(hex.as_str())
                                        .size(11)
                                        .font(Font::MONOSPACE)
                                        .color(FG_TEXT)
                                        .width(Length::Fill),
                                    action_button(
                                        "Copy",
                                        BG_CHROME,
                                        Message::CopyText {
                                            label: algo.label(),
                                            value: hex.clone(),
                                        },
                                    ),
                                ]
                                .spacing(8)
                                .align_y(Alignment::Center)
                                .into(),
                                HashState::Error(err) => row![
                                    text(algo.label())
                                        .size(11)
                                        .color(FG_MUTED)
                                        .width(Length::Fixed(80.0)),
                                    text(format!("Error: {err}"))
                                        .size(11)
                                        .color(Color::from_rgb(0.95, 0.45, 0.45)),
                                ]
                                .spacing(8)
                                .align_y(Alignment::Center)
                                .into(),
                            };
                            rows.push(val_row);
                        }
                    }
                }

                rows.push(horizontal_rule(1).into());
                rows.push(
                    row![
                        horizontal_space(),
                        action_button(
                            "Copy Path",
                            BG_CHROME,
                            Message::CopyText {
                                label: "path",
                                value: props.path.display().to_string(),
                            },
                        ),
                        action_button("Close", BG_SELECTED, Message::ModalCancel),
                    ]
                    .spacing(6)
                    .into(),
                );
                column(rows).spacing(8).padding(18).into()
            }
        };

        let card_width = if matches!(modal, Modal::Properties { .. }) {
            580.0
        } else {
            380.0
        };
        let card = container(dialog_content)
            .width(Length::Fixed(card_width))
            .style(|_theme| container::Style {
                background: Some(Background::Color(BG_MENU)),
                border: Border {
                    color: BORDER_MENU,
                    width: 1.0,
                    radius: 4.0.into(),
                },
                ..container::Style::default()
            });

        let backdrop = mouse_area(
            container(horizontal_space())
                .width(Length::Fill)
                .height(Length::Fill)
                .style(|_theme| container::Style {
                    background: Some(Background::Color(Color {
                        a: 0.55,
                        ..Color::BLACK
                    })),
                    ..container::Style::default()
                }),
        )
        .on_press(Message::ModalCancel);

        opaque(stack![backdrop, center(opaque(card))])
    }
}

fn nav_button<'a>(label: &'a str, enabled: bool, msg: Message) -> Element<'a, Message> {
    let mut b = button(text(label).size(13).color(if enabled {
        FG_TEXT
    } else {
        Color::from_rgb(0.38, 0.40, 0.44)
    }))
    .padding([2, 8])
    .style(|_theme, status| {
        let bg = match status {
            button::Status::Hovered | button::Status::Pressed => BG_HOVER,
            _ => BG_CHROME,
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: FG_TEXT,
            border: Border {
                color: BORDER_SUBTLE,
                width: 1.0,
                radius: 2.0.into(),
            },
            ..button::Style::default()
        }
    });
    if enabled {
        b = b.on_press(msg);
    }
    b.into()
}

fn col_header<'a>(label: String, width: Length, key: SortKey) -> Element<'a, Message> {
    button(text(label).size(11).color(FG_MUTED))
        .width(width)
        .padding([2, 4])
        .style(|_theme, status| {
            let bg = match status {
                button::Status::Hovered | button::Status::Pressed => BG_HOVER,
                _ => Color::TRANSPARENT,
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: FG_MUTED,
                border: Border::default(),
                ..button::Style::default()
            }
        })
        .on_press(Message::SetSort(key))
        .into()
}

fn menu_item<'a>(
    label: impl Into<String>,
    shortcut: &'a str,
    msg: Message,
) -> Element<'a, Message> {
    button(
        row![
            text(label.into()).size(12).color(FG_TEXT),
            horizontal_space(),
            text(shortcut).size(11).color(FG_MUTED),
        ]
        .width(Length::Fill),
    )
    .width(Length::Fill)
    .padding([4, 10])
    .style(|_theme, status| {
        let bg = match status {
            button::Status::Hovered | button::Status::Pressed => BG_HOVER,
            _ => Color::TRANSPARENT,
        };
        button::Style {
            background: Some(Background::Color(bg)),
            text_color: FG_TEXT,
            border: Border {
                radius: 2.0.into(),
                ..Border::default()
            },
            ..button::Style::default()
        }
    })
    .on_press(msg)
    .into()
}

fn menu_divider<'a>() -> Element<'a, Message> {
    container(horizontal_rule(1)).padding([3, 6]).into()
}

fn action_button<'a>(label: &'a str, bg_color: Color, msg: Message) -> Element<'a, Message> {
    button(text(label).size(12).color(FG_TEXT))
        .padding([4, 12])
        .style(move |_theme, status| {
            let bg = match status {
                button::Status::Hovered | button::Status::Pressed => BG_HOVER,
                _ => bg_color,
            };
            button::Style {
                background: Some(Background::Color(bg)),
                text_color: FG_TEXT,
                border: Border {
                    color: BORDER_SUBTLE,
                    width: 1.0,
                    radius: 2.0.into(),
                },
                ..button::Style::default()
            }
        })
        .on_press(msg)
        .into()
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

fn format_commas(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn prop_row<'a>(label: &'a str, value: String) -> Element<'a, Message> {
    row![
        text(label)
            .size(12)
            .color(FG_MUTED)
            .width(Length::Fixed(80.0)),
        text(value).size(12).color(FG_TEXT).width(Length::Fill),
    ]
    .spacing(8)
    .align_y(Alignment::Start)
    .into()
}

/// Launch the cross-platform `iced` GUI frontend.
pub fn run(browser: Browser) -> iced::Result {
    let initial = GuiApp::new(browser);
    let icon = window::icon::from_rgba(ICON_RGBA_64.to_vec(), 64, 64).ok();
    iced::application(GuiApp::title, GuiApp::update, GuiApp::view)
        .subscription(GuiApp::subscription)
        .theme(|_| Theme::Dark)
        .window(window::Settings {
            icon,
            exit_on_close_request: false,
            ..window::Settings::default()
        })
        .run_with(move || {
            let mut app = initial;
            let task = app.request_missing_icons();
            (app, task)
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn test_app(dir: &std::path::Path) -> GuiApp {
        let mut app = GuiApp::new(Browser::open(dir).unwrap());
        app.clipboard = LazyClipboard::Disabled;
        app
    }

    #[test]
    fn menu_toggle_escape_and_mkdir_modal_work() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("a.txt"), "hi").unwrap();
        let mut app = test_app(dir.path());

        // Alt+F opens File menu, Esc closes it
        let _ = app.update(Message::KeyEvent {
            key: Key::Character("f".into()),
            modified_key: Key::Character("f".into()),
            modifiers: Modifiers::ALT,
            captured: false,
        });
        assert_eq!(app.open_menu, Some(MenuKind::File));

        let _ = app.update(Message::KeyEvent {
            key: Key::Named(Named::Escape),
            modified_key: Key::Named(Named::Escape),
            modifiers: Modifiers::empty(),
            captured: false,
        });
        assert_eq!(app.open_menu, None);

        // New folder modal creates folder cleanly
        let _ = app.update(Message::OpenNewFolderModal);
        let _ = app.update(Message::ModalInputChanged("photos".to_owned()));
        let _ = app.update(Message::ModalSubmit);
        assert!(dir.path().join("photos").is_dir());
    }

    #[test]
    fn confirm_delete_uses_captured_paths_and_submit_path_resolves_relative() {
        let dir = TempDir::new().unwrap();
        let keep = dir.path().join("keep.txt");
        let drop_me = dir.path().join("drop.txt");
        let sub = dir.path().join("sub");
        fs::write(&keep, "keep").unwrap();
        fs::write(&drop_me, "drop").unwrap();
        fs::create_dir(&sub).unwrap();

        let mut app = test_app(dir.path());
        let drop_idx = app
            .browser
            .entries()
            .iter()
            .position(|e| e.name == "drop.txt")
            .unwrap();
        app.browser.select_only(drop_idx);
        let _ = app.update(Message::RequestDelete { permanent: true });

        // Change selection while modal is open: ModalSubmit must delete the captured path, not the new selection
        let keep_idx = app
            .browser
            .entries()
            .iter()
            .position(|e| e.name == "keep.txt")
            .unwrap();
        app.browser.select_only(keep_idx);
        let _ = app.update(Message::ModalSubmit);
        assert!(!drop_me.exists());
        assert!(keep.is_file());

        // Relative path in address bar resolves against current_dir
        let _ = app.update(Message::StartEditPath);
        let _ = app.update(Message::PathInputChanged("sub".to_owned()));
        let _ = app.update(Message::SubmitPath);
        assert_eq!(app.browser.current_dir(), sub.as_path());
    }
}
