pub mod proc;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use rustix::process::Signal;

use crate::config::PowerConfig;
use crate::hyprland::{Client, Monitor};
use crate::kitty::KittyClient;
use crate::power::proc::{collect_process_tree, send_signal, set_scheduling_policy};

/// Known Wayland window classes belonging to Material 3 Showcase.
pub const SHOWCASE_CLASSES: &[&str] = &[
    "showcase-clock",
    "showcase-fastfetch",
    "showcase-cava",
    "showcase-matrix",
    "showcase-pipes",
    "material-showcase",
];

#[must_use]
pub fn is_showcase_class(class: &str) -> bool {
    SHOWCASE_CLASSES.contains(&class)
}

/// Filter Hyprland clients to only those belonging to Material 3 Showcase.
#[must_use]
pub fn filter_showcase_windows(clients: &[Client]) -> Vec<Client> {
    clients
        .iter()
        .filter(|c| is_showcase_class(&c.class))
        .cloned()
        .collect()
}

/// Multi-monitor safe visibility check: returns `true` iff at least one Showcase window
/// lives on ANY enabled monitor's `activeWorkspace` or active `specialWorkspace`.
#[must_use]
pub fn is_showcase_visible(monitors: &[Monitor], showcase_windows: &[Client]) -> bool {
    let mut visible_ws = HashSet::new();
    for m in monitors {
        if m.disabled {
            continue;
        }
        if let Some(id) = m.active_workspace.active_id() {
            visible_ws.insert(id);
        }
        if let Some(id) = m.special_workspace.active_id() {
            visible_ws.insert(id);
        }
    }

    showcase_windows
        .iter()
        .filter_map(|w| w.workspace.active_id())
        .any(|ws_id| visible_ws.contains(&ws_id))
}

/// Apply active or power-save mode across all tracked showcase processes, Kitty sockets,
/// and runtime power-save flag. Returns the freshly collected process tree.
#[must_use]
pub fn apply_power_mode(
    instance_dir: &Path,
    powersave: bool,
    power_cfg: &PowerConfig,
    windows: &[Client],
    last_tree: &HashMap<u32, String>,
) -> HashMap<u32, String> {
    let roots: Vec<u32> = windows
        .iter()
        .filter_map(|w| u32::try_from(w.pid).ok())
        .collect();
    let mut tree = collect_process_tree(&roots);
    if tree.is_empty() {
        tree.clone_from(last_tree);
    }

    let flag_path = instance_dir.join("powersave");
    if powersave {
        let _ = fs::create_dir_all(instance_dir);
        let _ = fs::write(&flag_path, "1\n");
    } else {
        let _ = fs::remove_file(&flag_path);
    }

    if power_cfg.use_sched_batch {
        set_scheduling_policy(tree.keys().copied(), powersave);
    }

    // Live CMatrix speed throttle (`9` slowest in power-save, `6` normal when active)
    let speed_key = if powersave { "9" } else { "6" };
    send_cmatrix_speed(instance_dir, speed_key);

    // Notify Rust clock, fastfetch-pane, and cava-pane via SIGUSR1 for instant transitions
    signal_showcase_panes(&tree, Signal::USR1);

    tree
}

/// Restore normal interactive scheduling & clear power-save flag unconditionally (called on exit/drop).
pub fn restore_normal_state(
    instance_dir: &Path,
    windows: &[Client],
    last_tree: &HashMap<u32, String>,
    was_powersave: bool,
) {
    let _ = fs::remove_file(instance_dir.join("powersave"));

    let roots: Vec<u32> = windows
        .iter()
        .filter_map(|w| u32::try_from(w.pid).ok())
        .collect();
    let tree = if roots.is_empty() {
        last_tree.clone()
    } else {
        collect_process_tree(&roots)
    };

    if !tree.is_empty() {
        set_scheduling_policy(tree.keys().copied(), false);
        if was_powersave {
            send_cmatrix_speed(instance_dir, "6");
            signal_showcase_panes(&tree, Signal::USR1);
        }
    }
}

fn send_cmatrix_speed(instance_dir: &Path, key: &str) {
    let sock_matrix = instance_dir.join("sock-matrix");
    let sock_single = instance_dir.join("sock-single");
    if sock_matrix.exists() {
        let _ = KittyClient::send_text(&sock_matrix, None, key);
    } else if sock_single.exists() {
        let _ = KittyClient::send_text(&sock_single, Some("title:^Matrix$"), key);
    }
}

/// Select PIDs in `tree` that should receive `signal` (`SIGUSR1` wake or `SIGUSR2` CAVA reload).
#[must_use]
pub fn select_signal_targets(tree: &HashMap<u32, String>, signal: Signal) -> Vec<u32> {
    let mut pids = Vec::new();
    for (&pid, cmd) in tree {
        let is_target = match signal {
            // Signal only the `cava-pane` supervisor so it forwards a single SIGUSR2 to `cava`.
            Signal::USR2 => cmd.contains("cava-pane"),
            _ => {
                cmd.contains(" clock")
                    || cmd.contains("fastfetch-pane")
                    || cmd.contains("cava-pane")
            }
        };
        if is_target {
            pids.push(pid);
        }
    }
    pids.sort_unstable();
    pids
}

/// Deliver a signal (`SIGUSR1` for power-mode wake, `SIGUSR2` for CAVA color reload) to matching panes.
pub fn signal_showcase_panes(tree: &HashMap<u32, String>, signal: Signal) {
    for pid in select_signal_targets(tree, signal) {
        send_signal(pid, signal);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hyprland::WorkspaceRef;

    fn mon(id: i64, active_ws: i32, special_ws: Option<i32>, disabled: bool) -> Monitor {
        Monitor {
            id,
            name: format!("MON-{id}"),
            active_workspace: WorkspaceRef {
                id: Some(active_ws),
                name: active_ws.to_string(),
                ..WorkspaceRef::default()
            },
            special_workspace: WorkspaceRef {
                id: special_ws,
                name: special_ws.map(|s| s.to_string()).unwrap_or_default(),
                ..WorkspaceRef::default()
            },
            disabled,
            ..Monitor::default()
        }
    }

    fn win(class: &str, ws: i32) -> Client {
        Client {
            class: class.to_string(),
            workspace: WorkspaceRef {
                id: Some(ws),
                name: ws.to_string(),
                ..WorkspaceRef::default()
            },
            ..Client::default()
        }
    }

    #[test]
    fn multi_monitor_and_special_workspace_visibility_logic() {
        let wins = vec![win("showcase-clock", 7), win("showcase-cava", 7)];

        // Visible on second monitor even while monitor 0 is on workspace 1!
        let dual = vec![mon(0, 1, None, false), mon(1, 7, None, false)];
        assert!(is_showcase_visible(&dual, &wins));

        // Disabled monitor 1 no longer counts as visible -> enters powersave!
        let disabled = vec![mon(0, 1, None, false), mon(1, 7, None, true)];
        assert!(!is_showcase_visible(&disabled, &wins));

        // Special workspace visibility
        let sp_wins = vec![win("material-showcase", -98)];
        let sp_mons = vec![mon(0, 1, Some(-98), false)];
        assert!(is_showcase_visible(&sp_mons, &sp_wins));
    }
}
