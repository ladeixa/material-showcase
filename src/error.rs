use std::path::PathBuf;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, ShowcaseError>;

#[derive(Debug, Error)]
pub enum ShowcaseError {
    #[error("unable to resolve XDG directory '{kind}': {reason}")]
    PathResolution { kind: &'static str, reason: String },

    #[error("failed to read configuration file '{path}': {source}")]
    ConfigRead {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to write configuration file '{path}': {source}")]
    ConfigWrite {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("failed to parse configuration TOML: {0}")]
    ConfigParse(#[from] toml::de::Error),

    #[error("failed to serialize configuration TOML: {0}")]
    ConfigSerialize(#[from] toml::ser::Error),

    #[error("configuration validation failed: {0}")]
    ConfigValidation(String),

    #[error("configuration migration from schema v{from} failed: {reason}")]
    ConfigMigration { from: u32, reason: String },

    #[error("missing required environment variable '{var}' for Hyprland IPC")]
    HyprlandEnvMissing { var: &'static str },

    #[error("Hyprland IPC socket unavailable at '{path}': {source}")]
    HyprlandSocketUnavailable {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("Hyprland IPC I/O error on '{path}': {source}")]
    HyprlandIo {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("Hyprland IPC returned invalid JSON for '{command}': {source}")]
    HyprlandJson {
        command: String,
        #[source]
        source: serde_json::Error,
    },

    #[error("Hyprland rejected command '{command}': {response}")]
    HyprlandCommandFailed { command: String, response: String },

    #[error("unsupported Hyprland version '{version}': {reason}")]
    UnsupportedHyprlandVersion { version: String, reason: String },

    #[error("invalid Hyprland option format for '{option}': {reason}")]
    HyprlandOptionFormat { option: String, reason: String },

    #[error("layout calculation error: {0}")]
    Layout(String),

    #[error("Kitty remote control error on '{socket}': {reason}")]
    KittyIpc { socket: PathBuf, reason: String },

    #[error("theme error: {0}")]
    Theme(String),

    #[error("power management error: {0}")]
    Power(String),

    #[error("process lifecycle error: {0}")]
    Process(String),

    #[error("missing required runtime dependencies: {0}")]
    MissingDependencies(String),

    #[error("installer error: {0}")]
    Installer(String),

    #[error("upgrade error: {0}")]
    Upgrade(String),

    #[error("operation cancelled by user")]
    Cancelled,

    #[error(
        "self-upgrade is disabled in this distro-managed build; upgrade via your system package manager"
    )]
    SelfUpgradeDisabled,

    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}
