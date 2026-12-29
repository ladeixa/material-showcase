use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::DeserializeOwned;
use tracing::debug;

use crate::error::{Result, ShowcaseError};
use crate::hyprland::events::EventStream;
use crate::hyprland::types::{
    Client, CssGaps, HyprlandLayoutOptions, HyprlandProtocol, HyprlandVersion, Monitor,
    OptionValue, VersionInfo, Workspace,
};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(2);

/// Resolved Unix domain socket paths for a Hyprland instance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HyprlandSockets {
    pub command_socket: PathBuf,
    pub event_socket: PathBuf,
}

impl HyprlandSockets {
    /// Resolve `.socket.sock` and `.socket2.sock` from `XDG_RUNTIME_DIR` and
    /// `HYPRLAND_INSTANCE_SIGNATURE`.
    pub fn from_env() -> Result<Self> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Hermetic resolver accepting a custom environment lookup function.
    pub fn from_lookup<F>(lookup: F) -> Result<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        let runtime_dir = lookup("XDG_RUNTIME_DIR")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or(ShowcaseError::HyprlandEnvMissing {
                var: "XDG_RUNTIME_DIR",
            })?;
        let signature = lookup("HYPRLAND_INSTANCE_SIGNATURE")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or(ShowcaseError::HyprlandEnvMissing {
                var: "HYPRLAND_INSTANCE_SIGNATURE",
            })?;

        let base = PathBuf::from(runtime_dir).join("hypr").join(signature);
        Ok(Self {
            command_socket: base.join(".socket.sock"),
            event_socket: base.join(".socket2.sock"),
        })
    }

    #[must_use]
    pub fn new(command_socket: PathBuf, event_socket: PathBuf) -> Self {
        Self {
            command_socket,
            event_socket,
        }
    }
}

/// High-level compositor dispatch commands formatted transparently for either
/// Hyprland `<0.55` (`hyprlang`) or `>=0.55` (`hl.dsp.*` Lua API).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchCommand {
    FocusWindow(String),
    CloseWindow(String),
    LayoutMsg(String),
    ToggleFloat(String),
    SetFloating(String),
    ResizeWindowExact {
        address: String,
        width: i32,
        height: i32,
    },
    MoveWindowExact {
        address: String,
        x: i32,
        y: i32,
    },
    MoveWindowSilent {
        workspace: String,
        address: String,
    },
    FocusWorkspace(String),
    ToggleGroup,
}

impl DispatchCommand {
    /// Render the wire payload sent over `.socket.sock` (`dispatch ...`).
    #[must_use]
    pub fn format_wire(&self, protocol: HyprlandProtocol) -> String {
        match protocol {
            HyprlandProtocol::LuaApi => match self {
                Self::FocusWindow(addr) => {
                    format!(
                        r#"dispatch hl.dsp.focus({{ window = "address:{}" }})"#,
                        escape_lua(addr)
                    )
                }
                Self::CloseWindow(addr) => {
                    format!(
                        r#"dispatch hl.dsp.window.close({{ window = "address:{}" }})"#,
                        escape_lua(addr)
                    )
                }
                Self::LayoutMsg(msg) => {
                    format!(r#"dispatch hl.dsp.layout("{}")"#, escape_lua(msg))
                }
                Self::ToggleFloat(addr) => {
                    format!(
                        r#"dispatch hl.dsp.window.float({{ action = "toggle", window = "address:{}" }})"#,
                        escape_lua(addr)
                    )
                }
                Self::SetFloating(addr) => {
                    format!(
                        r#"dispatch hl.dsp.window.float({{ action = "set", window = "address:{}" }})"#,
                        escape_lua(addr)
                    )
                }
                Self::ResizeWindowExact {
                    address,
                    width,
                    height,
                } => {
                    format!(
                        r#"dispatch hl.dsp.window.resize({{ x = {width}, y = {height}, relative = false, window = "address:{}" }})"#,
                        escape_lua(address)
                    )
                }
                Self::MoveWindowExact { address, x, y } => {
                    format!(
                        r#"dispatch hl.dsp.window.move({{ x = {x}, y = {y}, relative = false, window = "address:{}" }})"#,
                        escape_lua(address)
                    )
                }
                Self::MoveWindowSilent { workspace, address } => {
                    format!(
                        r#"dispatch hl.dsp.window.move({{ workspace = "{}", window = "address:{}", follow = false }})"#,
                        escape_lua(workspace),
                        escape_lua(address)
                    )
                }
                Self::FocusWorkspace(ws) => {
                    format!(
                        r#"dispatch hl.dsp.focus({{ workspace = "{}" }})"#,
                        escape_lua(ws)
                    )
                }
                Self::ToggleGroup => "dispatch hl.dsp.group.toggle()".to_string(),
            },
            HyprlandProtocol::LegacyHyprlang => match self {
                Self::FocusWindow(addr) => format!("dispatch focuswindow address:{addr}"),
                Self::CloseWindow(addr) => format!("dispatch closewindow address:{addr}"),
                Self::LayoutMsg(msg) => format!("dispatch layoutmsg {msg}"),
                Self::ToggleFloat(addr) => format!("dispatch togglefloating address:{addr}"),
                Self::SetFloating(addr) => format!("dispatch setfloating address:{addr}"),
                Self::ResizeWindowExact {
                    address,
                    width,
                    height,
                } => format!("dispatch resizewindowpixel exact {width} {height},address:{address}"),
                Self::MoveWindowExact { address, x, y } => {
                    format!("dispatch movewindowpixel exact {x} {y},address:{address}")
                }
                Self::MoveWindowSilent { workspace, address } => {
                    format!("dispatch movetoworkspacesilent {workspace},address:{address}")
                }
                Self::FocusWorkspace(ws) => format!("dispatch workspace {ws}"),
                Self::ToggleGroup => "dispatch togglegroup".to_string(),
            },
        }
    }
}

fn escape_lua(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '\\' => out.push_str(r"\\"),
            '"' => out.push_str(r#"\""#),
            '\n' => out.push_str(r"\n"),
            '\r' => out.push_str(r"\r"),
            '\0' => {}
            other => out.push(other),
        }
    }
    out
}

