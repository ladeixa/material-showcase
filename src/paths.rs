use std::path::{Path, PathBuf};

use directories::BaseDirs;
use serde::Serialize;

use crate::error::{Result, ShowcaseError};

const APP_DIR: &str = "material-showcase";
const SYSTEM_DATA_DIR: &str = "/usr/share/material-showcase";

/// XDG-compliant directory and file layout separating immutable app assets,
/// user configuration, persistent state/logs/backups, and ephemeral runtime state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ShowcasePaths {
    pub home_dir: PathBuf,
    pub bin_dir: PathBuf,
    pub config_dir: PathBuf,
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
    pub system_data_dir: PathBuf,
    pub state_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub backups_dir: PathBuf,
    pub install_manifest: PathBuf,
    pub runtime_root: PathBuf,
    pub desktop_apps_dir: PathBuf,
    pub icons_dir: PathBuf,
    pub fish_completions_dir: PathBuf,
    pub bash_completions_dir: PathBuf,
    pub zsh_completions_dir: PathBuf,
}

impl ShowcasePaths {
    /// Resolve paths from the active process environment following the XDG Base Directory Specification.
    pub fn from_env() -> Result<Self> {
        let fallback_home = BaseDirs::new().map(|b| b.home_dir().to_path_buf());
        Self::from_lookup(|k| std::env::var(k).ok(), fallback_home.as_deref())
    }

    /// Hermetic resolver accepting a custom environment lookup function (used in unit/integration tests).
    pub fn from_lookup<F>(lookup: F, fallback_home: Option<&Path>) -> Result<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        let home = non_empty_path(lookup("HOME"))
            .or_else(|| fallback_home.map(Path::to_path_buf))
            .ok_or_else(|| ShowcaseError::PathResolution {
                kind: "HOME",
                reason:
                    "HOME environment variable is unset and home directory could not be inferred"
                        .to_string(),
            })?;

        let bin_dir =
            non_empty_abs_path(lookup("XDG_BIN_HOME")).unwrap_or_else(|| home.join(".local/bin"));
        let xdg_config =
            non_empty_abs_path(lookup("XDG_CONFIG_HOME")).unwrap_or_else(|| home.join(".config"));
        let xdg_data = non_empty_abs_path(lookup("XDG_DATA_HOME"))
            .unwrap_or_else(|| home.join(".local/share"));
        let xdg_state = non_empty_abs_path(lookup("XDG_STATE_HOME"))
            .unwrap_or_else(|| home.join(".local/state"));
        let xdg_runtime =
            non_empty_abs_path(lookup("XDG_RUNTIME_DIR")).unwrap_or_else(std::env::temp_dir);

        let config_dir = xdg_config.join(APP_DIR);
        let data_dir = xdg_data.join(APP_DIR);
        let state_dir = xdg_state.join(APP_DIR);
        let runtime_root = xdg_runtime.join(APP_DIR);

        Ok(Self {
            home_dir: home,
            bin_dir,
            config_file: config_dir.join("config.toml"),
            config_dir,
            data_dir,
            system_data_dir: PathBuf::from(SYSTEM_DATA_DIR),
            logs_dir: state_dir.join("logs"),
            backups_dir: state_dir.join("backups"),
            install_manifest: state_dir.join("install-manifest.json"),
            state_dir,
            runtime_root,
            desktop_apps_dir: xdg_data.join("applications"),
            icons_dir: xdg_data.join("icons/hicolor/scalable/apps"),
            fish_completions_dir: xdg_config.join("fish/completions"),
            bash_completions_dir: xdg_data.join("bash-completion/completions"),
            zsh_completions_dir: xdg_data.join("zsh/site-functions"),
        })
    }

    /// Per-instance ephemeral runtime directory (`$XDG_RUNTIME_DIR/material-showcase/<instance_id>`).
    #[must_use]
    pub fn instance_runtime_dir(&self, instance_id: &str) -> PathBuf {
        let sanitized: String = instance_id
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let id = if sanitized.is_empty() {
            "default".to_string()
        } else {
            sanitized
        };
        self.runtime_root.join(id)
    }

    /// Resolve a bundled immutable asset, preferring user-local data over system `/usr/share`.
    #[must_use]
    pub fn resolve_asset(&self, relative_path: &str) -> PathBuf {
        let user_path = self.data_dir.join(relative_path);
        if user_path.exists() {
            return user_path;
        }
        let sys_path = self.system_data_dir.join(relative_path);
        if sys_path.exists() {
            return sys_path;
        }
        user_path
    }
}

fn non_empty_path(val: Option<String>) -> Option<PathBuf> {
    val.map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

/// Per XDG Base Directory Specification, relative XDG_* paths MUST be ignored.
fn non_empty_abs_path(val: Option<String>) -> Option<PathBuf> {
    non_empty_path(val).filter(|p| p.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn defaults_follow_xdg_spec_when_xdg_vars_unset() {
        let env: HashMap<&str, &str> = HashMap::from([("HOME", "/tmp/fakehome")]);
        let paths = ShowcasePaths::from_lookup(|k| env.get(k).map(ToString::to_string), None)
            .expect("paths should resolve");

        assert_eq!(
            paths.config_file,
            PathBuf::from("/tmp/fakehome/.config/material-showcase/config.toml")
        );
        assert_eq!(
            paths.data_dir,
            PathBuf::from("/tmp/fakehome/.local/share/material-showcase")
        );
        assert_eq!(
            paths.state_dir,
            PathBuf::from("/tmp/fakehome/.local/state/material-showcase")
        );
        assert_eq!(
            paths.desktop_apps_dir,
            PathBuf::from("/tmp/fakehome/.local/share/applications")
        );
        assert_eq!(
            paths.icons_dir,
            PathBuf::from("/tmp/fakehome/.local/share/icons/hicolor/scalable/apps")
        );
    }

    #[test]
    fn relative_xdg_env_vars_are_ignored_per_spec() {
        let env: HashMap<&str, &str> = HashMap::from([
            ("HOME", "/tmp/fakehome"),
            ("XDG_CONFIG_HOME", "relative/config"),
            ("XDG_STATE_HOME", ""),
            ("XDG_RUNTIME_DIR", "/run/user/4242"),
        ]);
        let paths = ShowcasePaths::from_lookup(|k| env.get(k).map(ToString::to_string), None)
            .expect("paths should resolve");

        assert_eq!(
            paths.config_dir,
            PathBuf::from("/tmp/fakehome/.config/material-showcase")
        );
        assert_eq!(
            paths.state_dir,
            PathBuf::from("/tmp/fakehome/.local/state/material-showcase")
        );
        assert_eq!(
            paths.runtime_root,
            PathBuf::from("/run/user/4242/material-showcase")
        );
    }

    #[test]
    fn missing_home_returns_explicit_error() {
        let err = ShowcasePaths::from_lookup(|_| None, None).unwrap_err();
        assert!(matches!(
            err,
            ShowcaseError::PathResolution { kind: "HOME", .. }
        ));
    }

    #[test]
    fn instance_runtime_dir_sanitizes_untrusted_chars() {
        let env: HashMap<&str, &str> = HashMap::from([
            ("HOME", "/tmp/fakehome"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ]);
        let paths = ShowcasePaths::from_lookup(|k| env.get(k).map(ToString::to_string), None)
            .expect("paths should resolve");
        assert_eq!(
            paths.instance_runtime_dir("../escape/ws:7"),
            PathBuf::from("/run/user/1000/material-showcase/___escape_ws_7")
        );
        assert_eq!(
            paths.instance_runtime_dir(""),
            PathBuf::from("/run/user/1000/material-showcase/default")
        );
    }
}
