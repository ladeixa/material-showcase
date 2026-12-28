pub mod palettes;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::thread;
use std::time::{Duration, Instant};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use serde_json::Value;
use tracing::{debug, warn};

use crate::config::{OpacitySetting, ThemeConfig, ThemeMode};
use crate::error::{Result, ShowcaseError};
use crate::kitty::{
    detect_user_kitty_opacity, discover_instance_sockets, parse_hex_rgb, parse_kitty_theme_colors,
    render_kitty_theme_conf, KittyClient,
};
use crate::theme::palettes::MaterialPalette;

/// Resolved active theme mode after checking End4Dots availability.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedThemeMode {
    End4Dots,
    Standalone,
}

/// Complete validated theme state applied to Kitty sockets and CAVA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeSnapshot {
    pub mode: ResolvedThemeMode,
    pub palette: MaterialPalette,
    pub kitty_colors: BTreeMap<String, u32>,
    pub cava_gradient: [String; 6],
}

/// Paths to End4Dots generated Material You files (resolved from `$XDG_STATE_HOME` / `$HOME`).
#[derive(Debug, Clone)]
pub struct End4DotsPaths {
    pub generated_dir: PathBuf,
    pub colors_json: PathBuf,
    pub terminal_dir: PathBuf,
    pub kitty_theme_conf: PathBuf,
}

impl End4DotsPaths {
    #[must_use]
    pub fn from_state_base(xdg_state_home: &Path) -> Self {
        let generated_dir = xdg_state_home.join("quickshell/user/generated");
        let terminal_dir = generated_dir.join("terminal");
        Self {
            colors_json: generated_dir.join("colors.json"),
            kitty_theme_conf: terminal_dir.join("kitty-theme.conf"),
            generated_dir,
            terminal_dir,
        }
    }

    #[must_use]
    pub fn is_available(&self) -> bool {
        self.colors_json.is_file() && self.kitty_theme_conf.is_file()
    }
}

/// Resolve effective Kitty opacity from user config or inherited global Kitty config.
#[must_use]
pub fn resolve_opacity(setting: OpacitySetting, home_dir: Option<&Path>) -> f32 {
    match setting {
        OpacitySetting::Fixed(v) => v.clamp(0.0, 1.0),
        OpacitySetting::Inherit => detect_user_kitty_opacity(home_dir),
    }
}

/// Load a validated `ThemeSnapshot` for the requested mode.
/// For End4Dots mode, retries up to 3× (150ms) to ride out `applycolor.sh`'s sequential `sed -i` writes.
pub fn load_theme_snapshot(cfg: &ThemeConfig, end4: &End4DotsPaths) -> Result<ThemeSnapshot> {
    let want_end4 = match cfg.mode {
        ThemeMode::End4Dots => true,
        ThemeMode::Standalone => false,
        ThemeMode::Auto => end4.is_available(),
    };

    if want_end4 {
        match load_end4dots_with_retry(end4, 3, Duration::from_millis(150)) {
            Ok(snap) => return Ok(snap),
            Err(err) => {
                if cfg.mode == ThemeMode::End4Dots {
                    warn!(error = %err, "End4Dots theme unavailable; falling back to standalone palette");
                } else {
                    debug!(error = %err, "End4Dots theme not ready; using standalone fallback");
                }
            }
        }
    }

    Ok(load_standalone_snapshot(cfg))
}

/// Pure Standalone Material 3 snapshot (zero external files required).
#[must_use]
pub fn load_standalone_snapshot(cfg: &ThemeConfig) -> ThemeSnapshot {
    let mut palette = MaterialPalette::from_preset(&cfg.preset);
    palette.apply_overrides(&cfg.custom_colors);
    let kitty_colors = palette.to_kitty_colors();
    let cava_gradient = palette.cava_gradient();
    ThemeSnapshot {
        mode: ResolvedThemeMode::Standalone,
        palette,
        kitty_colors,
        cava_gradient,
    }
}

fn load_end4dots_with_retry(
    end4: &End4DotsPaths,
    attempts: usize,
    backoff: Duration,
) -> Result<ThemeSnapshot> {
    let mut last_err = ShowcaseError::Theme("End4Dots files not found".to_string());
    for attempt in 0..attempts {
        match parse_end4dots_once(end4) {
            Ok(snap) => return Ok(snap),
            Err(err) => {
                last_err = err;
                if attempt + 1 < attempts {
                    thread::sleep(backoff);
                }
            }
        }
    }
    Err(last_err)
}

