use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use rustix::process::Signal;
use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
use tracing::{debug, info, warn};

use crate::config::{
    ComponentId, Config, FloatingSubprofile, LaunchMode, LayoutConfig, LayoutProfile,
    TiledSubprofile,
};
use crate::error::Result;
use crate::hyprland::{
    Client, CssGaps, HyprlandClient, HyprlandEvent, HyprlandLayoutOptions, Monitor,
};
use crate::layout::{solve_floating_layout, solve_layout, LayoutPlan, TopologyClass, UsableCanvas};
use crate::paths::ShowcasePaths;
use crate::power::proc::InstanceLock;
use crate::power::{
    apply_power_mode, filter_showcase_windows, is_showcase_class, is_showcase_visible,
    restore_normal_state, signal_showcase_panes,
};
use crate::session::{apply_floating_window_geometry, SessionState, DEFAULT_INSTANCE_ID};
use crate::theme::{
    detect_cava_audio_method, load_theme_snapshot, spawn_theme_watcher, sync_kitty_sockets,
    write_cava_config, write_runtime_kitty_theme, End4DotsPaths, ThemeSnapshot,
};

#[derive(Debug)]
enum DaemonMsg {
    HyprEvent(HyprlandEvent),
    ThemeChanged,
}

/// Snapshot of every monitor & compositor metric that affects responsive layout geometry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonitorGeometrySnapshot {
    pub monitor_name: String,
    pub width: i32,
    pub height: i32,
    pub scale_millis: i64,
    pub transform: u8,
    pub reserved: [i32; 4],
    pub gaps_in: CssGaps,
    pub gaps_out: CssGaps,
    pub border_size: i32,
}

impl MonitorGeometrySnapshot {
    #[must_use]
    #[allow(clippy::cast_possible_truncation)]
    pub fn from_monitor(mon: &Monitor, opts: &HyprlandLayoutOptions) -> Self {
        Self {
            monitor_name: mon.name.clone(),
            width: mon.width,
            height: mon.height,
            scale_millis: (mon.effective_scale() * 1000.0).round() as i64,
            transform: mon.transform,
            reserved: mon.reserved,
            gaps_in: opts.gaps_in,
            gaps_out: opts.gaps_out,
            border_size: opts.border_size,
        }
    }
}

/// Decision produced when live monitor geometry, scale, rotation, or gaps change.
/// Always uses quote-preserving relaunch on geometry change so BOTH top-level and nested
/// dwindle splits reconstruct accurately (dwindle `splitratio` can only mutate the focused
/// window's immediate parent node once nested panes exist).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayoutDecision {
    NoChange,
    RelaunchPreservingQuote {
        new_topology: TopologyClass,
        reason: String,
    },
}

/// Pure, unit-testable responsive re-layout decision engine for live monitor/config changes.
#[must_use]
pub fn decide_relayout(
    mode: LaunchMode,
    prev_geom: &MonitorGeometrySnapshot,
    cur_geom: &MonitorGeometrySnapshot,
    prev_plan: &LayoutPlan,
    cur_plan: &LayoutPlan,
) -> RelayoutDecision {
    if prev_geom == cur_geom {
        return RelayoutDecision::NoChange;
    }

    let prev_comps: Vec<ComponentId> = prev_plan
        .placements
        .iter()
        .flat_map(|p| p.components.iter().copied())
        .collect();
    let cur_comps: Vec<ComponentId> = cur_plan
        .placements
        .iter()
        .flat_map(|p| p.components.iter().copied())
        .collect();

    let reason = if prev_plan.topology != cur_plan.topology {
        format!(
            "topology changed {:?} -> {:?}",
            prev_plan.topology, cur_plan.topology
        )
    } else if prev_comps != cur_comps {
        format!(
            "active components changed ({} -> {})",
            prev_comps.len(),
            cur_comps.len()
        )
    } else if mode == LaunchMode::Single {
        "single-window monitor geometry/scale/rotation changed".to_string()
    } else {
        "multi-window monitor geometry/scale/gaps changed (re-tiling top-level and child splits)"
            .to_string()
    };

    RelayoutDecision::RelaunchPreservingQuote {
        new_topology: cur_plan.topology,
        reason,
    }
}

/// RAII guard guaranteeing `SCHED_OTHER` restoration and `powersave` cleanup ONLY for this instance.
struct RestoreGuard {
    instance_dir: PathBuf,
    client: HyprlandClient,
    last_tree: HashMap<u32, String>,
    was_powersave: bool,
}

