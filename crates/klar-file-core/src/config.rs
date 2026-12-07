//! Persistent TOML configuration for Klar File (`config.toml`), including
//! user-configurable sidebar Places and drive visibility.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::CoreError;
use crate::ops::{Place, home_dir, list_places};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfiguredPlace {
    pub label: String,
    pub path: PathBuf,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileConfig {
    #[serde(default = "default_true")]
    pub show_drives: bool,
    #[serde(default)]
    pub places: Vec<ConfiguredPlace>,
}

impl Default for FileConfig {
    fn default() -> Self {
        Self::from_os_defaults()
    }
}

impl FileConfig {
    pub fn default_config_path() -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        {
            std::env::var_os("APPDATA")
                .map(|dir| PathBuf::from(dir).join("klar-file").join("config.toml"))
        }
        #[cfg(not(target_os = "windows"))]
        {
            std::env::var_os("XDG_CONFIG_HOME")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
                .map(|dir| dir.join("klar-file").join("config.toml"))
        }
    }

    /// Seed default Places from the OS standard user directories (excluding drives).
    pub fn from_os_defaults() -> Self {
        let places = list_places()
            .into_iter()
            .filter(|p| !p.is_drive)
            .map(|p| ConfiguredPlace {
                label: p.label,
                path: p.path,
            })
            .collect();
        Self {
            show_drives: true,
            places,
        }
    }

    /// Load `config.toml` from `path`. If the file does not exist yet, seeds it with OS
    /// defaults and writes it to disk so the user can edit it right away.
    pub fn load_or_init(path: &Path) -> Self {
        match fs::read_to_string(path) {
            Ok(raw) => match toml::from_str::<Self>(&raw) {
                Ok(cfg) => cfg,
                Err(e) => {
                    crate::diag::error(&format!("config.toml parse error: {e}"));
                    Self::from_os_defaults()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let cfg = Self::from_os_defaults();
                if let Err(save_err) = cfg.save(path) {
                    crate::diag::error(&format!("failed to seed config.toml: {save_err}"));
                }
                cfg
            }
            Err(e) => {
                crate::diag::error(&format!("failed to read config.toml: {e}"));
                Self::from_os_defaults()
            }
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), CoreError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(self).map_err(|e| CoreError::Config(e.to_string()))?;
        let pid = std::process::id();
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "config.toml".to_owned());
        let tmp = path.with_file_name(format!(".{file_name}.{pid}.{seq}.tmp"));

        let write_res = (|| -> std::io::Result<()> {
            let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(e) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(CoreError::Io(e));
        }
        if let Err(e) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(CoreError::Io(e));
        }
        Ok(())
    }

    /// Resolve configured places (expanding leading `~`) plus OS drives if `show_drives` is true.
    pub fn resolve_places(&self) -> Vec<Place> {
        let mut out: Vec<Place> = self
            .places
            .iter()
            .map(|p| Place {
                label: p.label.clone(),
                path: expand_tilde(&p.path),
                is_drive: false,
            })
            .collect();
        if self.show_drives {
            for drive in list_places().into_iter().filter(|p| p.is_drive) {
                out.push(drive);
            }
        }
        out
    }

    pub fn is_pinned(&self, path: &Path) -> bool {
        self.places.iter().any(|p| expand_tilde(&p.path) == path)
    }

    pub fn pin_place(&mut self, path: PathBuf) -> bool {
        if self.is_pinned(&path) {
            return false;
        }
        let label = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| path.display().to_string());
        self.places.push(ConfiguredPlace { label, path });
        true
    }

    pub fn unpin_place(&mut self, path: &Path) -> bool {
        let before = self.places.len();
        self.places.retain(|p| expand_tilde(&p.path) != path);
        self.places.len() != before
    }
}

fn expand_tilde(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy();
    if raw == "~"
        && let Some(home) = home_dir()
    {
        return home;
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
        && let Some(home) = home_dir()
    {
        return home.join(rest);
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_seeds_saves_pins_unpins_and_expands_tilde() {
        let dir = tempfile::tempdir().unwrap();
        let cfg_path = dir.path().join("config.toml");

        let mut cfg = FileConfig::load_or_init(&cfg_path);
        assert!(cfg_path.is_file());
        assert!(cfg.show_drives);

        let custom = dir.path().join("Projects");
        assert!(cfg.pin_place(custom.clone()));
        assert!(!cfg.pin_place(custom.clone()));
        assert!(cfg.is_pinned(&custom));
        cfg.save(&cfg_path).unwrap();

        let reloaded = FileConfig::load_or_init(&cfg_path);
        assert!(reloaded.is_pinned(&custom));

        let mut cfg2 = reloaded;
        assert!(cfg2.unpin_place(&custom));
        assert!(!cfg2.is_pinned(&custom));

        if let Some(home) = home_dir() {
            let expanded = expand_tilde(Path::new("~/Documents"));
            assert_eq!(expanded, home.join("Documents"));
        }
    }
}
