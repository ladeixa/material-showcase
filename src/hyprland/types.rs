use std::fmt;

use serde::de::{self, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::{Result, ShowcaseError};

/// Minimum Hyprland release supported by our JSON IPC + dispatcher protocol.
pub const MIN_SUPPORTED_MINOR: u32 = 35;
/// First Hyprland release where native embedded Lua dispatchers (`hl.dsp.*`) replaced `hyprlang`.
pub const LUA_API_MINOR: u32 = 55;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct HyprlandVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl fmt::Display for HyprlandVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HyprlandProtocol {
    /// Hyprland 0.35..0.54 (`focuswindow`, `closewindow`, `layoutmsg`, ...).
    LegacyHyprlang,
    /// Hyprland 0.55+ native Lua API (`hl.dsp.focus(...)`, `hl.dsp.window.close(...)`, ...).
    LuaApi,
}

impl HyprlandVersion {
    /// Parse version strings such as `"0.57.2"`, `"v0.57.2"`, or `"0.45.0-rc1"`.
    pub fn parse(raw: &str) -> Result<Self> {
        let cleaned = raw.trim().trim_start_matches('v');
        let core = cleaned.split(['-', '+', ' ']).next().unwrap_or("").trim();
        let mut parts = core.split('.');
        let major = parts
            .next()
            .and_then(|p| p.parse::<u32>().ok())
            .ok_or_else(|| ShowcaseError::UnsupportedHyprlandVersion {
                version: raw.to_string(),
                reason: "could not parse major version number".to_string(),
            })?;
        let minor = parts
            .next()
            .and_then(|p| p.parse::<u32>().ok())
            .ok_or_else(|| ShowcaseError::UnsupportedHyprlandVersion {
                version: raw.to_string(),
                reason: "could not parse minor version number".to_string(),
            })?;
        let patch = parts
            .next()
            .and_then(|p| p.parse::<u32>().ok())
            .unwrap_or(0);

        Ok(Self {
            major,
            minor,
            patch,
        })
    }

    /// Determine which dispatcher protocol applies for this Hyprland version.
    /// Explicitly rejects versions below 0.35.0 rather than silently proceeding.
    pub fn protocol(self) -> Result<HyprlandProtocol> {
        if self.major == 0 && self.minor < MIN_SUPPORTED_MINOR {
            return Err(ShowcaseError::UnsupportedHyprlandVersion {
                version: self.to_string(),
                reason: format!("Hyprland >= 0.{MIN_SUPPORTED_MINOR}.0 is required"),
            });
        }
        if self.major > 0 || self.minor >= LUA_API_MINOR {
            Ok(HyprlandProtocol::LuaApi)
        } else {
            Ok(HyprlandProtocol::LegacyHyprlang)
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct VersionInfo {
    pub branch: String,
    pub commit: String,
    pub version: String,
    pub tag: String,
    pub dirty: bool,
    #[serde(rename = "buildAquamarine")]
    pub build_aquamarine: Option<String>,
    #[serde(rename = "buildHyprlang")]
    pub build_hyprlang: Option<String>,
    pub flags: Vec<String>,
}

impl VersionInfo {
    /// Resolve semantic version preferring `version`, falling back to `tag` then `branch`.
    pub fn parsed_version(&self) -> Result<HyprlandVersion> {
        for candidate in [&self.version, &self.tag, &self.branch] {
            if !candidate.trim().is_empty() {
                if let Ok(ver) = HyprlandVersion::parse(candidate) {
                    return Ok(ver);
                }
            }
        }
        Err(ShowcaseError::UnsupportedHyprlandVersion {
            version: format!(
                "version='{}' tag='{}' branch='{}'",
                self.version, self.tag, self.branch
            ),
            reason: "Hyprland version response did not contain a parseable semantic version"
                .to_string(),
        })
    }
}

/// Workspace reference embedded in `Monitor` and `Client` payloads.
/// Note: Hyprland 0.57.2 omits `id` on an inactive `specialWorkspace`, so `id` is `Option<i32>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct WorkspaceRef {
    pub id: Option<i32>,
    pub name: String,
    pub address: Option<String>,
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

impl WorkspaceRef {
    /// Returns the active numeric workspace ID if this reference points to a real workspace.
    #[must_use]
    pub fn active_id(&self) -> Option<i32> {
        self.id.filter(|&id| id != 0)
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Monitor {
    pub id: i64,
    pub name: String,
    pub description: String,
    pub width: i32,
    pub height: i32,
    #[serde(rename = "refreshRate")]
    pub refresh_rate: f64,
    pub x: i32,
    pub y: i32,
    #[serde(rename = "activeWorkspace")]
    pub active_workspace: WorkspaceRef,
    #[serde(rename = "specialWorkspace")]
    pub special_workspace: WorkspaceRef,
    /// `[left, top, right, bottom]` reserved screen insets in logical pixels.
    pub reserved: [i32; 4],
    pub scale: f64,
    pub transform: u8,
    pub focused: bool,
    pub disabled: bool,
    #[serde(rename = "mirrorOf")]
    pub mirror_of: String,
}

impl Monitor {
    /// Positive HiDPI scale factor, defaulting to `1.0` if missing or non-positive.
    #[must_use]
    pub fn effective_scale(&self) -> f64 {
        if self.scale.is_finite() && self.scale > 0.0 {
            self.scale
        } else {
            1.0
        }
    }

    /// Logical width and height after applying 90°/270° transform rotation and HiDPI scale.
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn logical_dimensions(&self) -> (i32, i32) {
        let (phys_w, phys_h) = if self.transform % 2 == 1 {
            (self.height, self.width)
        } else {
            (self.width, self.height)
        };
        let scale = self.effective_scale();
        let w = (f64::from(phys_w) / scale).floor() as i32;
        let h = (f64::from(phys_h) / scale).floor() as i32;
        (w.max(0), h.max(0))
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Workspace {
    pub id: i32,
    pub name: String,
    pub monitor: String,
    #[serde(rename = "monitorID")]
    pub monitor_id: Option<i64>,
    pub windows: u32,
    pub hasfullscreen: bool,
    pub lastwindow: String,
    pub lastwindowtitle: String,
    #[serde(rename = "tiledLayout")]
    pub tiled_layout: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct Client {
    pub address: String,
    pub mapped: bool,
    pub hidden: bool,
    pub at: [i32; 2],
    pub size: [i32; 2],
    pub workspace: WorkspaceRef,
    pub floating: bool,
    pub monitor: Option<i64>,
    pub class: String,
    pub title: String,
    #[serde(rename = "initialClass")]
    pub initial_class: String,
    #[serde(rename = "initialTitle")]
    pub initial_title: String,
    pub pid: i32,
    pub xwayland: bool,
    pub pinned: bool,
    #[serde(deserialize_with = "deserialize_fullscreen_mode")]
    pub fullscreen: u8,
    pub grouped: Vec<String>,
}

fn deserialize_fullscreen_mode<'de, D>(deserializer: D) -> std::result::Result<u8, D::Error>
where
    D: Deserializer<'de>,
{
    struct FullscreenVisitor;

    impl Visitor<'_> for FullscreenVisitor {
        type Value = u8;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a boolean or integer fullscreen state")
        }

        fn visit_bool<E>(self, v: bool) -> std::result::Result<Self::Value, E>
        where
            E: de::Error,
        {
            Ok(u8::from(v))
        }

        fn visit_u64<E>(self, v: u64) -> std::result::Result<Self::Value, E>
        where
            E: de::Error,
        {
            u8::try_from(v).map_err(|_| E::custom(format!("fullscreen value out of range: {v}")))
        }

        fn visit_i64<E>(self, v: i64) -> std::result::Result<Self::Value, E>
        where
            E: de::Error,
        {
            u8::try_from(v).map_err(|_| E::custom(format!("fullscreen value out of range: {v}")))
        }
    }

    deserializer.deserialize_any(FullscreenVisitor)
}

/// Response from `j/getoption <option>`.
/// Handles Hyprland 0.55+ `"css"` field, legacy `<0.55` `"custom"` field, `"int"`, `"float"`, and `"str"`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct OptionValue {
    pub option: String,
    pub int: Option<i64>,
    pub float: Option<f64>,
    pub str: Option<String>,
    pub css: Option<String>,
    pub custom: Option<String>,
    pub set: bool,
}

/// CSS 4-edge gap dimensions (`top`, `right`, `bottom`, `left`) in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CssGaps {
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub left: i32,
}

impl CssGaps {
    /// Parse a Hyprland `general:gaps_in` or `general:gaps_out` `OptionValue`.
    pub fn from_option(opt: &OptionValue) -> Result<Self> {
        if let Some(raw) = opt.css.as_deref().or(opt.custom.as_deref()) {
            return Self::parse_css_str(&opt.option, raw);
        }
        if let Some(val) = opt.int {
            let v = i32::try_from(val).map_err(|_| ShowcaseError::HyprlandOptionFormat {
                option: opt.option.clone(),
                reason: format!("gap integer out of i32 range: {val}"),
            })?;
            return Ok(Self {
                top: v,
                right: v,
                bottom: v,
                left: v,
            });
        }
        Err(ShowcaseError::HyprlandOptionFormat {
            option: opt.option.clone(),
            reason: "option contained neither 'css', 'custom', nor 'int' value".to_string(),
        })
    }

    /// Parse standard CSS 1-, 2-, 3-, or 4-value space/comma-separated gap shorthand.
    pub fn parse_css_str(option_name: &str, raw: &str) -> Result<Self> {
        let nums: std::result::Result<Vec<i32>, _> = raw
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|tok| !tok.is_empty())
            .map(str::parse::<i32>)
            .collect();
        let vals = nums.map_err(|_| ShowcaseError::HyprlandOptionFormat {
            option: option_name.to_string(),
            reason: format!("invalid numeric gap syntax '{raw}'"),
        })?;

        match vals.as_slice() {
            [a] => Ok(Self {
                top: *a,
                right: *a,
                bottom: *a,
                left: *a,
            }),
            [v, h] => Ok(Self {
                top: *v,
                right: *h,
                bottom: *v,
                left: *h,
            }),
            [t, h, b] => Ok(Self {
                top: *t,
                right: *h,
                bottom: *b,
                left: *h,
            }),
            [t, r, b, l] => Ok(Self {
                top: *t,
                right: *r,
                bottom: *b,
                left: *l,
            }),
            _ => Err(ShowcaseError::HyprlandOptionFormat {
                option: option_name.to_string(),
                reason: format!(
                    "expected 1..=4 gap values, got '{}' ({} tokens)",
                    raw,
                    vals.len()
                ),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HyprlandLayoutOptions {
    pub gaps_in: CssGaps,
    pub gaps_out: CssGaps,
    pub border_size: i32,
    pub default_layout: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing_and_protocol_selection() {
        let v57 = HyprlandVersion::parse("v0.57.2").unwrap();
        assert_eq!(
            v57,
            HyprlandVersion {
                major: 0,
                minor: 57,
                patch: 2
            }
        );
        assert_eq!(v57.protocol().unwrap(), HyprlandProtocol::LuaApi);

        let v55 = HyprlandVersion::parse("0.55.0").unwrap();
        assert_eq!(v55.protocol().unwrap(), HyprlandProtocol::LuaApi);

        let v45 = HyprlandVersion::parse("0.45.0-rc1").unwrap();
        assert_eq!(v45.protocol().unwrap(), HyprlandProtocol::LegacyHyprlang);

        let v30 = HyprlandVersion::parse("0.30.0").unwrap();
        assert!(matches!(
            v30.protocol(),
            Err(ShowcaseError::UnsupportedHyprlandVersion { .. })
        ));
    }

    #[test]
    fn css_gaps_parses_all_shorthands() {
        assert_eq!(
            CssGaps::parse_css_str("gaps_out", "5").unwrap(),
            CssGaps {
                top: 5,
                right: 5,
                bottom: 5,
                left: 5
            }
        );
        assert_eq!(
            CssGaps::parse_css_str("gaps_out", "6 12").unwrap(),
            CssGaps {
                top: 6,
                right: 12,
                bottom: 6,
                left: 12
            }
        );
        assert_eq!(
            CssGaps::parse_css_str("gaps_out", "4 8 12").unwrap(),
            CssGaps {
                top: 4,
                right: 8,
                bottom: 12,
                left: 8
            }
        );
        assert_eq!(
            CssGaps::parse_css_str("gaps_out", "1 2 3 4").unwrap(),
            CssGaps {
                top: 1,
                right: 2,
                bottom: 3,
                left: 4
            }
        );
        assert!(CssGaps::parse_css_str("gaps_out", "bad").is_err());
    }
}
