use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::{Result, ShowcaseError};

/// Typed representation of Hyprland `.socket2.sock` `EVENT>>DATA` messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HyprlandEvent {
    Workspace {
        name: String,
    },
    WorkspaceV2 {
        id: i32,
        name: String,
    },
    FocusedMon {
        monitor: String,
        workspace: String,
    },
    FocusedMonV2 {
        monitor: String,
        workspace_id: i32,
    },
    ActiveSpecial {
        workspace: String,
        monitor: String,
    },
    ActiveSpecialV2 {
        workspace_id: Option<i32>,
        workspace: String,
        monitor: String,
    },
    OpenWindow {
        address: String,
        workspace: String,
        class: String,
        title: String,
    },
    CloseWindow {
        address: String,
    },
    MoveWindow {
        address: String,
        workspace: String,
    },
    MoveWindowV2 {
        address: String,
        workspace_id: i32,
        workspace_name: String,
    },
    MoveWorkspace {
        workspace: String,
        monitor: String,
    },
    MoveWorkspaceV2 {
        workspace_id: i32,
        workspace_name: String,
        monitor: String,
    },
    MonitorAdded {
        name: String,
    },
    MonitorRemoved {
        name: String,
    },
    ConfigReloaded,
    Other {
        event: String,
        data: String,
    },
}

impl HyprlandEvent {
    /// Parse a single newline-stripped `EVENT>>DATA` line from `.socket2.sock`.
    #[must_use]
    pub fn parse_line(line: &str) -> Option<Self> {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let (event, data) = trimmed.split_once(">>")?;

        let parsed = match event {
            "workspace" => Self::Workspace {
                name: data.to_string(),
            },
            "workspacev2" => {
                let (id_str, name) = data.split_once(',')?;
                Self::WorkspaceV2 {
                    id: id_str.parse().ok()?,
                    name: name.to_string(),
                }
            }
            "focusedmon" => {
                let (monitor, workspace) = data.split_once(',')?;
                Self::FocusedMon {
                    monitor: monitor.to_string(),
                    workspace: workspace.to_string(),
                }
            }
            "focusedmonv2" => {
                let (monitor, id_str) = data.split_once(',')?;
                Self::FocusedMonV2 {
                    monitor: monitor.to_string(),
                    workspace_id: id_str.parse().ok()?,
                }
            }
            "activespecial" => {
                let (workspace, monitor) = data.split_once(',')?;
                Self::ActiveSpecial {
                    workspace: workspace.to_string(),
                    monitor: monitor.to_string(),
                }
            }
            "activespecialv2" => {
                let mut parts = data.splitn(3, ',');
                let id_str = parts.next()?;
                let workspace = parts.next()?;
                let monitor = parts.next()?;
                Self::ActiveSpecialV2 {
                    workspace_id: id_str.parse().ok(),
                    workspace: workspace.to_string(),
                    monitor: monitor.to_string(),
                }
            }
            "openwindow" | "closewindow" | "movewindow" | "movewindowv2" => {
                parse_window_event(event, data)?
            }
            "moveworkspace" => {
                let (workspace, monitor) = data.split_once(',')?;
                Self::MoveWorkspace {
                    workspace: workspace.to_string(),
                    monitor: monitor.to_string(),
                }
            }
            "moveworkspacev2" => {
                let mut parts = data.splitn(3, ',');
                let workspace_id = parts.next()?.parse().ok()?;
                let workspace_name = parts.next()?.to_string();
                let monitor = parts.next()?.to_string();
                Self::MoveWorkspaceV2 {
                    workspace_id,
                    workspace_name,
                    monitor,
                }
            }
            "monitoradded" => Self::MonitorAdded {
                name: data.to_string(),
            },
            "monitoraddedv2" => Self::MonitorAdded {
                name: parse_monitor_v2_name(data)?,
            },
            "monitorremoved" => Self::MonitorRemoved {
                name: data.to_string(),
            },
            "monitorremovedv2" => Self::MonitorRemoved {
                name: parse_monitor_v2_name(data)?,
            },
            "configreloaded" => Self::ConfigReloaded,
            _ => Self::Other {
                event: event.to_string(),
                data: data.to_string(),
            },
        };

        Some(parsed)
    }
}