/// Native Unix-socket Hyprland IPC client (zero `hyprctl` subprocesses).
#[derive(Debug, Clone)]
pub struct HyprlandClient {
    sockets: HyprlandSockets,
    version: HyprlandVersion,
    protocol: HyprlandProtocol,
    timeout: Duration,
}

impl HyprlandClient {
    /// Connect using environment variables and auto-negotiate Hyprland protocol version via `j/version`.
    pub fn connect_from_env() -> Result<Self> {
        let sockets = HyprlandSockets::from_env()?;
        Self::connect(sockets)
    }

    /// Connect to explicit socket paths and negotiate version/protocol immediately.
    pub fn connect(sockets: HyprlandSockets) -> Result<Self> {
        let raw = send_command(&sockets.command_socket, "j/version", DEFAULT_TIMEOUT)?;
        let info: VersionInfo =
            serde_json::from_str(&raw).map_err(|source| ShowcaseError::HyprlandJson {
                command: "j/version".to_string(),
                source,
            })?;
        let version = info.parsed_version()?;
        let protocol = version.protocol()?;
        debug!(%version, ?protocol, "negotiated Hyprland IPC protocol");
        Ok(Self {
            sockets,
            version,
            protocol,
            timeout: DEFAULT_TIMEOUT,
        })
    }

    #[must_use]
    pub fn version(&self) -> HyprlandVersion {
        self.version
    }

    #[must_use]
    pub fn protocol(&self) -> HyprlandProtocol {
        self.protocol
    }

    #[must_use]
    pub fn sockets(&self) -> &HyprlandSockets {
        &self.sockets
    }

    pub fn version_info(&self) -> Result<VersionInfo> {
        self.query_json("j/version")
    }

    pub fn monitors(&self) -> Result<Vec<Monitor>> {
        self.query_json("j/monitors")
    }

    pub fn active_workspace(&self) -> Result<Workspace> {
        self.query_json("j/activeworkspace")
    }

    pub fn clients(&self) -> Result<Vec<Client>> {
        self.query_json("j/clients")
    }

    /// Returns `Ok(None)` when no window is focused (Hyprland returns `{}`).
    pub fn active_window(&self) -> Result<Option<Client>> {
        let client: Client = self.query_json("j/activewindow")?;
        if client.address.is_empty() {
            Ok(None)
        } else {
            Ok(Some(client))
        }
    }

    pub fn get_option(&self, option: &str) -> Result<OptionValue> {
        let cmd = format!("j/getoption {option}");
        self.query_json(&cmd)
    }

    /// Fetch exact Hyprland gap, border, and default layout options needed by the layout engine.
    pub fn layout_options(&self) -> Result<HyprlandLayoutOptions> {
        let gaps_in = CssGaps::from_option(&self.get_option("general:gaps_in")?)?;
        let gaps_out = CssGaps::from_option(&self.get_option("general:gaps_out")?)?;
        let border_opt = self.get_option("general:border_size")?;
        let border_size = border_opt
            .int
            .and_then(|v| i32::try_from(v).ok())
            .ok_or_else(|| ShowcaseError::HyprlandOptionFormat {
                option: "general:border_size".to_string(),
                reason: "expected integer value".to_string(),
            })?;
        let layout_opt = self.get_option("general:layout")?;
        let default_layout = layout_opt.str.unwrap_or_else(|| "dwindle".to_string());

        Ok(HyprlandLayoutOptions {
            gaps_in,
            gaps_out,
            border_size,
            default_layout,
        })
    }

    /// Execute a version-adapted dispatcher command and validate that Hyprland replied `"ok"`.
    pub fn dispatch(&self, cmd: &DispatchCommand) -> Result<()> {
        let wire = cmd.format_wire(self.protocol);
        debug!(wire = %wire, "sending Hyprland dispatch");
        let reply = send_command(&self.sockets.command_socket, &wire, self.timeout)?;
        let trimmed = reply.trim();
        if trimmed == "ok" {
            Ok(())
        } else {
            Err(ShowcaseError::HyprlandCommandFailed {
                command: wire,
                response: trimmed.to_string(),
            })
        }
    }

