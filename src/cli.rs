use std::path::PathBuf;

use clap::{ArgAction, Parser, Subcommand, ValueEnum};

use crate::config::{ComponentId, LayoutSubprofile};
use crate::installer::InstallProfile;
use crate::logging::LogFormat;
use crate::session::completions::ShellKind;

/// CLI value enum for `--layout` subprofile selection across tiled and floating modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LayoutSubprofileArg {
    Balanced,
    Master,
    Columns,
    Studio,
    Desk,
    Gallery,
}

impl From<LayoutSubprofileArg> for LayoutSubprofile {
    fn from(arg: LayoutSubprofileArg) -> Self {
        match arg {
            LayoutSubprofileArg::Balanced => Self::Balanced,
            LayoutSubprofileArg::Master => Self::Master,
            LayoutSubprofileArg::Columns => Self::Columns,
            LayoutSubprofileArg::Studio => Self::Studio,
            LayoutSubprofileArg::Desk => Self::Desk,
            LayoutSubprofileArg::Gallery => Self::Gallery,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "showcase",
    bin_name = "showcase",
    version,
    about = "Material 3 Expressive Hyprland showcase workspace controller (defaults to `start` when invoked without a subcommand)"
)]
pub struct Cli {
    /// Increase log verbosity (-v = info, -vv = debug).
    #[arg(short, long, action = ArgAction::Count, global = true)]
    pub verbose: u8,

    /// Suppress non-error log output.
    #[arg(short, long, global = true, conflicts_with = "verbose")]
    pub quiet: bool,

    /// Log output format on stderr.
    #[arg(long, value_enum, default_value_t = LogFormat::Text, global = true)]
    pub log_format: LogFormat,

    /// Override configuration file path (defaults to $XDG_CONFIG_HOME/material-showcase/config.toml).
    #[arg(long, global = true)]
    pub config: Option<PathBuf>,

    /// Launch 1 Kitty window with responsive splits instead of 5 independent windows (shorthand for `start --single`).
    #[arg(long)]
    pub single: bool,

    /// Force multi-window mode (shorthand for `start --multi`).
    #[arg(long, conflicts_with = "single")]
    pub multi: bool,

    /// Launch using the adaptive floating profile (shorthand for `start --floating`).
    #[arg(long, conflicts_with_all = ["single", "tiled"])]
    pub floating: bool,

    /// Launch using the tiled (dwindle) layout profile (shorthand for `start --tiled`).
    #[arg(long, conflicts_with_all = ["single", "floating"])]
    pub tiled: bool,

    /// Select layout subprofile (tiled: balanced, master, columns; floating: studio, desk, gallery).
    #[arg(long, value_enum)]
    pub layout: Option<LayoutSubprofileArg>,

    /// Optional instance ID (default: "default").
    #[arg(long)]
    pub instance: Option<String>,

