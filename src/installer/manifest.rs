use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Result, ShowcaseError};

static MANIFEST_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallState {
    InProgress,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PackageManagerOwner {
    #[default]
    SelfManaged,
    Pacman,
    Rpm,
    Deb,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BackupRecord {
    pub original: PathBuf,
    pub backup: PathBuf,
    /// When `Some`, `original` was a symlink pointing to `symlink_target` before installation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symlink_target: Option<PathBuf>,
}

/// Transactional manifest persisted at `$XDG_STATE_HOME/material-showcase/install-manifest.json`
/// enabling interrupted-install detection, rollback, safe upgrades, and clean uninstallation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallManifest {
    pub schema_version: u32,
    pub state: InstallState,
    pub version: String,
    pub profile: String,
    pub managed_by: PackageManagerOwner,
    pub timestamp_unix: u64,
    pub installed_files: Vec<PathBuf>,
    pub file_sha256: BTreeMap<String, String>,
    pub backups: Vec<BackupRecord>,
    /// Tracks a newly created `config.toml` so rollback cleans up failed first-time installs,
    /// while normal `uninstall` continues to preserve user configuration unless `--purge-config`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_config_file: Option<PathBuf>,
    /// Tracks newly created user-space migrated files (e.g. `quotes.lua`, `fastfetch.jsonc`)
    /// so rollback removes them on failed/interrupted installation while `uninstall` preserves them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_user_files: Vec<PathBuf>,
}

impl InstallManifest {
    #[must_use]
    pub fn new_in_progress(version: &str, profile: &str, managed_by: PackageManagerOwner) -> Self {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Self {
            schema_version: 1,
            state: InstallState::InProgress,
            version: version.to_string(),
            profile: profile.to_string(),
            managed_by,
            timestamp_unix: ts,
            installed_files: Vec::new(),
            file_sha256: BTreeMap::new(),
            backups: Vec::new(),
            created_config_file: None,
            created_user_files: Vec::new(),
        }
    }

    pub fn load(path: &Path) -> Result<Option<Self>> {
        if !path.is_file() {
            return Ok(None);
        }
        let raw = fs::read_to_string(path)?;
        let parsed = serde_json::from_str(&raw).map_err(|e| {
            ShowcaseError::Installer(format!(
                "corrupted install manifest at {}: {e}",
                path.display()
            ))
        })?;
        Ok(Some(parsed))
    }

    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;
        let body = serde_json::to_string_pretty(self)
            .map_err(|e| ShowcaseError::Installer(format!("failed serializing manifest: {e}")))?;
        let seq = MANIFEST_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let stem = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("install-manifest.json");
        let tmp = parent.join(format!(".{stem}.{}.{seq}.tmp", std::process::id()));
        let write_res = (|| -> std::io::Result<()> {
            let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        if let Err(err) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }

    pub fn record_file(&mut self, path: &Path) -> Result<()> {
        let digest = sha256_file(path)?;
        if !self.installed_files.contains(&path.to_path_buf()) {
            self.installed_files.push(path.to_path_buf());
        }
        self.file_sha256.insert(path.display().to_string(), digest);
        Ok(())
    }

    /// Roll back an interrupted or failed installation:
    /// - Removes manifest-owned files (and any newly created `config.toml`)
    /// - Restores backed-up pre-existing files AND pre-existing symlinks verbatim
    pub fn rollback(&self) -> Result<()> {
        for path in self.installed_files.iter().rev() {
            if path.is_symlink() || path.is_file() {
                let _ = fs::remove_file(path);
            }
        }
        if let Some(cfg_path) = &self.created_config_file {
            if cfg_path.is_file() {
                let _ = fs::remove_file(cfg_path);
            }
        }
        for path in self.created_user_files.iter().rev() {
            if path.is_symlink() || path.is_file() {
                let _ = fs::remove_file(path);
            }
        }
        for b in self.backups.iter().rev() {
            if let Some(parent) = b.original.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Some(link_target) = &b.symlink_target {
                if b.original.is_symlink() || b.original.exists() {
                    let _ = fs::remove_file(&b.original);
                }
                let _ = symlink(link_target, &b.original);
            } else if b.backup.is_file() {
                if b.original.is_symlink() {
                    let _ = fs::remove_file(&b.original);
                }
                let _ = fs::copy(&b.backup, &b.original);
            }
        }
        Ok(())
    }
}

/// Compute lowercase hex SHA-256 digest of a file.
pub fn sha256_file(path: &Path) -> Result<String> {
    let bytes = fs::read(path)?;
    Ok(sha256_bytes(&bytes))
}

/// Compute lowercase hex SHA-256 digest of raw bytes.
#[must_use]
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(hex, "{b:02x}");
    }
    hex
}