fn parse_window_event(event: &str, data: &str) -> Option<HyprlandEvent> {
    match event {
        "openwindow" => {
            let mut parts = data.splitn(4, ',');
            let address = normalize_addr(parts.next()?);
            let workspace = parts.next()?.to_string();
            let class = parts.next()?.to_string();
            let title = parts.next().unwrap_or_default().to_string();
            Some(HyprlandEvent::OpenWindow {
                address,
                workspace,
                class,
                title,
            })
        }
        "closewindow" => Some(HyprlandEvent::CloseWindow {
            address: normalize_addr(data),
        }),
        "movewindow" => {
            let (addr, workspace) = data.split_once(',')?;
            Some(HyprlandEvent::MoveWindow {
                address: normalize_addr(addr),
                workspace: workspace.to_string(),
            })
        }
        "movewindowv2" => {
            let mut parts = data.splitn(3, ',');
            let address = normalize_addr(parts.next()?);
            let workspace_id = parts.next()?.parse().ok()?;
            let workspace_name = parts.next().unwrap_or_default().to_string();
            Some(HyprlandEvent::MoveWindowV2 {
                address,
                workspace_id,
                workspace_name,
            })
        }
        _ => None,
    }
}

fn parse_monitor_v2_name(data: &str) -> Option<String> {
    let mut parts = data.splitn(3, ',');
    let _id = parts.next()?;
    Some(parts.next()?.to_string())
}

fn normalize_addr(raw: &str) -> String {
    raw.trim().trim_start_matches("0x").to_string()
}

/// Line-buffered event reader over Hyprland's `.socket2.sock`.
pub struct EventStream {
    path: PathBuf,
    reader: BufReader<UnixStream>,
    buf: String,
}

impl EventStream {
    pub fn connect(path: &Path, read_timeout: Option<Duration>) -> Result<Self> {
        let stream = UnixStream::connect(path).map_err(|source| {
            ShowcaseError::HyprlandSocketUnavailable {
                path: path.to_path_buf(),
                source,
            }
        })?;
        stream
            .set_read_timeout(read_timeout)
            .map_err(|source| ShowcaseError::HyprlandIo {
                path: path.to_path_buf(),
                source,
            })?;
        Ok(Self {
            path: path.to_path_buf(),
            reader: BufReader::new(stream),
            buf: String::new(),
        })
    }

    /// Read the next parsed event. Returns `Ok(None)` on clean EOF.
    /// Timeout errors (`WouldBlock` / `TimedOut`) propagate as `ShowcaseError::HyprlandIo`.
    pub fn next_event(&mut self) -> Result<Option<HyprlandEvent>> {
        loop {
            self.buf.clear();
            let bytes = self.reader.read_line(&mut self.buf).map_err(|source| {
                ShowcaseError::HyprlandIo {
                    path: self.path.clone(),
                    source,
                }
            })?;
            if bytes == 0 {
                return Ok(None);
            }
            if let Some(ev) = HyprlandEvent::parse_line(&self.buf) {
                return Ok(Some(ev));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_core_socket2_events() {
        assert_eq!(
            HyprlandEvent::parse_line("workspacev2>>7,7\n"),
            Some(HyprlandEvent::WorkspaceV2 {
                id: 7,
                name: "7".to_string()
            })
        );
        assert_eq!(
            HyprlandEvent::parse_line("openwindow>>55b4303410c0,7,showcase-clock,Material 3 Clock"),
            Some(HyprlandEvent::OpenWindow {
                address: "55b4303410c0".to_string(),
                workspace: "7".to_string(),
                class: "showcase-clock".to_string(),
                title: "Material 3 Clock".to_string(),
            })
        );
        assert_eq!(
            HyprlandEvent::parse_line("movewindowv2>>0x55b4303410c0,8,8"),
            Some(HyprlandEvent::MoveWindowV2 {
                address: "55b4303410c0".to_string(),
                workspace_id: 8,
                workspace_name: "8".to_string(),
            })
        );
        assert_eq!(
            HyprlandEvent::parse_line("monitoraddedv2>>1,DP-1,LG UltraWide"),
            Some(HyprlandEvent::MonitorAdded {
                name: "DP-1".to_string()
            })
        );
        assert_eq!(
            HyprlandEvent::parse_line("configreloaded>>"),
            Some(HyprlandEvent::ConfigReloaded)
        );
    }
}