    /// Keep the invoking terminal open instead of detaching/closing it (shorthand for `start --keep-terminal`).
    #[arg(long)]
    pub keep_terminal: bool,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

impl Cli {
    #[must_use]
    pub fn verbosity(&self) -> i8 {
        if self.quiet {
            -1
        } else {
            i8::try_from(self.verbose).unwrap_or(i8::MAX)
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Inspect, validate, or print effective configuration and XDG paths.
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },

    /// Query Hyprland IPC version, monitors, active workspace, and layout options (read-only).
    Hyprland {
        #[command(subcommand)]
        action: HyprlandAction,
    },

    /// Start the Material 3 Showcase in the currently active Hyprland workspace.
    Start {
        /// Launch 1 Kitty window with responsive splits instead of 5 independent windows.
        #[arg(long)]
        single: bool,
        /// Force multi-window mode (overrides config.toml).
        #[arg(long, conflicts_with = "single")]
        multi: bool,
        /// Launch using the adaptive floating profile.
        #[arg(long, conflicts_with_all = ["single", "tiled"])]
        floating: bool,
        /// Launch using the tiled (dwindle) layout profile (overrides config.toml).
        #[arg(long, conflicts_with_all = ["single", "floating"])]
        tiled: bool,
        /// Select layout subprofile (tiled: balanced, master, columns; floating: studio, desk, gallery).
        #[arg(long, value_enum)]
        layout: Option<LayoutSubprofileArg>,
        /// Optional instance ID (default: "default").
        #[arg(long, default_value = "default")]
        instance: String,
        /// Wait for invoking shell PID to exit before tiling.
        #[arg(long)]
        wait_pid: Option<u32>,
        /// Wait for invoking Hyprland window address to unmap before tiling.
        #[arg(long)]
        wait_window: Option<String>,
        /// Keep the invoking terminal open instead of detaching/closing it.
        #[arg(long)]
        keep_terminal: bool,
        /// Internal: preserve caller workspace ID across detached launch.
        #[arg(long, hide = true)]
        target_workspace: Option<i32>,
        /// Override selected quote for deterministic testing.
        #[arg(long, hide = true)]
        force_quote: Option<String>,
    },

    /// Stop running Showcase windows, daemon, and child processes cleanly.
    Stop {
        #[arg(long, default_value = "default")]
        instance: String,
    },

    /// Stop and cleanly relaunch the Showcase without duplicates.
    Restart {
        #[arg(long)]
        single: bool,
        #[arg(long, conflicts_with = "single")]
        multi: bool,
        /// Restart using the adaptive floating profile.
        #[arg(long, conflicts_with_all = ["single", "tiled"])]
        floating: bool,
        /// Restart using the tiled (dwindle) layout profile.
        #[arg(long, conflicts_with_all = ["single", "floating"])]
        tiled: bool,
        /// Select layout subprofile (tiled: balanced, master, columns; floating: studio, desk, gallery).
        #[arg(long, value_enum)]
        layout: Option<LayoutSubprofileArg>,
        #[arg(long, default_value = "default")]
        instance: String,
        #[arg(long)]
        wait_pid: Option<u32>,
        #[arg(long)]
        wait_window: Option<String>,
        /// Keep the invoking terminal open instead of detaching/closing it.
        #[arg(long)]
        keep_terminal: bool,
        /// Internal: preserve caller workspace ID across detached launch.
        #[arg(long, hide = true)]
        target_workspace: Option<i32>,
    },

    /// Show Showcase runtime status as JSON.
    Status {
        #[arg(long, default_value = "default")]
        instance: String,
    },

    /// Print native shell completion script for Fish, Bash, or Zsh.
    Completions {
        #[arg(value_enum)]
        shell: ShellKind,
        /// Command name to generate completions for (default: "showcase").
        #[arg(long, default_value = "showcase")]
        command: String,
    },

    /// Run non-destructive dependency & environment diagnostics.
    Doctor,

    /// Install assets, desktop entries, icons, and optional legacy migration (consent-gated).
    Install {
        #[arg(long, value_enum, default_value_t = InstallProfile::Full)]
        profile: InstallProfile,
        /// Custom comma-separated component list (clock,fastfetch,cava,matrix,pipes).
        #[arg(long, value_delimiter = ',')]
        components: Option<Vec<String>>,
        /// Print installation plan without modifying files or packages.
        #[arg(long)]
        dry_run: bool,
        /// Non-interactive confirmation for scripted/CI environments.
        #[arg(short = 'y', long)]
        yes: bool,
        /// Offer to run native package manager for missing packages (requires confirmation).
        #[arg(long)]
        install_packages: bool,
        /// Back up and migrate legacy ~/.config/material-showcase/ quotes & settings.
        #[arg(long)]
        migrate_legacy: bool,
        /// Optional directory containing bundled assets (defaults to data dir / checkout).
        #[arg(long)]
        source_assets: Option<PathBuf>,
    },

    /// Cleanly uninstall manifest-owned files (never removes system packages).
    Uninstall {
        /// Also remove user config.toml.
        #[arg(long)]
        purge_config: bool,
        #[arg(short = 'y', long)]
        yes: bool,
    },

    /// Check or apply SHA-256-verified GitHub Release upgrade (disabled for distro-managed builds).
    Upgrade {
        /// Only check if a newer GitHub Release exists; do not download or replace binaries.
        #[arg(long)]
        check: bool,
        #[arg(short = 'y', long)]
        yes: bool,
    },

    /// Internal: run the unified power-management & theme-sync daemon.
    #[command(hide = true)]
    Daemon {
        #[arg(long, default_value = "default")]
        instance: String,
    },

    /// Internal: run the transparent Material 3 Ratatui TUI clock pane.
    #[command(hide = true)]
    Clock {
        #[arg(long)]
        powersave_flag: PathBuf,
        #[arg(long = "12h")]
        use_12h: bool,
        #[arg(long)]
        ascii: bool,
    },

    /// Internal: run the Fastfetch + session quote pane.
    #[command(hide = true)]
    FastfetchPane {
        #[arg(long)]
        config_jsonc: PathBuf,
        #[arg(long)]
        powersave_flag: PathBuf,
        #[arg(long)]
        quote_file: Option<PathBuf>,
        #[arg(long, default_value_t = 30)]
        refresh_seconds: u32,
        #[arg(long)]
        compact: bool,
    },

    /// Internal: supervise external CAVA process.
    #[command(hide = true)]
    CavaPane {
        #[arg(long)]
        cava_conf: PathBuf,
    },

    /// Internal: foreground-PTY supervisor for pipes.sh.
    #[command(hide = true)]
    PipesPane {
        #[arg(long)]
        runner: PathBuf,
        #[arg(long)]
        powersave_flag: PathBuf,
        #[arg(long)]
        pipes_bin: Option<PathBuf>,
        #[arg(trailing_var_arg = true)]
        args: Vec<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigAction {
    /// Print effective configuration as TOML (runs in-memory schema migration if needed).
    Show,
    /// Validate configuration file and report schema version or migration status.
    Validate,
    /// Print resolved XDG directories as JSON.
    Paths,
}

#[derive(Debug, Subcommand)]
pub enum HyprlandAction {
    /// Detect Hyprland version and selected IPC protocol (`legacy_hyprlang` or `lua_api`).
    Version,
    /// Print connected monitors and reserved insets as JSON.
    Monitors,
    /// Print currently active workspace metadata as JSON.
    Workspace,
    /// Print parsed CSS gaps, border size, and default layout as JSON.
    Options,
    /// Print the currently focused Hyprland window address (or empty line if none).
    ActiveWindow,
}

/// Parse user component strings into typed `ComponentId` values.
pub fn parse_component_list(raw: &[String]) -> crate::error::Result<Vec<ComponentId>> {
    let mut out = Vec::new();
    for item in raw {
        let id = match item.trim().to_ascii_lowercase().as_str() {
            "clock" => ComponentId::Clock,
            "fastfetch" => ComponentId::Fastfetch,
            "cava" => ComponentId::Cava,
            "matrix" | "cmatrix" => ComponentId::Matrix,
            "pipes" | "pipes.sh" => ComponentId::Pipes,
            other => {
                return Err(crate::error::ShowcaseError::ConfigValidation(format!(
                    "unknown component '{other}' (expected clock, fastfetch, cava, matrix, pipes)"
                )));
            }
        };
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}
