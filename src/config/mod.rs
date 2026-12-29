use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tracing::{info, warn};

use crate::error::{Result, ShowcaseError};

pub const CURRENT_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub schema_version: u32,
    pub mode: LaunchMode,
    pub components: ComponentsConfig,
    pub layout: LayoutConfig,
    pub theme: ThemeConfig,
    pub power: PowerConfig,
    pub clock: ClockConfig,
    pub fastfetch: FastfetchConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            mode: LaunchMode::Multi,
            components: ComponentsConfig::default(),
            layout: LayoutConfig::default(),
            theme: ThemeConfig::default(),
            power: PowerConfig::default(),
            clock: ClockConfig::default(),
            fastfetch: FastfetchConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LaunchMode {
    #[default]
    Multi,
    Single,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentId {
    Clock,
    Fastfetch,
    Cava,
    Matrix,
    Pipes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComponentsConfig {
    pub enabled: Vec<ComponentId>,
}

impl Default for ComponentsConfig {
    fn default() -> Self {
        Self {
            enabled: vec![
                ComponentId::Clock,
                ComponentId::Fastfetch,
                ComponentId::Cava,
                ComponentId::Matrix,
                ComponentId::Pipes,
            ],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum OverflowPolicy {
    #[default]
    Drop,
    Stack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum NonDwindlePolicy {
    #[default]
    FallbackSingle,
    WorkspaceOverride,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LandscapeRatios {
    pub left_col: f32,
    pub top_left: f32,
    pub top_right: f32,
    pub bottom_right_left: f32,
}

impl Default for LandscapeRatios {
    fn default() -> Self {
        Self {
            left_col: 0.52,
            top_left: 0.54,
            top_right: 0.54,
            bottom_right_left: 0.54,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LayoutProfile {
    #[default]
    Tiled,
    Floating,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TiledSubprofile {
    #[default]
    Balanced,
    Master,
    Columns,
}

impl TiledSubprofile {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Balanced => "balanced",
            Self::Master => "master",
            Self::Columns => "columns",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FloatingSubprofile {
    #[default]
    Studio,
    Desk,
    Gallery,
}

impl FloatingSubprofile {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Studio => "studio",
            Self::Desk => "desk",
            Self::Gallery => "gallery",
        }
    }
}

/// Unified selectable layout subprofile across both Tiled (`balanced`, `master`, `columns`)
/// and Floating (`studio`, `desk`, `gallery`) profiles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutSubprofile {
    Balanced,
    Master,
    Columns,
    Studio,
    Desk,
    Gallery,
}

impl LayoutSubprofile {
    #[must_use]
    pub const fn profile(self) -> LayoutProfile {
        match self {
            Self::Balanced | Self::Master | Self::Columns => LayoutProfile::Tiled,
            Self::Studio | Self::Desk | Self::Gallery => LayoutProfile::Floating,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Balanced => "balanced",
            Self::Master => "master",
            Self::Columns => "columns",
            Self::Studio => "studio",
            Self::Desk => "desk",
            Self::Gallery => "gallery",
        }
    }

    #[must_use]
    pub const fn as_tiled(self) -> Option<TiledSubprofile> {
        match self {
            Self::Balanced => Some(TiledSubprofile::Balanced),
            Self::Master => Some(TiledSubprofile::Master),
            Self::Columns => Some(TiledSubprofile::Columns),
            Self::Studio | Self::Desk | Self::Gallery => None,
        }
    }

    #[must_use]
    pub const fn as_floating(self) -> Option<FloatingSubprofile> {
        match self {
            Self::Studio => Some(FloatingSubprofile::Studio),
            Self::Desk => Some(FloatingSubprofile::Desk),
            Self::Gallery => Some(FloatingSubprofile::Gallery),
            Self::Balanced | Self::Master | Self::Columns => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FloatingConfig {
    /// Inter-window gap in logical pixels between floating showcase windows.
    pub gap: i32,
    /// Preferred horizontal outer margin from usable monitor edges.
    pub margin_x: i32,
    /// Preferred vertical outer margin from usable monitor edges.
    pub margin_y: i32,
    /// Maximum composition width in logical pixels (caps stretching on ultrawide/32:9 monitors).
    pub max_canvas_width: i32,
    /// Maximum composition height in logical pixels.
    pub max_canvas_height: i32,
    /// Center the floating composition inside the usable monitor area.
    pub center: bool,
    /// Optional custom minimum floating window width override (combined with component floors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_window_width: Option<i32>,
    /// Optional custom minimum floating window height override (combined with component floors).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_window_height: Option<i32>,
    /// Optional compact-screen fallback policy override (defaults to `layout.overflow_policy`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compact_fallback: Option<OverflowPolicy>,
    /// Optional custom Landscape proportions for floating Bento composition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landscape_ratios: Option<LandscapeRatios>,
}

impl Default for FloatingConfig {
    fn default() -> Self {
        Self {
            gap: 18,
            margin_x: 48,
            margin_y: 36,
            max_canvas_width: 2240,
            max_canvas_height: 1360,
            center: true,
            min_window_width: None,
            min_window_height: None,
            compact_fallback: None,
            landscape_ratios: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutConfig {
    pub profile: LayoutProfile,
    pub tiled_layout: TiledSubprofile,
    pub floating_layout: FloatingSubprofile,
    pub overflow_policy: OverflowPolicy,
    pub non_dwindle_policy: NonDwindlePolicy,
    pub auto_font_scale: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landscape_ratios: Option<LandscapeRatios>,
    pub floating: FloatingConfig,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            profile: LayoutProfile::Tiled,
            tiled_layout: TiledSubprofile::Balanced,
            floating_layout: FloatingSubprofile::Studio,
            overflow_policy: OverflowPolicy::Drop,
            non_dwindle_policy: NonDwindlePolicy::FallbackSingle,
            auto_font_scale: true,
            landscape_ratios: None,
            floating: FloatingConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    Auto,
    End4Dots,
    Standalone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IconMode {
    #[default]
    Auto,
    Nerd,
    Ascii,
}

/// Either `"inherit"` (read user Kitty transparency, falling back to 0.85)
/// or an explicit floating-point opacity in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum OpacitySetting {
    #[default]
    Inherit,
    Fixed(f32),
}

impl Serialize for OpacitySetting {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Inherit => serializer.serialize_str("inherit"),
            Self::Fixed(val) => serializer.serialize_f32(*val),
        }
    }
}

impl<'de> Deserialize<'de> for OpacitySetting {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct OpacityVisitor;

        impl Visitor<'_> for OpacityVisitor {
            type Value = OpacitySetting;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str(r#""inherit" or a float between 0.0 and 1.0"#)
            }

            fn visit_str<E>(self, v: &str) -> std::result::Result<Self::Value, E>
            where
                E: de::Error,
            {
                if v.eq_ignore_ascii_case("inherit") {
                    Ok(OpacitySetting::Inherit)
                } else {
                    Err(E::custom(format!(
                        "invalid opacity string '{v}'; expected \"inherit\" or a number in 0.0..=1.0"
                    )))
                }
            }

            #[allow(clippy::cast_possible_truncation)]
            fn visit_f64<E>(self, v: f64) -> std::result::Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(OpacitySetting::Fixed(v as f32))
            }

            #[allow(clippy::cast_precision_loss)]
            fn visit_i64<E>(self, v: i64) -> std::result::Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(OpacitySetting::Fixed(v as f32))
            }

            #[allow(clippy::cast_precision_loss)]
            fn visit_u64<E>(self, v: u64) -> std::result::Result<Self::Value, E>
            where
                E: de::Error,
            {
                Ok(OpacitySetting::Fixed(v as f32))
            }
        }

        deserializer.deserialize_any(OpacityVisitor)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    pub mode: ThemeMode,
    pub preset: String,
    pub opacity: OpacitySetting,
    pub icons: IconMode,
    /// Optional hex color overrides for standalone mode (e.g. `primary = "#D0BCFF"`).
    pub custom_colors: BTreeMap<String, String>,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        Self {
            mode: ThemeMode::Auto,
            preset: "tonal-violet".to_string(),
            opacity: OpacitySetting::Inherit,
            icons: IconMode::Auto,
            custom_colors: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PowerConfig {
    pub enabled: bool,
    pub cava_active_fps: u16,
    pub cava_powersave_fps: u16,
    pub use_sched_batch: bool,
}

impl Default for PowerConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            cava_active_fps: 60,
            cava_powersave_fps: 2,
            use_sched_batch: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClockConfig {
    pub format_24h: bool,
}

impl Default for ClockConfig {
    fn default() -> Self {
        Self { format_24h: true }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FastfetchConfig {
    pub refresh_seconds: u32,
    /// Optional path to a custom quotes file (`.toml` or `.lua`). Empty/None uses bundled defaults.
    pub quotes_file: Option<PathBuf>,
}

impl Default for FastfetchConfig {
    fn default() -> Self {
        Self {
            refresh_seconds: 30,
            quotes_file: None,
        }
    }
}

/// Outcome returned when loading configuration from disk or defaults.
#[derive(Debug, Clone)]
pub struct LoadReport {
    pub config: Config,
    pub source_path: Option<PathBuf>,
    pub migrated_from: Option<u32>,
    pub backup_path: Option<PathBuf>,
    pub warnings: Vec<String>,
}

impl Config {
    /// Validate semantic constraints across all configuration sections.
    pub fn validate(&self) -> Result<()> {
        if self.components.enabled.is_empty() {
            return Err(ShowcaseError::ConfigValidation(
                "components.enabled must contain at least one component".to_string(),
            ));
        }

        let mut seen = HashSet::new();
        for comp in &self.components.enabled {
            if !seen.insert(*comp) {
                return Err(ShowcaseError::ConfigValidation(format!(
                    "duplicate component '{comp:?}' in components.enabled"
                )));
            }
        }

        if let OpacitySetting::Fixed(alpha) = self.theme.opacity {
            if !alpha.is_finite() || !(0.0..=1.0).contains(&alpha) {
                return Err(ShowcaseError::ConfigValidation(format!(
                    "theme.opacity must be between 0.0 and 1.0 (got {alpha})"
                )));
            }
        }

        if self.theme.preset.trim().is_empty() {
            return Err(ShowcaseError::ConfigValidation(
                "theme.preset must not be empty".to_string(),
            ));
        }

        for (token, hex) in &self.theme.custom_colors {
            if !is_valid_hex_color(hex) {
                return Err(ShowcaseError::ConfigValidation(format!(
                    "theme.custom_colors.{token} must be a 6-digit hex color like #D0BCFF (got '{hex}')"
                )));
            }
        }

        if !(1..=240).contains(&self.power.cava_active_fps) {
            return Err(ShowcaseError::ConfigValidation(format!(
                "power.cava_active_fps must be in 1..=240 (got {})",
                self.power.cava_active_fps
            )));
        }

        if !(1..=60).contains(&self.power.cava_powersave_fps) {
            return Err(ShowcaseError::ConfigValidation(format!(
                "power.cava_powersave_fps must be in 1..=60 (got {})",
                self.power.cava_powersave_fps
            )));
        }

        if self.power.cava_powersave_fps > self.power.cava_active_fps {
            return Err(ShowcaseError::ConfigValidation(format!(
                "power.cava_powersave_fps ({}) cannot exceed power.cava_active_fps ({})",
                self.power.cava_powersave_fps, self.power.cava_active_fps
            )));
        }

        if !(5..=3600).contains(&self.fastfetch.refresh_seconds) {
            return Err(ShowcaseError::ConfigValidation(format!(
                "fastfetch.refresh_seconds must be in 5..=3600 (got {})",
                self.fastfetch.refresh_seconds
            )));
        }

        if let Some(ratios) = self.layout.landscape_ratios {
            validate_ratios("layout.landscape_ratios", ratios)?;
        }

        let fl = &self.layout.floating;
        if !(0..=120).contains(&fl.gap) {
            return Err(ShowcaseError::ConfigValidation(format!(
                "layout.floating.gap must be in 0..=120 (got {})",
                fl.gap
            )));
        }
        if !(0..=400).contains(&fl.margin_x) || !(0..=400).contains(&fl.margin_y) {
            return Err(ShowcaseError::ConfigValidation(format!(
                "layout.floating margins must be in 0..=400 (got {}x{})",
                fl.margin_x, fl.margin_y
            )));
        }
        if !(640..=7680).contains(&fl.max_canvas_width) {
            return Err(ShowcaseError::ConfigValidation(format!(
                "layout.floating.max_canvas_width must be in 640..=7680 (got {})",
                fl.max_canvas_width
            )));
        }
        if !(400..=4320).contains(&fl.max_canvas_height) {
            return Err(ShowcaseError::ConfigValidation(format!(
                "layout.floating.max_canvas_height must be in 400..=4320 (got {})",
                fl.max_canvas_height
            )));
        }
        if let Some(mw) = fl.min_window_width {
            if !(180..=1600).contains(&mw) {
                return Err(ShowcaseError::ConfigValidation(format!(
                    "layout.floating.min_window_width must be in 180..=1600 (got {mw})"
                )));
            }
        }
        if let Some(mh) = fl.min_window_height {
            if !(120..=1200).contains(&mh) {
                return Err(ShowcaseError::ConfigValidation(format!(
                    "layout.floating.min_window_height must be in 120..=1200 (got {mh})"
                )));
            }
        }
        if let Some(ratios) = fl.landscape_ratios {
            validate_ratios("layout.floating.landscape_ratios", ratios)?;
        }

        Ok(())
    }

    /// Parse and validate a TOML string, migrating older schemas in-memory without writing to disk.
    pub fn parse_and_migrate(raw: &str) -> Result<(Self, Option<u32>, Vec<String>)> {
        let value: toml::Value = toml::from_str(raw)?;
        let table = value.as_table().ok_or_else(|| {
            ShowcaseError::ConfigValidation("root TOML document must be a table".to_string())
        })?;

        let detected_version = match table.get("schema_version") {
            Some(v) => {
                let n = v.as_integer().ok_or_else(|| {
                    ShowcaseError::ConfigValidation(
                        "schema_version must be an unsigned integer".to_string(),
                    )
                })?;
                u32::try_from(n).map_err(|_| {
                    ShowcaseError::ConfigValidation(format!(
                        "schema_version must be non-negative (got {n})"
                    ))
                })?
            }
            None => 0,
        };

        let mut warnings = Vec::new();
        let (config, migrated_from) = match detected_version {
            0 => {
                let migrated = migrate_v0_to_v1(table)?;
                (migrated, Some(0))
            }
            CURRENT_SCHEMA_VERSION => {
                let cfg: Self = toml::from_str(raw)?;
                (cfg, None)
            }
            future if future > CURRENT_SCHEMA_VERSION => {
                warnings.push(format!(
                    "configuration schema_version={future} is newer than supported v{CURRENT_SCHEMA_VERSION}; unknown keys were ignored"
                ));
                let cfg: Self = toml::from_str(raw)?;
                (cfg, None)
            }
            other => {
                return Err(ShowcaseError::ConfigMigration {
                    from: other,
                    reason: format!("no migration path registered for schema v{other}"),
                });
            }
        };

        config.validate()?;
        Ok((config, migrated_from, warnings))
    }

    /// Load configuration from `config_path` if it exists, otherwise return validated defaults.
    /// If `persist_migration` is true and an older schema is detected, writes a timestamped backup
    /// into `backups_dir` and atomically persists the migrated `v1` config.
    pub fn load_or_default(
        config_path: &Path,
        backups_dir: &Path,
        persist_migration: bool,
    ) -> Result<LoadReport> {
        if !config_path.exists() {
            info!(path = %config_path.display(), "config file absent; using built-in defaults");
            return Ok(LoadReport {
                config: Self::default(),
                source_path: None,
                migrated_from: None,
                backup_path: None,
                warnings: Vec::new(),
            });
        }

        let raw = fs::read_to_string(config_path).map_err(|source| ShowcaseError::ConfigRead {
            path: config_path.to_path_buf(),
            source,
        })?;

        let (config, migrated_from, warnings) = Self::parse_and_migrate(&raw)?;
        for warning in &warnings {
            warn!("{warning}");
        }

        let mut backup_path = None;
        if let Some(old_ver) = migrated_from {
            if persist_migration {
                let bpath = write_backup(backups_dir, old_ver, &raw)?;
                config.write_atomic(config_path)?;
                info!(
                    from = old_ver,
                    to = CURRENT_SCHEMA_VERSION,
                    backup = %bpath.display(),
                    "migrated configuration schema and persisted backup"
                );
                backup_path = Some(bpath);
            }
        }

        Ok(LoadReport {
            config,
            source_path: Some(config_path.to_path_buf()),
            migrated_from,
            backup_path,
            warnings,
        })
    }

    /// Serialize to pretty TOML and atomically replace `path` using a PID-unique
    /// sibling temporary file flushed with `sync_all()` before rename.
    pub fn write_atomic(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|source| ShowcaseError::ConfigWrite {
            path: parent.to_path_buf(),
            source,
        })?;
        let body = toml::to_string_pretty(self)?;
        let stem = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config.toml");
        let seq = TEMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".{stem}.{}.{seq}.tmp", std::process::id()));
        let write_res = (|| -> std::io::Result<()> {
            let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            f.write_all(body.as_bytes())?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(source) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(ShowcaseError::ConfigWrite { path: tmp, source });
        }
        if let Err(source) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(ShowcaseError::ConfigWrite {
                path: path.to_path_buf(),
                source,
            });
        }
        Ok(())
    }
}

/// Migrate unversioned / v0 flat configuration tables to schema v1 cleanly without data loss.
fn migrate_v0_to_v1(table: &toml::map::Map<String, toml::Value>) -> Result<Config> {
    let mut cfg = Config::default();

    if let Some(single) = table.get("single_mode").and_then(toml::Value::as_bool) {
        cfg.mode = if single {
            LaunchMode::Single
        } else {
            LaunchMode::Multi
        };
    }

    if let Some(mode_str) = table.get("mode").and_then(toml::Value::as_str) {
        cfg.mode = match mode_str {
            "single" => LaunchMode::Single,
            "multi" => LaunchMode::Multi,
            other => {
                return Err(ShowcaseError::ConfigMigration {
                    from: 0,
                    reason: format!("unknown legacy mode '{other}'"),
                });
            }
        };
    }

    if let Some(opacity) = table.get("opacity") {
        if let Some(s) = opacity.as_str() {
            if s.eq_ignore_ascii_case("inherit") {
                cfg.theme.opacity = OpacitySetting::Inherit;
            } else {
                return Err(ShowcaseError::ConfigMigration {
                    from: 0,
                    reason: format!("invalid legacy opacity '{s}'"),
                });
            }
        } else if let Some(f) = opacity.as_float() {
            #[allow(clippy::cast_possible_truncation)]
            {
                cfg.theme.opacity = OpacitySetting::Fixed(f as f32);
            }
        } else if let Some(i) = opacity.as_integer() {
            #[allow(clippy::cast_precision_loss)]
            {
                cfg.theme.opacity = OpacitySetting::Fixed(i as f32);
            }
        }
    }

    if let Some(theme_mode) = table.get("theme_mode").and_then(toml::Value::as_str) {
        cfg.theme.mode = match theme_mode {
            "auto" => ThemeMode::Auto,
            "end4dots" => ThemeMode::End4Dots,
            "standalone" => ThemeMode::Standalone,
            other => {
                return Err(ShowcaseError::ConfigMigration {
                    from: 0,
                    reason: format!("unknown legacy theme_mode '{other}'"),
                });
            }
        };
    }

    if let Some(use_24h) = table.get("clock_24h").and_then(toml::Value::as_bool) {
        cfg.clock.format_24h = use_24h;
    }

    if let Some(power_save) = table.get("power_save").and_then(toml::Value::as_bool) {
        cfg.power.enabled = power_save;
    }

    if let Some(quotes) = table.get("quotes_file").and_then(toml::Value::as_str) {
        if !quotes.trim().is_empty() {
            cfg.fastfetch.quotes_file = Some(PathBuf::from(quotes));
        }
    }

    cfg.schema_version = CURRENT_SCHEMA_VERSION;
    Ok(cfg)
}

fn write_backup(backups_dir: &Path, old_version: u32, content: &str) -> Result<PathBuf> {
    fs::create_dir_all(backups_dir).map_err(|source| ShowcaseError::ConfigWrite {
        path: backups_dir.to_path_buf(),
        source,
    })?;
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let backup_path = backups_dir.join(format!("config.v{old_version}.{ts}.toml.bak"));
    fs::write(&backup_path, content).map_err(|source| ShowcaseError::ConfigWrite {
        path: backup_path.clone(),
        source,
    })?;
    Ok(backup_path)
}

fn validate_ratios(prefix: &str, ratios: LandscapeRatios) -> Result<()> {
    for (name, val) in [
        ("left_col", ratios.left_col),
        ("top_left", ratios.top_left),
        ("top_right", ratios.top_right),
        ("bottom_right_left", ratios.bottom_right_left),
    ] {
        if !val.is_finite() || !(0.15..=0.85).contains(&val) {
            return Err(ShowcaseError::ConfigValidation(format!(
                "{prefix}.{name} must be between 0.15 and 0.85 (got {val})"
            )));
        }
    }
    Ok(())
}

fn is_valid_hex_color(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_matches_finalized_decisions_and_is_valid() {
        let cfg = Config::default();
        cfg.validate().expect("default config must be valid");
        assert_eq!(cfg.schema_version, 1);
        assert_eq!(cfg.mode, LaunchMode::Multi);
        assert_eq!(cfg.layout.overflow_policy, OverflowPolicy::Drop);
        assert_eq!(
            cfg.layout.non_dwindle_policy,
            NonDwindlePolicy::FallbackSingle
        );
        assert_eq!(cfg.theme.mode, ThemeMode::Auto);
        assert_eq!(cfg.theme.opacity, OpacitySetting::Inherit);
        assert_eq!(cfg.components.enabled.len(), 5);
    }

    #[test]
    fn validation_rejects_bad_opacity_and_duplicates() {
        let mut cfg = Config::default();
        cfg.theme.opacity = OpacitySetting::Fixed(1.5);
        assert!(matches!(
            cfg.validate(),
            Err(ShowcaseError::ConfigValidation(_))
        ));

        let mut cfg2 = Config::default();
        cfg2.components.enabled = vec![ComponentId::Clock, ComponentId::Clock];
        assert!(matches!(
            cfg2.validate(),
            Err(ShowcaseError::ConfigValidation(_))
        ));
    }

    #[test]
    fn validation_rejects_inverted_cava_fps_and_bad_hex() {
        let mut cfg = Config::default();
        cfg.power.cava_active_fps = 10;
        cfg.power.cava_powersave_fps = 20;
        assert!(matches!(
            cfg.validate(),
            Err(ShowcaseError::ConfigValidation(_))
        ));

        let mut cfg2 = Config::default();
        cfg2.theme
            .custom_colors
            .insert("primary".to_string(), "not-a-hex".to_string());
        assert!(matches!(
            cfg2.validate(),
            Err(ShowcaseError::ConfigValidation(_))
        ));
    }
}