    /// Issue a raw `keyword <name> <value>` request over `.socket.sock`.
    pub fn keyword(&self, name: &str, value: &str) -> Result<()> {
        let wire = format!("keyword {name} {value}");
        debug!(wire = %wire, "sending Hyprland keyword");
        let reply = send_command(&self.sockets.command_socket, &wire, self.timeout)?;
        let trimmed = reply.trim();
        if trimmed == "ok" {
            Ok(())
        } else {
            Err(ShowcaseError::HyprlandCommandFailed {
                command: wire,
                response: trimmed.to_string(),
            })
        }
    }

    /// Execute a Lua snippet on Hyprland `>= 0.55` via `eval <code>`.
    pub fn eval_lua(&self, code: &str) -> Result<()> {
        let wire = format!("eval {code}");
        debug!(wire = %wire, "sending Hyprland eval");
        let reply = send_command(&self.sockets.command_socket, &wire, self.timeout)?;
        let trimmed = reply.trim();
        if trimmed == "ok" || trimmed.is_empty() {
            Ok(())
        } else {
            Err(ShowcaseError::HyprlandCommandFailed {
                command: wire,
                response: trimmed.to_string(),
            })
        }
    }

    /// Apply a workspace-scoped layout rule across both Hyprland `<0.55` (`keyword`)
    /// and `>=0.55` (`keyword` with `eval hl.workspace_rule(...)` fallback).
    pub fn set_workspace_layout(&self, workspace_id: i32, layout: &str) -> Result<()> {
        let clean_layout = escape_lua(layout);
        match self.protocol {
            HyprlandProtocol::LegacyHyprlang => {
                self.keyword("workspace", &format!("{workspace_id}, layout:{layout}"))
            }
            HyprlandProtocol::LuaApi => {
                if self
                    .keyword("workspace", &format!("{workspace_id}, layout:{layout}"))
                    .is_ok()
                {
                    return Ok(());
                }
                let lua = format!(
                    r#"hl.workspace_rule({{ workspace = "{workspace_id}", layout = "{clean_layout}" }})"#
                );
                self.eval_lua(&lua)
            }
        }
    }

    /// Open a streaming connection to `.socket2.sock`.
    pub fn open_event_stream(&self, read_timeout: Option<Duration>) -> Result<EventStream> {
        EventStream::connect(&self.sockets.event_socket, read_timeout)
    }

    fn query_json<T: DeserializeOwned>(&self, command: &str) -> Result<T> {
        let raw = send_command(&self.sockets.command_socket, command, self.timeout)?;
        serde_json::from_str(&raw).map_err(|source| ShowcaseError::HyprlandJson {
            command: command.to_string(),
            source,
        })
    }
}

fn send_command(socket_path: &Path, command: &str, timeout: Duration) -> Result<String> {
    let mut stream = UnixStream::connect(socket_path).map_err(|source| {
        ShowcaseError::HyprlandSocketUnavailable {
            path: socket_path.to_path_buf(),
            source,
        }
    })?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|source| ShowcaseError::HyprlandIo {
            path: socket_path.to_path_buf(),
            source,
        })?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|source| ShowcaseError::HyprlandIo {
            path: socket_path.to_path_buf(),
            source,
        })?;

    stream
        .write_all(command.as_bytes())
        .map_err(|source| ShowcaseError::HyprlandIo {
            path: socket_path.to_path_buf(),
            source,
        })?;
    stream.flush().map_err(|source| ShowcaseError::HyprlandIo {
        path: socket_path.to_path_buf(),
        source,
    })?;
    let _ = stream.shutdown(std::net::Shutdown::Write);

    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|source| ShowcaseError::HyprlandIo {
            path: socket_path.to_path_buf(),
            source,
        })?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dispatch_formats_match_both_protocols() {
        let close = DispatchCommand::CloseWindow("0x55b4303410c0".to_string());
        assert_eq!(
            close.format_wire(HyprlandProtocol::LuaApi),
            r#"dispatch hl.dsp.window.close({ window = "address:0x55b4303410c0" })"#
        );
        assert_eq!(
            close.format_wire(HyprlandProtocol::LegacyHyprlang),
            "dispatch closewindow address:0x55b4303410c0"
        );

        let mv = DispatchCommand::MoveWindowSilent {
            workspace: "8".to_string(),
            address: "0xabc".to_string(),
        };
        assert_eq!(
            mv.format_wire(HyprlandProtocol::LuaApi),
            r#"dispatch hl.dsp.window.move({ workspace = "8", window = "address:0xabc", follow = false })"#
        );
        assert_eq!(
            mv.format_wire(HyprlandProtocol::LegacyHyprlang),
            "dispatch movetoworkspacesilent 8,address:0xabc"
        );
    }

    #[test]
    fn lua_escaping_prevents_quote_breakout() {
        let cmd = DispatchCommand::LayoutMsg(r#"splitratio "+0.04""#.to_string());
        assert_eq!(
            cmd.format_wire(HyprlandProtocol::LuaApi),
            r#"dispatch hl.dsp.layout("splitratio \"+0.04\"")"#
        );
    }
}