/// Single-pass strict parser for End4Dots `colors.json` + `terminal/kitty-theme.conf`.
pub fn parse_end4dots_once(end4: &End4DotsPaths) -> Result<ThemeSnapshot> {
    let json_raw = fs::read_to_string(&end4.colors_json).map_err(|e| {
        ShowcaseError::Theme(format!(
            "failed reading {}: {e}",
            end4.colors_json.display()
        ))
    })?;
    let data: Value = serde_json::from_str(&json_raw).map_err(|e| {
        ShowcaseError::Theme(format!(
            "invalid JSON in {}: {e}",
            end4.colors_json.display()
        ))
    })?;

    let kitty_raw = fs::read_to_string(&end4.kitty_theme_conf).map_err(|e| {
        ShowcaseError::Theme(format!(
            "failed reading {}: {e}",
            end4.kitty_theme_conf.display()
        ))
    })?;
    let kitty_colors = parse_kitty_theme_colors(&kitty_raw)?;

    let mut palette = MaterialPalette::from_preset("tonal-violet");
    let get_rgb = |key: &str| -> Option<u32> {
        data.get(key)
            .and_then(Value::as_str)
            .and_then(parse_hex_rgb)
    };
    if let Some(v) = get_rgb("background").or_else(|| get_rgb("surface")) {
        palette.background = v;
    }
    if let Some(v) = get_rgb("on_surface").or_else(|| get_rgb("on_background")) {
        palette.foreground = v;
    }
    if let Some(v) = get_rgb("primary") {
        palette.primary = v;
    }
    if let Some(v) = get_rgb("primary_container") {
        palette.primary_container = v;
    }
    if let Some(v) = get_rgb("on_primary_container") {
        palette.on_primary_container = v;
    }
    if let Some(v) = get_rgb("secondary") {
        palette.secondary = v;
    }
    if let Some(v) = get_rgb("tertiary") {
        palette.tertiary = v;
    }
    if let Some(v) = get_rgb("outline_variant") {
        palette.outline_variant = v;
    }
    if let Some(v) = get_rgb("error") {
        palette.error = v;
    }

    let cava_gradient = palette.cava_gradient();
    Ok(ThemeSnapshot {
        mode: ResolvedThemeMode::End4Dots,
        palette,
        kitty_colors,
        cava_gradient,
    })
}

/// Write a validated `kitty-theme.conf` atomically into the instance runtime dir.
pub fn write_runtime_kitty_theme(instance_dir: &Path, snap: &ThemeSnapshot) -> Result<PathBuf> {
    fs::create_dir_all(instance_dir)?;
    let target = instance_dir.join("kitty-theme.conf");
    let tmp = instance_dir.join("kitty-theme.conf.tmp");
    fs::write(&tmp, render_kitty_theme_conf(&snap.kitty_colors))?;
    fs::rename(&tmp, &target)?;
    Ok(target)
}

/// Push updated colors to every active showcase Kitty socket without modifying opacity.
#[must_use]
pub fn sync_kitty_sockets(instance_dir: &Path, snap: &ThemeSnapshot) -> usize {
    let mut updated = 0;
    for sock in discover_instance_sockets(instance_dir) {
        if KittyClient::set_colors(&sock, &snap.kitty_colors).is_ok() {
            updated += 1;
        }
    }
    updated
}

/// Detect the best CAVA input audio method for the host (`pipewire` -> `pulse` -> `alsa`).
#[must_use]
pub fn detect_cava_audio_method() -> &'static str {
    if let Ok(runtime_dir) = std::env::var("XDG_RUNTIME_DIR") {
        let rt = PathBuf::from(runtime_dir);
        if rt.join("pipewire-0").exists() {
            return "pipewire";
        }
        if rt.join("pulse/native").exists() {
            return "pulse";
        }
    }
    "alsa"
}

/// Atomically write CAVA configuration using the active theme gradient, framerate, and audio method.
pub fn write_cava_config(
    instance_dir: &Path,
    gradient: &[String; 6],
    framerate: u16,
    audio_method: &str,
) -> Result<PathBuf> {
    fs::create_dir_all(instance_dir)?;
    let cfg = format!(
        "# Auto-generated by material-showcase — updated live by daemon\n\
[general]\n\
framerate = {framerate}\n\
autosens = 1\n\
sensitivity = 100\n\
bars = 0\n\
bar_width = 2\n\
bar_spacing = 1\n\
lower_cutoff_freq = 50\n\
higher_cutoff_freq = 10000\n\
sleep_timer = 0\n\
\n\
[input]\n\
method = {audio_method}\n\
source = auto\n\
sample_rate = 44100\n\
sample_bits = 16\n\
channels = 2\n\
\n\
[output]\n\
method = noncurses\n\
orientation = bottom\n\
channels = stereo\n\
mono_option = average\n\
synchronized_sync = 0\n\
\n\
[color]\n\
# Leave background unset so CAVA inherits Kitty's live transparent background\n\
gradient = 1\n\
gradient_color_1 = '{}'\n\
gradient_color_2 = '{}'\n\
gradient_color_3 = '{}'\n\
gradient_color_4 = '{}'\n\
gradient_color_5 = '{}'\n\
gradient_color_6 = '{}'\n\
\n\
[smoothing]\n\
monstercat = 1\n\
waves = 0\n\
noise_reduction = 77\n\
\n\
[eq]\n\
1 = 1\n\
2 = 1\n\
3 = 1\n\
4 = 1\n\
5 = 1\n",
        gradient[0], gradient[1], gradient[2], gradient[3], gradient[4], gradient[5]
    );
    let target = instance_dir.join("cava.conf");
    let tmp = instance_dir.join("cava.conf.tmp");
    fs::write(&tmp, cfg)?;
    fs::rename(&tmp, &target)?;
    Ok(target)
}