impl Drop for RestoreGuard {
    fn drop(&mut self) {
        let session = read_session_state(&self.instance_dir);
        let remaining = self
            .client
            .clients()
            .map(|c| select_instance_windows(&c, session.as_ref()))
            .unwrap_or_default();
        restore_normal_state(
            &self.instance_dir,
            &remaining,
            &self.last_tree,
            self.was_powersave,
        );
        let _ = fs::remove_file(self.instance_dir.join("daemon.pid"));
    }
}

/// Run the unified Material 3 Showcase daemon:
/// - Exclusively locked via `flock` (`daemon.lock`)
/// - Resilient auto-reconnecting Hyprland `.socket2.sock` event stream (zero polling)
/// - Workspace-aware & multi-monitor power management (`SCHED_BATCH` <-> `SCHED_OTHER`, CAVA/CMatrix/Clock/Fastfetch)
/// - Decoupled End4Dots + Standalone live theme watcher (`notify` + 300ms debounce + hex validation)
/// - Monitor hotplug / config reload detection
pub fn run_daemon(paths: &ShowcasePaths, config_path: &Path, instance_dir: &Path) -> Result<()> {
    let lock_path = instance_dir.join("daemon.lock");
    let Some(_lock) = InstanceLock::try_acquire(&lock_path)? else {
        info!(lock = %lock_path.display(), "another showcase daemon already holds instance lock; exiting");
        return Ok(());
    };

    fs::create_dir_all(instance_dir)?;
    fs::write(
        instance_dir.join("daemon.pid"),
        format!("{}\n", std::process::id()),
    )?;

    let stop_flag = Arc::new(AtomicBool::new(false));
    let _ = signal_hook::flag::register(SIGTERM, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGINT, Arc::clone(&stop_flag));
    let _ = signal_hook::flag::register(SIGHUP, Arc::clone(&stop_flag));

    let client = HyprlandClient::connect_from_env()?;
    let load_report = Config::load_or_default(config_path, &paths.backups_dir, false)?;
    let mut cfg = load_report.config;

    let xdg_state_base = paths
        .state_dir
        .parent()
        .unwrap_or(paths.state_dir.as_path());
    let end4 = End4DotsPaths::from_state_base(xdg_state_base);
    let audio_method = detect_cava_audio_method();
    let mut current_theme: ThemeSnapshot = load_theme_snapshot(&cfg.theme, &end4)?;

    let (tx, rx) = mpsc::channel::<DaemonMsg>();

    // Thread 1: Resilient auto-reconnecting Hyprland `.socket2.sock` reader
    let ev_stop = Arc::clone(&stop_flag);
    let ev_tx = tx.clone();
    let ev_client = client.clone();
    thread::spawn(move || {
        let mut backoff = Duration::from_millis(100);
        while !ev_stop.load(Ordering::Relaxed) {
            match ev_client.open_event_stream(Some(Duration::from_millis(500))) {
                Ok(mut stream) => {
                    backoff = Duration::from_millis(100);
                    while !ev_stop.load(Ordering::Relaxed) {
                        match stream.next_event() {
                            Ok(Some(ev)) => {
                                if ev_tx.send(DaemonMsg::HyprEvent(ev)).is_err() {
                                    return;
                                }
                            }
                            Ok(None) => {
                                debug!("Hyprland event socket EOF; reconnecting");
                                break;
                            }
                            Err(crate::error::ShowcaseError::HyprlandIo { source, .. })
                                if matches!(
                                    source.kind(),
                                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                                ) => {}
                            Err(err) => {
                                debug!(error = %err, "Hyprland event socket read error; reconnecting");
                                break;
                            }
                        }
                    }
                }
                Err(err) => {
                    debug!(error = %err, "Hyprland event socket connect failed; retrying");
                }
            }
            if !ev_stop.load(Ordering::Relaxed) {
                thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(2));
            }
        }
    });

    // Thread 2: Debounced `notify` theme watcher (End4Dots + user config.toml)
    let mut watch_dirs = vec![end4.generated_dir.clone(), end4.terminal_dir.clone()];
    if let Some(parent) = config_path.parent() {
        watch_dirs.push(parent.to_path_buf());
    }
    let theme_tx = tx;
    let (notify_tx, notify_rx) = mpsc::channel::<()>();
    let _watcher = match spawn_theme_watcher(watch_dirs, Duration::from_millis(300), notify_tx) {
        Ok(w) => Some(w),
        Err(err) => {
            warn!(error = %err, "theme watcher failed to initialize; live theme sync disabled");
            None
        }
    };
    let theme_stop = Arc::clone(&stop_flag);
    thread::spawn(move || {
        while !theme_stop.load(Ordering::Relaxed) {
            match notify_rx.recv_timeout(Duration::from_millis(400)) {
                Ok(()) => {
                    if theme_tx.send(DaemonMsg::ThemeChanged).is_err() {
                        return;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
        }
    });

    let mut guard = RestoreGuard {
        instance_dir: instance_dir.to_path_buf(),
        client: client.clone(),
        last_tree: HashMap::new(),
        was_powersave: false,
    };

    let mut current_powersave: Option<bool> = None;
    let mut tracked_addrs: HashSet<String> = HashSet::new();
    let mut session_state = read_session_state(instance_dir);
    let mut last_geom: Option<(MonitorGeometrySnapshot, LayoutPlan)> =
        capture_monitor_geometry(&client, session_state.as_ref(), &cfg);
    let mut pending_relayout = false;

    // Initial visibility & power evaluation right after startup
    if !evaluate_visibility(
        &client,
        instance_dir,
        session_state.as_ref(),
        &cfg,
        &current_theme,
        audio_method,
        &mut current_powersave,
        &mut tracked_addrs,
        &mut guard,
    ) {
        info!("no showcase windows found on daemon start; exiting");
        return Ok(());
    }

    while !stop_flag.load(Ordering::Relaxed) {
        match rx.recv_timeout(Duration::from_millis(300)) {
            Ok(DaemonMsg::HyprEvent(ev)) => {
                if !is_event_relevant(&ev, &tracked_addrs) {
                    continue;
                }
                let is_geom_event = matches!(
                    ev,
                    HyprlandEvent::MonitorAdded { .. }
                        | HyprlandEvent::MonitorRemoved { .. }
                        | HyprlandEvent::ConfigReloaded
                        | HyprlandEvent::FocusedMon { .. }
                        | HyprlandEvent::FocusedMonV2 { .. }
                        | HyprlandEvent::MoveWorkspace { .. }
                        | HyprlandEvent::MoveWorkspaceV2 { .. }
                        | HyprlandEvent::MoveWindow { .. }
                        | HyprlandEvent::MoveWindowV2 { .. }
                );
                if !evaluate_visibility(
                    &client,
                    instance_dir,
                    session_state.as_ref(),
                    &cfg,
                    &current_theme,
                    audio_method,
                    &mut current_powersave,
                    &mut tracked_addrs,
                    &mut guard,
                ) {
                    info!("all showcase windows closed; daemon exiting cleanly");
                    break;
                }

                // Check for live monitor geometry / scale / rotation / gap changes
                if is_geom_event || pending_relayout {
                    session_state = read_session_state(instance_dir);
                    if let Some((cur_geom, cur_plan)) =
                        capture_monitor_geometry(&client, session_state.as_ref(), &cfg)
                    {
                        let mode = session_state.as_ref().map_or(cfg.mode, |s| s.mode);
                        let decision = match &last_geom {
                            Some((prev_geom, prev_plan)) => {
                                if pending_relayout && prev_geom == &cur_geom {
                                    RelayoutDecision::RelaunchPreservingQuote {
                                        new_topology: cur_plan.topology,
                                        reason: "deferred monitor geometry change now active"
                                            .to_string(),
                                    }
                                } else {
                                    decide_relayout(
                                        mode, prev_geom, &cur_geom, prev_plan, &cur_plan,
                                    )
                                }
                            }
                            None => RelayoutDecision::NoChange,
                        };

                        match decision {
                            RelayoutDecision::NoChange => {
                                last_geom = Some((cur_geom, cur_plan));
                            }
                            RelayoutDecision::RelaunchPreservingQuote {
                                new_topology,
                                reason,
                            } => {
                                let on_active_ws = is_showcase_on_active_workspace(
                                    &client,
                                    session_state.as_ref(),
                                );
                                if on_active_ws {
                                    let is_floating = session_state.as_ref().is_some_and(|s| {
                                        s.mode == LaunchMode::Multi
                                            && s.profile == LayoutProfile::Floating
                                    });
                                    if is_floating
                                        && try_floating_relayout_in_place(
                                            &client,
                                            instance_dir,
                                            session_state.as_mut(),
                                            &cfg,
                                        )
                                    {
                                        info!(
                                            ?new_topology,
                                            reason = %reason,
                                            "repositioned floating Showcase windows in-place without restart"
                                        );
                                        last_geom = Some((cur_geom, cur_plan));
                                        pending_relayout = false;
                                    } else {
                                        info!(
                                            ?new_topology,
                                            reason = %reason,
                                            "responsive re-layout triggered on active Showcase workspace"
                                        );
                                        if spawn_relayout_restart(
                                            config_path,
                                            instance_dir,
                                            session_state.as_ref(),
                                            mode,
                                        ) {
                                            // Release lock and exit cleanly so replacement instance takes over
                                            break;
                                        }
                                        last_geom = Some((cur_geom, cur_plan));
                                        pending_relayout = false;
                                    }
                                } else {
                                    info!(
                                        ?new_topology,
                                        reason = %reason,
                                        "deferring responsive re-layout until Showcase workspace is active"
                                    );
                                    last_geom = Some((cur_geom, cur_plan));
                                    pending_relayout = true;
                                }
                            }
                        }
                    }
                }
            }
            Ok(DaemonMsg::ThemeChanged) => {
                // Reload config in case standalone theme preset/overrides changed
                if let Ok(reloaded) =
                    Config::load_or_default(config_path, &paths.backups_dir, false)
                {
                    cfg = reloaded.config;
                }
                match load_theme_snapshot(&cfg.theme, &end4) {
                    Ok(new_snap) if new_snap != current_theme => {
                        current_theme = new_snap;
                        let _ = write_runtime_kitty_theme(instance_dir, &current_theme);
                        let synced = sync_kitty_sockets(instance_dir, &current_theme);
                        let fps = if current_powersave.unwrap_or(false) {
                            cfg.power.cava_powersave_fps
                        } else {
                            cfg.power.cava_active_fps
                        };
                        if write_cava_config(
                            instance_dir,
                            &current_theme.cava_gradient,
                            fps,
                            audio_method,
                        )
                        .is_ok()
                        {
                            signal_showcase_panes(&guard.last_tree, Signal::USR2);
                        }
                        info!(mode = ?current_theme.mode, synced_sockets = synced, fps, "propagated live theme update");
                    }
                    Ok(_) => {}
                    Err(err) => warn!(error = %err, "skipped invalid/partial theme update"),
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    Ok(())
}

fn is_event_relevant(ev: &HyprlandEvent, tracked_addrs: &HashSet<String>) -> bool {
    match ev {
        HyprlandEvent::Workspace { .. }
        | HyprlandEvent::WorkspaceV2 { .. }
        | HyprlandEvent::FocusedMon { .. }
        | HyprlandEvent::FocusedMonV2 { .. }
        | HyprlandEvent::ActiveSpecial { .. }
        | HyprlandEvent::ActiveSpecialV2 { .. }
        | HyprlandEvent::MoveWorkspace { .. }
        | HyprlandEvent::MoveWorkspaceV2 { .. }
        | HyprlandEvent::MonitorAdded { .. }
        | HyprlandEvent::MonitorRemoved { .. }
        | HyprlandEvent::ConfigReloaded => true,
        HyprlandEvent::OpenWindow { class, .. } => is_showcase_class(class),
        HyprlandEvent::CloseWindow { address }
        | HyprlandEvent::MoveWindow { address, .. }
        | HyprlandEvent::MoveWindowV2 { address, .. } => tracked_addrs.contains(address),
        HyprlandEvent::Other { .. } => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn evaluate_visibility(
    client: &HyprlandClient,
    instance_dir: &Path,
    session: Option<&SessionState>,
    cfg: &Config,
    theme: &ThemeSnapshot,
    audio_method: &str,
    current_powersave: &mut Option<bool>,
    tracked_addrs: &mut HashSet<String>,
    guard: &mut RestoreGuard,
) -> bool {
    let Ok(all_clients) = client.clients() else {
        return true;
    };
    let wins = select_instance_windows(&all_clients, session);
    if wins.is_empty() {
        tracked_addrs.clear();
        return false;
    }

    *tracked_addrs = wins
        .iter()
        .map(|w| w.address.trim().trim_start_matches("0x").to_string())
        .collect();

    if !cfg.power.enabled {
        return true;
    }

    let Ok(monitors) = client.monitors() else {
        return true;
    };
    let visible = is_showcase_visible(&monitors, &wins);
    let want_powersave = !visible;

    if Some(want_powersave) != *current_powersave {
        let fps = if want_powersave {
            cfg.power.cava_powersave_fps
        } else {
            cfg.power.cava_active_fps
        };
        let _ = write_cava_config(instance_dir, &theme.cava_gradient, fps, audio_method);
        let tree = apply_power_mode(
            instance_dir,
            want_powersave,
            &cfg.power,
            &wins,
            &guard.last_tree,
        );
        guard.last_tree = tree;
        guard.was_powersave = want_powersave;
        *current_powersave = Some(want_powersave);
        info!(
            powersave = want_powersave,
            fps,
            windows = wins.len(),
            "applied power mode transition"
        );
    }

    true
}

fn read_session_state(instance_dir: &Path) -> Option<SessionState> {
    fs::read_to_string(instance_dir.join("session.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<SessionState>(&raw).ok())
}

/// Select only the Showcase windows belonging to `session` (never touching other instances).
#[must_use]
pub fn select_instance_windows(
    all_clients: &[Client],
    session: Option<&SessionState>,
) -> Vec<Client> {
    let showcase_wins = filter_showcase_windows(all_clients);
    let Some(s) = session else {
        return showcase_wins;
    };
    if s.window_addresses.is_empty() {
        return showcase_wins;
    }
    let allowed: HashSet<&str> = s.window_addresses.iter().map(String::as_str).collect();
    let scoped: Vec<Client> = showcase_wins
        .iter()
        .filter(|w| allowed.contains(w.address.as_str()))
        .cloned()
        .collect();
    if scoped.is_empty() && s.instance_id == DEFAULT_INSTANCE_ID {
        showcase_wins
    } else {
        scoped
    }
}

/// Resolve the live monitor currently hosting Showcase windows (preferring actual live client
/// `monitor` ID so moving the Showcase workspace between landscape and portrait monitors always
/// detects the new monitor geometry instead of reading a stale `session.monitor_name`).
#[must_use]
pub fn pick_live_showcase_monitor<'a>(
    monitors: &'a [Monitor],
    wins: &[Client],
    session: Option<&SessionState>,
) -> Option<&'a Monitor> {
    if let Some(live_mon_id) = wins.iter().find_map(|w| w.monitor) {
        if let Some(m) = monitors.iter().find(|m| !m.disabled && m.id == live_mon_id) {
            return Some(m);
        }
    }
    let mon_name = session.map(|s| s.monitor_name.as_str());
    mon_name
        .and_then(|name| monitors.iter().find(|m| !m.disabled && m.name == name))
        .or_else(|| monitors.iter().find(|m| !m.disabled && m.focused))
        .or_else(|| monitors.iter().find(|m| !m.disabled))
}

fn effective_layout_cfg_for_session(
    base: &LayoutConfig,
    session: Option<&SessionState>,
) -> LayoutConfig {
    let mut cfg = base.clone();
    if let Some(s) = session {
        cfg.profile = s.profile;
        match s.subprofile.as_str() {
            "balanced" => cfg.tiled_layout = TiledSubprofile::Balanced,
            "master" => cfg.tiled_layout = TiledSubprofile::Master,
            "columns" => cfg.tiled_layout = TiledSubprofile::Columns,
            "studio" => cfg.floating_layout = FloatingSubprofile::Studio,
            "desk" => cfg.floating_layout = FloatingSubprofile::Desk,
            "gallery" => cfg.floating_layout = FloatingSubprofile::Gallery,
            _ => {}
        }
    }
    cfg
}

fn capture_monitor_geometry(
    client: &HyprlandClient,
    session: Option<&SessionState>,
    cfg: &Config,
) -> Option<(MonitorGeometrySnapshot, LayoutPlan)> {
    let monitors = client.monitors().ok()?;
    let opts = client.layout_options().ok()?;
    let wins = client
        .clients()
        .map(|cs| select_instance_windows(&cs, session))
        .unwrap_or_default();
    let target = pick_live_showcase_monitor(&monitors, &wins, session)?;
    let snap = MonitorGeometrySnapshot::from_monitor(target, &opts);
    let eff_layout = effective_layout_cfg_for_session(&cfg.layout, session);
    let is_floating = session
        .is_some_and(|s| s.mode == LaunchMode::Multi && s.profile == LayoutProfile::Floating);
    let plan = if is_floating {
        solve_floating_layout(target, &opts, &cfg.components.enabled, &eff_layout)
            .ok()?
            .plan
    } else {
        let canvas = UsableCanvas::from_monitor(target, &opts);
        solve_layout(canvas, &cfg.components.enabled, &eff_layout).ok()?
    };
    Some((snap, plan))
}

/// Reposition & resize existing floating Showcase windows smoothly in-place when the monitor
/// geometry/scale/rotation changes (or when the workspace moves to another monitor).
/// Returns `true` if all windows were updated in-place, or `false` if a full quote-preserving
/// relaunch is needed (for example when the active component count changed on a compact display).
fn try_floating_relayout_in_place(
    client: &HyprlandClient,
    instance_dir: &Path,
    session: Option<&mut SessionState>,
    cfg: &Config,
) -> bool {
    let Some(state) = session else {
        return false;
    };
    if state.window_components.is_empty() {
        return false;
    }
    let Ok(monitors) = client.monitors() else {
        return false;
    };
    let Ok(opts) = client.layout_options() else {
        return false;
    };
    let Ok(all_clients) = client.clients() else {
        return false;
    };
    let wins = select_instance_windows(&all_clients, Some(state));
    let Some(target) = pick_live_showcase_monitor(&monitors, &wins, Some(state)) else {
        return false;
    };
    let eff_layout = effective_layout_cfg_for_session(&cfg.layout, Some(state));
    let Ok(fp) = solve_floating_layout(target, &opts, &cfg.components.enabled, &eff_layout) else {
        return false;
    };

    // Build map of currently live component -> window address
    let live_addrs: HashSet<&str> = wins.iter().map(|w| w.address.as_str()).collect();
    let mut by_comp: HashMap<ComponentId, String> = HashMap::new();
    for (comp, addr) in &state.window_components {
        if live_addrs.contains(addr.as_str()) {
            by_comp.insert(*comp, addr.clone());
        }
    }

    let expected_comps: Vec<ComponentId> = fp
        .plan
        .placements
        .iter()
        .flat_map(|p| p.components.iter().copied())
        .collect();
    if expected_comps.len() != by_comp.len()
        || !expected_comps.iter().all(|c| by_comp.contains_key(c))
    {
        return false;
    }

    let ws_id = wins
        .first()
        .and_then(|w| w.workspace.active_id())
        .unwrap_or(state.workspace_id);
    for placement in &fp.plan.placements {
        let global_rect = fp.to_global(placement.rect);
        for comp in &placement.components {
            if let Some(addr) = by_comp.get(comp) {
                apply_floating_window_geometry(client, addr, ws_id, global_rect);
            }
        }
    }

    state.monitor_name.clone_from(&target.name);
    state.workspace_id = ws_id;
    state.topology = fp.plan.topology;
    let _ = fs::write(
        instance_dir.join("session.json"),
        serde_json::to_string_pretty(state).unwrap_or_default(),
    );
    true
}

fn is_showcase_on_active_workspace(
    client: &HyprlandClient,
    session: Option<&SessionState>,
) -> bool {
    let Ok(active_ws) = client.active_workspace() else {
        return false;
    };
    if let Some(s) = session {
        return active_ws.id == s.workspace_id;
    }
    client.clients().is_ok_and(|cs| {
        filter_showcase_windows(&cs)
            .iter()
            .any(|w| w.workspace.active_id() == Some(active_ws.id))
    })
}

fn spawn_relayout_restart(
    config_path: &Path,
    instance_dir: &Path,
    session: Option<&SessionState>,
    mode: LaunchMode,
) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let instance_id = session.map_or(DEFAULT_INSTANCE_ID, |s| s.instance_id.as_str());
    let quote = fs::read_to_string(instance_dir.join("session_quote"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let mut cmd = Command::new(exe);
    cmd.arg("--config")
        .arg(config_path)
        .arg("start")
        .arg("--instance")
        .arg(instance_id)
        .arg(match mode {
            LaunchMode::Single => "--single",
            LaunchMode::Multi => "--multi",
        });
    if mode == LaunchMode::Multi {
        if let Some(s) = session {
            match s.profile {
                LayoutProfile::Floating => {
                    cmd.arg("--floating");
                }
                LayoutProfile::Tiled => {
                    cmd.arg("--tiled");
                }
            }
            if !s.subprofile.is_empty() {
                cmd.arg("--layout").arg(&s.subprofile);
            }
        }
    }
    if let Some(q) = quote {
        cmd.arg("--force-quote").arg(q);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    match cmd.spawn() {
        Ok(_) => true,
        Err(err) => {
            warn!(error = %err, "failed spawning responsive re-layout restart");
            false
        }
    }
}