/// Spawn a zero-polling `notify` (`inotify`) watcher over End4Dots generated directories
/// and the user's `config.toml` parent directory, emitting debounced reload notifications.
pub fn spawn_theme_watcher(
    watch_dirs: Vec<PathBuf>,
    debounce: Duration,
    tx: Sender<()>,
) -> Result<RecommendedWatcher> {
    let (raw_tx, raw_rx) = std::sync::mpsc::channel::<()>();

    // Debouncer thread coalesces rapid `sed -i` bursts (e.g. End4Dots applycolor.sh) into one reload.
    thread::spawn(move || {
        while raw_rx.recv().is_ok() {
            let mut deadline = Instant::now() + debounce;
            loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match raw_rx.recv_timeout(remaining) {
                    Ok(()) => deadline = Instant::now() + debounce,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => break,
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                }
            }
            if tx.send(()).is_err() {
                return;
            }
        }
    });

    let mut watcher =
        notify::recommended_watcher(move |res: notify::Result<notify::Event>| match res {
            Ok(event) => {
                let relevant = event.paths.iter().any(|p| {
                    p.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
                        matches!(
                            name,
                            "colors.json"
                                | "kitty-theme.conf"
                                | "config.toml"
                                | "quickshell"
                                | "generated"
                                | "terminal"
                        )
                    })
                });
                if relevant {
                    let _ = raw_tx.send(());
                }
            }
            Err(err) => {
                warn!(error = %err, "theme filesystem watcher reported error");
            }
        })
        .map_err(|e| ShowcaseError::Theme(format!("failed to initialize notify watcher: {e}")))?;

    let mut watched_any = false;
    let mut already_watched: Vec<PathBuf> = Vec::new();
    for dir in watch_dirs {
        let target = if dir.is_dir() {
            Some((dir.clone(), RecursiveMode::NonRecursive))
        } else {
            // If End4Dots or config dir does not exist yet, watch its nearest existing
            // parent recursively (bounded to the user's state/config subtree) so newly
            // created theme files trigger reloads once generated.
            dir.ancestors()
                .skip(1)
                .find(|a| a.is_dir())
                .map(|a| (a.to_path_buf(), RecursiveMode::Recursive))
        };

        if let Some((watch_path, mode)) = target {
            if already_watched.contains(&watch_path) {
                continue;
            }
            match watcher.watch(&watch_path, mode) {
                Ok(()) => {
                    watched_any = true;
                    already_watched.push(watch_path);
                }
                Err(err) => {
                    warn!(dir = %watch_path.display(), error = %err, "could not watch theme directory");
                }
            }
        } else {
            warn!(dir = %dir.display(), "theme directory and ancestors do not exist; skipping watch");
        }
    }

    if !watched_any {
        warn!("theme watcher initialized with zero active watch paths");
    }

    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn standalone_snapshot_keeps_background_equal_color0_and_m3_slots() {
        let cfg = ThemeConfig::default();
        let snap = load_standalone_snapshot(&cfg);
        assert_eq!(snap.mode, ResolvedThemeMode::Standalone);
        assert_eq!(
            snap.kitty_colors.get("background"),
            snap.kitty_colors.get("color0")
        );
        assert_eq!(snap.kitty_colors.get("color255"), Some(&0x00D0_BCFF));
        assert_eq!(snap.kitty_colors.get("color251"), Some(&0x00EF_B8C8));
    }

    #[test]
    fn auto_mode_falls_back_cleanly_when_end4dots_absent_or_partial() {
        let dir = tempdir().unwrap();
        let end4 = End4DotsPaths::from_state_base(dir.path());
        let cfg = ThemeConfig::default();
        let snap = load_theme_snapshot(&cfg, &end4).unwrap();
        assert_eq!(snap.mode, ResolvedThemeMode::Standalone);

        // Simulate partial applycolor.sh write -> must reject and fall back cleanly!
        fs::create_dir_all(&end4.terminal_dir).unwrap();
        fs::write(&end4.colors_json, r##"{"primary":"#dcc1ae"}"##).unwrap();
        fs::write(
            &end4.kitty_theme_conf,
            "background $bg #\nforeground #ffffff\n",
        )
        .unwrap();
        assert!(parse_end4dots_once(&end4).is_err());

        // Complete valid files -> resolves End4Dots cleanly!
        fs::write(
            &end4.kitty_theme_conf,
            "background #1D1A18\ncolor0 #1D1A18\nforeground #E9D5BF\ncolor255 #DAC2AC\n",
        )
        .unwrap();
        let snap_ok = load_theme_snapshot(&cfg, &end4).unwrap();
        assert_eq!(snap_ok.mode, ResolvedThemeMode::End4Dots);
        assert_eq!(snap_ok.kitty_colors.get("background"), Some(&0x001D_1A18));
    }
}
