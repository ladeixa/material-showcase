pub mod completions;

use std::collections::{HashMap, HashSet};
use std::fs::{self, DirBuilder};
use std::io::IsTerminal;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::Signal;
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

use crate::assets::{
    materialize_runtime_asset, resolve_asset_on_disk, ASSET_FASTFETCH_JSONC, ASSET_PIPES_RUNNER,
    ASSET_QUOTES_LUA,
};
use crate::config::{
    ComponentId, Config, IconMode, LaunchMode, LayoutProfile, LayoutSubprofile, NonDwindlePolicy,
};
use crate::error::{Result, ShowcaseError};
use crate::hyprland::{Client, DispatchCommand, HyprlandClient, Monitor};
use crate::kitty::generate_runtime_kitty_conf;
use crate::layout::kitty_session::{
    ratio_to_dwindle_delta, render_kitty_session, to_dwindle_steps, DwindleStep, SplitCommandSpec,
};
use crate::layout::{
    solve_floating_layout, solve_layout, FloatingPlan, LayoutPlan, Rect, TopologyClass,
    UsableCanvas,
};
use crate::panes::fastfetch::{load_quotes, pick_random_quote};
use crate::paths::ShowcasePaths;
use crate::power::proc::{
    ancestor_pids, collect_process_tree, find_pids_matching_argv_sequence,
    find_pids_matching_cmdline, find_pids_matching_env, is_pid_alive, send_signal, InstanceLock,
};
use crate::power::{filter_showcase_windows, is_showcase_class, is_showcase_visible};
use crate::theme::{
    detect_cava_audio_method, load_theme_snapshot, resolve_opacity, write_cava_config,
    write_runtime_kitty_theme, End4DotsPaths,
};

pub const DEFAULT_INSTANCE_ID: &str = "default";
/// Unified Wayland `app_id` / `WM_CLASS` shared by every Material 3 Showcase window
/// so compositors and docks (e.g. Quickshell `TaskbarApps`) group all Showcase panes
/// under a single application icon matching `material-showcase.desktop`.
pub const SHOWCASE_APP_ID: &str = "material-showcase";

#[derive(Debug, Clone, Default)]
pub struct StartOptions {
    pub force_mode: Option<LaunchMode>,
    pub force_profile: Option<LayoutProfile>,
    pub force_subprofile: Option<LayoutSubprofile>,
    pub instance_id: String,
    pub wait_pid: Option<u32>,
    pub wait_window: Option<String>,
    pub keep_terminal: bool,
    pub target_workspace: Option<i32>,
    pub force_quote: Option<String>,
}

/// Pure guard deciding whether direct interactive `material-showcase start`/`restart`
/// should detach itself from the invoking local Hyprland terminal so that terminal does
/// not remain as an accidental 6th tiled pane.
#[must_use]
pub fn should_self_detach(
    opts: &StartOptions,
    stdin_is_tty: bool,
    env_has_hypr: bool,
    env_blocked: bool,
) -> bool {
    !opts.keep_terminal
        && opts.wait_pid.is_none()
        && opts.wait_window.is_none()
        && opts.force_quote.is_none()
        && stdin_is_tty
        && env_has_hypr
        && !env_blocked
}

/// Verify that `active` is strictly an ancestor terminal window of the current process
/// (and NOT an existing Showcase window or unrelated Kitty window).
#[must_use]
pub fn find_invoking_terminal_window(
    active: Option<&Client>,
    ancestors: &HashSet<u32>,
) -> Option<(String, Option<i32>)> {
    let win = active?;
    if win.address.is_empty() || is_showcase_class(&win.class) {
        return None;
    }
    let win_pid = u32::try_from(win.pid).ok()?;
    if ancestors.contains(&win_pid) {
        Some((win.address.clone(), win.workspace.active_id()))
    } else {
        None
    }
}

/// When invoked directly from an interactive local Hyprland terminal (not SSH/tmux/screen,
/// not via shell wrapper `--wait-window`, not `--keep-terminal`), re-exec in a detached
/// `setsid` session with `--wait-window <caller_addr>` and close ONLY the verified ancestor
/// invoking terminal window so the 5-pane Showcase layout is never disrupted.
///
/// Returns `Ok(true)` if detached (caller should exit immediately), `Ok(false)` to proceed inline.
#[allow(unsafe_code)]
pub fn maybe_detach_from_invoking_terminal(
    paths: &ShowcasePaths,
    config_path: &Path,
    opts: &StartOptions,
    is_restart: bool,
) -> Result<bool> {
    let stdin_is_tty = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    let env_has_hypr = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some();
    let env_blocked = std::env::var_os("SSH_CONNECTION").is_some()
        || std::env::var_os("TMUX").is_some()
        || std::env::var_os("STY").is_some();

    if !should_self_detach(opts, stdin_is_tty, env_has_hypr, env_blocked) {
        return Ok(false);
    }

    // Validate config & dependencies BEFORE closing the invoking terminal so errors remain visible!
    let report = Config::load_or_default(config_path, &paths.backups_dir, false)?;
    verify_runtime_dependencies(&report.config, paths)?;

    let Ok(client) = HyprlandClient::connect_from_env() else {
        return Ok(false);
    };
    let Ok(active) = client.active_window() else {
        return Ok(false);
    };
    let ancestors = ancestor_pids(std::process::id());
    let Some((caller_addr, caller_ws)) = find_invoking_terminal_window(active.as_ref(), &ancestors)
    else {
        return Ok(false);
    };

    let exe = std::env::current_exe().map_err(|e| {
        ShowcaseError::Process(format!("failed to resolve current executable: {e}"))
    })?;

    ensure_secure_instance_dir(&paths.runtime_root)?;
    let log_out = fs::File::create(paths.runtime_root.join("launcher.log")).ok();
    let log_err = log_out.as_ref().and_then(|f| f.try_clone().ok());

    let mut cmd = Command::new(&exe);
    cmd.arg("--config")
        .arg(config_path)
        .arg(if is_restart { "restart" } else { "start" });
    match opts.force_mode {
        Some(LaunchMode::Single) => {
            cmd.arg("--single");
        }
        Some(LaunchMode::Multi) => {
            cmd.arg("--multi");
        }
        None => {}
    }
    match opts.force_profile {
        Some(LayoutProfile::Floating) => {
            cmd.arg("--floating");
        }
        Some(LayoutProfile::Tiled) => {
            cmd.arg("--tiled");
        }
        None => {}
    }
    if let Some(sub) = opts.force_subprofile {
        cmd.arg("--layout").arg(sub.as_str());
    }
    if !opts.instance_id.is_empty() {
        cmd.arg("--instance").arg(&opts.instance_id);
    }
    cmd.arg("--wait-window").arg(&caller_addr);
    if let Some(ws) = caller_ws {
        cmd.arg("--target-workspace").arg(ws.to_string());
    }
    cmd.stdin(Stdio::null())
        .stdout(log_out.map_or_else(Stdio::null, Stdio::from))
        .stderr(log_err.map_or_else(Stdio::null, Stdio::from));

    // SAFETY: `setsid()` is async-signal-safe and detaches the launcher into its own session
    // so closing the invoking terminal window never delivers SIGHUP to the launcher.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    cmd.spawn()
        .map_err(|e| ShowcaseError::Process(format!("failed to spawn detached launcher: {e}")))?;

    // Give the detached child 30ms to read `caller_ws_id` before closing the verified ancestor window.
    thread::sleep(Duration::from_millis(30));
    let _ = client.dispatch(&DispatchCommand::CloseWindow(caller_addr));
    Ok(true)
}

fn default_subprofile_label() -> String {
    "balanced".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionState {
    pub instance_id: String,
    pub mode: LaunchMode,
    #[serde(default)]
    pub profile: LayoutProfile,
    #[serde(default = "default_subprofile_label")]
    pub subprofile: String,
    pub workspace_id: i32,
    pub monitor_name: String,
    pub topology: TopologyClass,
    pub session_quote: String,
    pub kitty_pids: Vec<u32>,
    pub window_addresses: Vec<String>,
    /// Exact `(ComponentId, address)` mapping for deterministic floating re-layout without title matching.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub window_components: Vec<(ComponentId, String)>,
    /// Populated when `non_dwindle_policy = "workspace_override"` changed the workspace layout,
    /// so `stop_session` restores the user's prior layout cleanly.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_workspace_layout: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusReport {
    pub running: bool,
    pub instance_id: String,
    pub profile: LayoutProfile,
    pub subprofile: String,
    pub window_count: usize,
    pub daemon_running: bool,
    pub powersave_active: bool,
    pub workspace_ids: Vec<i32>,
    pub visible: bool,
    pub session: Option<SessionState>,
}

/// Start Material 3 Showcase in either multi-window (default) or `--single` mode.
pub fn start_session(
    paths: &ShowcasePaths,
    config_path: &Path,
    opts: &StartOptions,
) -> Result<SessionState> {
    let instance_id = if opts.instance_id.is_empty() {
        DEFAULT_INSTANCE_ID
    } else {
        &opts.instance_id
    };
    let instance_dir = paths.instance_runtime_dir(instance_id);

    // 1. Load & validate configuration (with safe auto-migration on real start)
    let report = Config::load_or_default(config_path, &paths.backups_dir, true)?;
    let mut cfg = report.config;

    // 2. Preflight required binaries for enabled components BEFORE touching any running windows
    verify_runtime_dependencies(&cfg, paths)?;

    // 3. Connect to Hyprland IPC, capture caller workspace BEFORE caller closes (preventing
    //    cross-monitor focus drift on multi-monitor setups), then wait for caller to exit/unmap.
    let client = HyprlandClient::connect_from_env()?;
    let caller_ws_id = opts.target_workspace.or_else(|| {
        opts.wait_window.as_deref().and_then(|addr| {
            client.clients().ok().and_then(|cs| {
                cs.into_iter()
                    .find(|c| c.address == addr)
                    .and_then(|c| c.workspace.active_id())
            })
        })
    });
    wait_for_caller_exit(&client, opts.wait_pid, opts.wait_window.as_deref());

    // 4. Stop any previous instance cleanly & ensure secure 0700 owned runtime directory
    stop_session(paths, instance_id, true)?;
    ensure_secure_instance_dir(&instance_dir)?;

    // Ensure the workspace where the caller ran `showcase` is still focused after caller exit/stop.
    if let Some(ws_id) = caller_ws_id {
        if client.active_workspace().is_ok_and(|w| w.id != ws_id) {
            let _ = client.dispatch(&DispatchCommand::FocusWorkspace(ws_id.to_string()));
            thread::sleep(Duration::from_millis(40));
        }
    }

    // 5. Query active workspace, focused monitor, and Hyprland layout options
    let active_ws = client.active_workspace()?;
    let monitors = client.monitors()?;
    let target_monitor = pick_target_monitor(&monitors, &active_ws.monitor)?;
    let hypr_opts = client.layout_options()?;

    // 6. Determine effective mode, profile & subprofile (handling non-dwindle safely for tiled!)
    let mut effective_mode = opts.force_mode.unwrap_or(cfg.mode);
    let mut effective_profile = opts.force_profile.unwrap_or(cfg.layout.profile);
    if let Some(sub) = opts.force_subprofile {
        if let Some(t) = sub.as_tiled() {
            cfg.layout.tiled_layout = t;
            effective_profile = LayoutProfile::Tiled;
        } else if let Some(f) = sub.as_floating() {
            cfg.layout.floating_layout = f;
            effective_profile = LayoutProfile::Floating;
        }
    }
    if effective_mode == LaunchMode::Single {
        effective_profile = LayoutProfile::Tiled;
    }
    let effective_subprofile = match effective_profile {
        LayoutProfile::Tiled => cfg.layout.tiled_layout.as_str().to_string(),
        LayoutProfile::Floating => cfg.layout.floating_layout.as_str().to_string(),
    };

    let (plan, floating_plan) =
        if effective_mode == LaunchMode::Multi && effective_profile == LayoutProfile::Floating {
            let fp = solve_floating_layout(
                target_monitor,
                &hypr_opts,
                &cfg.components.enabled,
                &cfg.layout,
            )?;
            let p = fp.plan.clone();
            (p, Some(fp))
        } else {
            let canvas = UsableCanvas::from_monitor(target_monitor, &hypr_opts);
            let p = solve_layout(canvas, &cfg.components.enabled, &cfg.layout)?;
            (p, None)
        };
    for w in &plan.warnings {
        warn!("{w}");
    }

    let active_layout = active_ws
        .tiled_layout
        .as_deref()
        .unwrap_or(&hypr_opts.default_layout);
    let mut previous_workspace_layout = None;
    if effective_mode == LaunchMode::Multi
        && effective_profile == LayoutProfile::Tiled
        && active_layout != "dwindle"
    {
        match cfg.layout.non_dwindle_policy {
            NonDwindlePolicy::FallbackSingle => {
                info!(
                    layout = active_layout,
                    "workspace uses non-dwindle layout; falling back cleanly to single-window Kitty splits"
                );
                effective_mode = LaunchMode::Single;
            }
            NonDwindlePolicy::WorkspaceOverride => {
                info!(
                    layout = active_layout,
                    ws = active_ws.id,
                    "applying scoped dwindle workspace rule per non_dwindle_policy=workspace_override"
                );
                match client.set_workspace_layout(active_ws.id, "dwindle") {
                    Ok(()) => {
                        previous_workspace_layout = Some(active_layout.to_string());
                    }
                    Err(err) => {
                        warn!(
                            error = %err,
                            ws = active_ws.id,
                            "workspace_override failed; falling back to single-window Kitty splits"
                        );
                        effective_mode = LaunchMode::Single;
                    }
                }
            }
        }
    }

    // 7. Resolve theme, opacity, Nerd Font availability, and generate runtime configs
    let xdg_state_base = paths
        .state_dir
        .parent()
        .unwrap_or(paths.state_dir.as_path());
    let end4 = End4DotsPaths::from_state_base(xdg_state_base);
    let theme_snap = load_theme_snapshot(&cfg.theme, &end4)?;
    let runtime_theme_path = write_runtime_kitty_theme(&instance_dir, &theme_snap)?;

    let home_dir = std::env::var_os("HOME").map(PathBuf::from);
    let opacity = resolve_opacity(cfg.theme.opacity, home_dir.as_deref());
    let use_nerd_icons = resolve_icon_mode(cfg.theme.icons);
    let font_family = if use_nerd_icons {
        "JetBrainsMono Nerd Font"
    } else {
        "monospace"
    };
    let user_extra_kitty = paths.config_dir.join("kitty-extra.conf");
    let kitty_conf_text = generate_runtime_kitty_conf(
        &runtime_theme_path,
        opacity,
        plan.font_size_pt,
        font_family,
        Some(&user_extra_kitty),
    );
    let runtime_kitty_conf = instance_dir.join("kitty.conf");
    fs::write(&runtime_kitty_conf, kitty_conf_text)?;

    let audio_method = detect_cava_audio_method();
    let runtime_cava_conf = write_cava_config(
        &instance_dir,
        &theme_snap.cava_gradient,
        cfg.power.cava_active_fps,
        audio_method,
    )?;

    // 8. Select ONE immutable session quote
    let session_quote = if let Some(forced) = &opts.force_quote {
        forced.clone()
    } else {
        let quotes_path = match &cfg.fastfetch.quotes_file {
            Some(custom) => custom.clone(),
            None => materialize_runtime_asset(paths, &instance_dir, ASSET_QUOTES_LUA, false)?,
        };
        let quotes = load_quotes(&quotes_path);
        pick_random_quote(&quotes)
    };
    fs::write(instance_dir.join("session_quote"), &session_quote)?;

    let exe = std::env::current_exe().map_err(|e| {
        ShowcaseError::Process(format!(
            "failed to resolve material-showcase executable: {e}"
        ))
    })?;
    let fastfetch_cfg = resolve_fastfetch_config(paths, &instance_dir)?;
    let pipes_runner = materialize_runtime_asset(paths, &instance_dir, ASSET_PIPES_RUNNER, true)?;
    let pipes_bin = crate::panes::pipes::resolve_pipes_executable(paths, None);
    let powersave_flag = instance_dir.join("powersave");

    // 9. Launch Kitty windows using the unified responsive `LayoutPlan` (or `FloatingPlan`)
    let (kitty_pids, window_addresses, window_components) = match effective_mode {
        LaunchMode::Single => {
            let (pids, addrs) = launch_single_mode(
                &client,
                &exe,
                &instance_dir,
                &runtime_kitty_conf,
                &plan,
                &cfg,
                &fastfetch_cfg,
                &runtime_cava_conf,
                &pipes_runner,
                pipes_bin.as_deref(),
                &powersave_flag,
                &session_quote,
                use_nerd_icons,
            )?;
            (pids, addrs, Vec::new())
        }
        LaunchMode::Multi => {
            if let Some(fp) = &floating_plan {
                let res = launch_floating_mode(
                    &client,
                    active_ws.id,
                    &exe,
                    &instance_dir,
                    &runtime_kitty_conf,
                    fp,
                    &cfg,
                    &fastfetch_cfg,
                    &runtime_cava_conf,
                    &pipes_runner,
                    pipes_bin.as_deref(),
                    &powersave_flag,
                    &session_quote,
                    use_nerd_icons,
                )?;
                (res.pids, res.addrs, res.window_components)
            } else {
                let (pids, addrs) = launch_multi_mode(
                    &client,
                    active_ws.id,
                    &exe,
                    &instance_dir,
                    &runtime_kitty_conf,
                    &plan,
                    &cfg,
                    &fastfetch_cfg,
                    &runtime_cava_conf,
                    &pipes_runner,
                    pipes_bin.as_deref(),
                    &powersave_flag,
                    &session_quote,
                    use_nerd_icons,
                )?;
                (pids, addrs, Vec::new())
            }
        }
    };

    // 10. Persist session state & spawn unified background daemon
    let state = SessionState {
        instance_id: instance_id.to_string(),
        mode: effective_mode,
        profile: effective_profile,
        subprofile: effective_subprofile,
        workspace_id: active_ws.id,
        monitor_name: target_monitor.name.clone(),
        topology: plan.topology,
        session_quote,
        kitty_pids,
        window_addresses,
        window_components,
        previous_workspace_layout,
    };
    fs::write(
        instance_dir.join("session.json"),
        serde_json::to_string_pretty(&state).unwrap_or_default(),
    )?;

    spawn_daemon(&exe, config_path, instance_id, &paths.logs_dir)?;

    info!(
        mode = ?effective_mode,
        profile = ?effective_profile,
        topology = ?plan.topology,
        workspace = active_ws.id,
        windows = state.window_addresses.len(),
        "Material 3 Showcase started"
    );
    Ok(state)
}

/// Stop ONLY the requested Showcase instance's windows, daemon, and child processes cleanly
/// without touching unrelated Kitty windows or other Showcase instances.
pub fn stop_session(paths: &ShowcasePaths, instance_id: &str, quiet: bool) -> Result<()> {
    let instance_dir = paths.instance_runtime_dir(instance_id);
    let saved_session = fs::read_to_string(instance_dir.join("session.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<SessionState>(&raw).ok());

    // 1. Stop ONLY this instance's daemon gracefully so its RAII RestoreGuard restores SCHED_OTHER
    let mut daemon_pids: HashSet<u32> = HashSet::new();
    if let Ok(raw) = fs::read_to_string(instance_dir.join("daemon.pid")) {
        if let Ok(pid) = raw.trim().parse::<u32>() {
            daemon_pids.insert(pid);
        }
    }
    for pid in find_pids_matching_argv_sequence(&["daemon", "--instance", instance_id]) {
        if pid != std::process::id() {
            daemon_pids.insert(pid);
        }
    }
    if daemon_pids.is_empty() && instance_id == DEFAULT_INSTANCE_ID && saved_session.is_none() {
        for pid in find_pids_matching_cmdline("material-showcase daemon") {
            if pid != std::process::id() {
                daemon_pids.insert(pid);
            }
        }
    }
    for &pid in &daemon_pids {
        send_signal(pid, Signal::TERM);
    }
    wait_pids_exit(&daemon_pids, Duration::from_millis(600));
    for &pid in &daemon_pids {
        if is_pid_alive(pid) {
            send_signal(pid, Signal::KILL);
        }
    }
    let _ = fs::remove_file(instance_dir.join("powersave"));

    // 2. Discover ONLY this instance's showcase windows via recorded session.json (+ fallback for default)
    let mut root_pids: HashSet<u32> = HashSet::new();
    let mut window_addrs: Vec<String> = Vec::new();
    let hypr_client = HyprlandClient::connect_from_env().ok();

    if let Some(state) = &saved_session {
        for &pid in &state.kitty_pids {
            if is_showcase_kitty_pid(pid) {
                root_pids.insert(pid);
            }
        }
        let known_addrs: HashSet<&str> =
            state.window_addresses.iter().map(String::as_str).collect();
        let known_pids: HashSet<u32> = state.kitty_pids.iter().copied().collect();
        if let Some(client) = &hypr_client {
            if let Ok(clients) = client.clients() {
                for win in filter_showcase_windows(&clients) {
                    let pid_match = u32::try_from(win.pid).is_ok_and(|p| known_pids.contains(&p));
                    if known_addrs.contains(win.address.as_str()) || pid_match {
                        window_addrs.push(win.address);
                        if let Ok(pid) = u32::try_from(win.pid) {
                            root_pids.insert(pid);
                        }
                    }
                }
            }
        }
    } else if instance_id == DEFAULT_INSTANCE_ID {
        if let Some(client) = &hypr_client {
            if let Ok(clients) = client.clients() {
                for win in filter_showcase_windows(&clients) {
                    window_addrs.push(win.address);
                    if let Ok(pid) = u32::try_from(win.pid) {
                        root_pids.insert(pid);
                    }
                }
            }
        }
    }

    // 3. Snapshot all recursive descendants + instance-scoped env-tagged pipes.sh BEFORE closing Kitty!
    let roots_vec: Vec<u32> = root_pids.iter().copied().collect();
    let mut desc_pids: HashSet<u32> = collect_process_tree(&roots_vec).into_keys().collect();
    for root in &root_pids {
        desc_pids.remove(root);
    }
    let env_needle = format!(
        "SHOWCASE_POWERSAVE_FLAG={}",
        instance_dir.join("powersave").display()
    );
    for orphan in find_pids_matching_env("pipes", env_needle.as_bytes()) {
        desc_pids.insert(orphan);
    }

    // 4. Gracefully close ONLY targeted showcase windows (never the active/invoking terminal!)
    if let Some(client) = &hypr_client {
        for addr in &window_addrs {
            let _ = client.dispatch(&DispatchCommand::CloseWindow(addr.clone()));
        }
    }

    // 5. Wait up to 1.0s for clean shutdown, then escalate TERM -> 250ms -> KILL on verified PIDs only
    let mut all_targets = root_pids.clone();
    all_targets.extend(desc_pids.iter().copied());

    if !all_targets.is_empty() {
        wait_pids_exit(&all_targets, Duration::from_secs(1));
        for &pid in &desc_pids {
            if is_pid_alive(pid) {
                send_signal(pid, Signal::TERM);
            }
        }
        for &pid in &root_pids {
            if is_pid_alive(pid) && is_showcase_kitty_pid(pid) {
                send_signal(pid, Signal::TERM);
            }
        }
        wait_pids_exit(&all_targets, Duration::from_millis(250));
        for &pid in &desc_pids {
            if is_pid_alive(pid) {
                send_signal(pid, Signal::KILL);
            }
        }
        for &pid in &root_pids {
            if is_pid_alive(pid) && is_showcase_kitty_pid(pid) {
                send_signal(pid, Signal::KILL);
            }
        }
    }

    // 5b. Restore previous workspace layout if `non_dwindle_policy = "workspace_override"` mutated it
    if let (Some(client), Some(state)) = (&hypr_client, &saved_session) {
        if let Some(prev_layout) = &state.previous_workspace_layout {
            if let Err(err) = client.set_workspace_layout(state.workspace_id, prev_layout) {
                warn!(
                    error = %err,
                    ws = state.workspace_id,
                    layout = %prev_layout,
                    "failed restoring previous workspace layout"
                );
            } else {
                info!(
                    ws = state.workspace_id,
                    layout = %prev_layout,
                    "restored previous workspace layout"
                );
            }
        }
    }

    // 6. Clean up ephemeral runtime files
    if instance_dir.is_dir() {
        if let Ok(entries) = fs::read_dir(&instance_dir) {
            for entry in entries.flatten() {
                let name = entry.file_name();
                let s = name.to_string_lossy();
                if s != "daemon.lock" {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }

    if !quiet {
        info!(instance = instance_id, "Material 3 Showcase stopped");
    }
    Ok(())
}

/// Inspect runtime status of the Showcase instance.
pub fn status_session(paths: &ShowcasePaths, instance_id: &str) -> Result<StatusReport> {
    let instance_dir = paths.instance_runtime_dir(instance_id);
    let daemon_running = InstanceLock::is_locked(&instance_dir.join("daemon.lock"));
    let powersave_active = instance_dir.join("powersave").exists();
    let session = fs::read_to_string(instance_dir.join("session.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<SessionState>(&raw).ok());

    let (window_count, workspace_ids, visible) =
        if let Ok(client) = HyprlandClient::connect_from_env() {
            let all_showcase = client
                .clients()
                .map(|c| filter_showcase_windows(&c))
                .unwrap_or_default();
            let wins: Vec<_> = if let Some(s) = &session {
                let addrs: HashSet<&str> = s.window_addresses.iter().map(String::as_str).collect();
                all_showcase
                    .into_iter()
                    .filter(|w| addrs.contains(w.address.as_str()))
                    .collect()
            } else if instance_id == DEFAULT_INSTANCE_ID {
                all_showcase
            } else {
                Vec::new()
            };
            let mons = client.monitors().unwrap_or_default();
            let mut ws_set: Vec<i32> = wins
                .iter()
                .filter_map(|w| w.workspace.active_id())
                .collect();
            ws_set.sort_unstable();
            ws_set.dedup();
            let vis = is_showcase_visible(&mons, &wins);
            (wins.len(), ws_set, vis)
        } else {
            (0, Vec::new(), false)
        };

    let profile = session.as_ref().map_or(LayoutProfile::Tiled, |s| s.profile);
    let subprofile = session
        .as_ref()
        .map_or_else(|| "balanced".to_string(), |s| s.subprofile.clone());

    Ok(StatusReport {
        running: window_count > 0 || daemon_running,
        instance_id: instance_id.to_string(),
        profile,
        subprofile,
        window_count,
        daemon_running,
        powersave_active,
        workspace_ids,
        visible,
        session,
    })
}

#[allow(clippy::too_many_arguments)]
fn launch_single_mode(
    client: &HyprlandClient,
    exe: &Path,
    instance_dir: &Path,
    kitty_conf: &Path,
    plan: &LayoutPlan,
    cfg: &Config,
    fastfetch_cfg: &Path,
    cava_conf: &Path,
    pipes_runner: &Path,
    pipes_bin: Option<&Path>,
    powersave_flag: &Path,
    session_quote: &str,
    use_nerd_icons: bool,
) -> Result<(Vec<u32>, Vec<String>)> {
    let session_text = render_kitty_session(&plan.tree, &instance_dir.display().to_string(), |c| {
        let args = component_command_args(
            c,
            exe,
            cfg,
            instance_dir,
            fastfetch_cfg,
            cava_conf,
            pipes_runner,
            pipes_bin,
            powersave_flag,
            plan.compact_fastfetch,
            use_nerd_icons,
        );
        let cmd_line = args
            .iter()
            .map(|a| shell_quote(a))
            .collect::<Vec<_>>()
            .join(" ");
        SplitCommandSpec {
            var_name: component_slug(c),
            title: component_short_title(c),
            command_line: cmd_line,
        }
    });

    let session_path = instance_dir.join("session.conf");
    fs::write(&session_path, session_text)?;

    let sock_path = instance_dir.join("sock-single");
    let child = Command::new("kitty")
        .arg("--class")
        .arg(SHOWCASE_APP_ID)
        .arg("--title")
        .arg("Material Showcase")
        .arg("--listen-on")
        .arg(format!("unix:{}", sock_path.display()))
        .arg("-c")
        .arg(kitty_conf)
        .arg("--session")
        .arg(&session_path)
        .env("KITTY_CONFIG_DIRECTORY", instance_dir)
        .env("SHOWCASE_SESSION_QUOTE", session_quote)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ShowcaseError::Process(format!("failed to spawn single-mode kitty: {e}")))?;

    let pid = child.id();
    let addr = wait_for_window_class(client, SHOWCASE_APP_ID, pid, Duration::from_secs(8))?;
    Ok((vec![pid], vec![addr]))
}

#[allow(clippy::too_many_arguments)]
fn launch_multi_mode(
    client: &HyprlandClient,
    target_ws_id: i32,
    exe: &Path,
    instance_dir: &Path,
    kitty_conf: &Path,
    plan: &LayoutPlan,
    cfg: &Config,
    fastfetch_cfg: &Path,
    cava_conf: &Path,
    pipes_runner: &Path,
    pipes_bin: Option<&Path>,
    powersave_flag: &Path,
    session_quote: &str,
    use_nerd_icons: bool,
) -> Result<(Vec<u32>, Vec<String>)> {
    let steps = to_dwindle_steps(&plan.tree);
    let mut pids = Vec::new();
    let mut addrs_by_comp: HashMap<ComponentId, String> = HashMap::new();
    let mut ordered_addrs = Vec::new();
    let mut grouped_anchors: HashSet<ComponentId> = HashSet::new();

    for step in steps {
        match step {
            DwindleStep::LaunchRoot { component } => {
                // Ensure target workspace is focused before launching the root window.
                if client
                    .active_workspace()
                    .is_ok_and(|ws| ws.id != target_ws_id)
                {
                    let _ =
                        client.dispatch(&DispatchCommand::FocusWorkspace(target_ws_id.to_string()));
                    thread::sleep(Duration::from_millis(30));
                }
                let (pid, addr) = spawn_component_kitty(
                    client,
                    component,
                    exe,
                    instance_dir,
                    kitty_conf,
                    cfg,
                    fastfetch_cfg,
                    cava_conf,
                    pipes_runner,
                    pipes_bin,
                    powersave_flag,
                    plan.compact_fastfetch,
                    session_quote,
                    use_nerd_icons,
                )?;
                ensure_window_tiled_on_workspace(client, &addr, target_ws_id);
                pids.push(pid);
                ordered_addrs.push(addr.clone());
                addrs_by_comp.insert(component, addr);
            }
            DwindleStep::SplitFrom {
                anchor,
                direction,
                component,
                first_ratio,
            } => {
                if let Some(anchor_addr) = addrs_by_comp.get(&anchor) {
                    ensure_window_focused(client, anchor_addr);
                    if let Err(err) = client.dispatch(&DispatchCommand::LayoutMsg(
                        direction.preselect_arg().to_string(),
                    )) {
                        warn!(
                            anchor = ?anchor,
                            direction = ?direction,
                            error = %err,
                            "dwindle preselect dispatch failed"
                        );
                    }
                }
                let (pid, addr) = spawn_component_kitty(
                    client,
                    component,
                    exe,
                    instance_dir,
                    kitty_conf,
                    cfg,
                    fastfetch_cfg,
                    cava_conf,
                    pipes_runner,
                    pipes_bin,
                    powersave_flag,
                    plan.compact_fastfetch,
                    session_quote,
                    use_nerd_icons,
                )?;
                ensure_window_tiled_on_workspace(client, &addr, target_ws_id);
                pids.push(pid);
                ordered_addrs.push(addr.clone());
                addrs_by_comp.insert(component, addr);

                if let Some(anchor_addr) = addrs_by_comp.get(&anchor) {
                    apply_dwindle_split_ratio(client, anchor_addr, first_ratio);
                }
            }
            DwindleStep::StackWith { anchor, component } => {
                if let Some(anchor_addr) = addrs_by_comp.get(&anchor) {
                    ensure_window_focused(client, anchor_addr);
                    if grouped_anchors.insert(anchor) {
                        if let Err(err) = client.dispatch(&DispatchCommand::ToggleGroup) {
                            warn!(anchor = ?anchor, error = %err, "togglegroup dispatch failed");
                        }
                    }
                }
                let (pid, addr) = spawn_component_kitty(
                    client,
                    component,
                    exe,
                    instance_dir,
                    kitty_conf,
                    cfg,
                    fastfetch_cfg,
                    cava_conf,
                    pipes_runner,
                    pipes_bin,
                    powersave_flag,
                    plan.compact_fastfetch,
                    session_quote,
                    use_nerd_icons,
                )?;
                ensure_window_tiled_on_workspace(client, &addr, target_ws_id);
                pids.push(pid);
                ordered_addrs.push(addr.clone());
                addrs_by_comp.insert(component, addr);
            }
        }
    }

    // Final focus on the hero Clock (or first window).
    if let Some(hero) = addrs_by_comp
        .get(&ComponentId::Clock)
        .or_else(|| ordered_addrs.first())
    {
        ensure_window_focused(client, hero);
    }

    Ok((pids, ordered_addrs))
}

struct FloatingLaunchResult {
    pids: Vec<u32>,
    addrs: Vec<String>,
    window_components: Vec<(ComponentId, String)>,
}

#[allow(clippy::too_many_arguments)]
fn launch_floating_mode(
    client: &HyprlandClient,
    target_ws_id: i32,
    exe: &Path,
    instance_dir: &Path,
    kitty_conf: &Path,
    floating_plan: &FloatingPlan,
    cfg: &Config,
    fastfetch_cfg: &Path,
    cava_conf: &Path,
    pipes_runner: &Path,
    pipes_bin: Option<&Path>,
    powersave_flag: &Path,
    session_quote: &str,
    use_nerd_icons: bool,
) -> Result<FloatingLaunchResult> {
    if client
        .active_workspace()
        .is_ok_and(|ws| ws.id != target_ws_id)
    {
        let _ = client.dispatch(&DispatchCommand::FocusWorkspace(target_ws_id.to_string()));
        thread::sleep(Duration::from_millis(30));
    }

    let mut pids = Vec::new();
    let mut ordered_addrs = Vec::new();
    let mut window_components = Vec::new();
    let mut hero_addr: Option<String> = None;

    for placement in &floating_plan.plan.placements {
        let global_rect = floating_plan.to_global(placement.rect);
        let mut group_anchor: Option<String> = None;

        for (idx, &component) in placement.components.iter().enumerate() {
            let (pid, addr) = spawn_component_kitty(
                client,
                component,
                exe,
                instance_dir,
                kitty_conf,
                cfg,
                fastfetch_cfg,
                cava_conf,
                pipes_runner,
                pipes_bin,
                powersave_flag,
                floating_plan.plan.compact_fastfetch,
                session_quote,
                use_nerd_icons,
            )?;

            if idx == 0 {
                apply_floating_window_geometry(client, &addr, target_ws_id, global_rect);
                group_anchor = Some(addr.clone());
            } else if let Some(anchor_addr) = &group_anchor {
                // OverflowPolicy::Stack companion window grouped into the floating anchor slot.
                apply_floating_window_geometry(client, &addr, target_ws_id, global_rect);
                if idx == 1 {
                    ensure_window_focused(client, anchor_addr);
                    let _ = client.dispatch(&DispatchCommand::ToggleGroup);
                }
            }

            if component == ComponentId::Clock && hero_addr.is_none() {
                hero_addr = Some(addr.clone());
            }
            pids.push(pid);
            ordered_addrs.push(addr.clone());
            window_components.push((component, addr));
        }
    }

    if let Some(hero) = hero_addr
        .as_deref()
        .or_else(|| ordered_addrs.first().map(String::as_str))
    {
        ensure_window_focused(client, hero);
    }

    Ok(FloatingLaunchResult {
        pids,
        addrs: ordered_addrs,
        window_components,
    })
}

/// Float `addr` deterministically on `target_ws_id` and place it at exact global compositor
/// coordinates `global_rect` (`x, y, w, h`), verifying compositor state with one retry so
/// Hyprland animations or initial mapping delays never leave a window tiled or off-position.
pub fn apply_floating_window_geometry(
    client: &HyprlandClient,
    addr: &str,
    target_ws_id: i32,
    global_rect: Rect,
) {
    for attempt in 0..3 {
        if let Ok(clients) = client.clients() {
            if let Some(win) = clients.iter().find(|c| c.address == addr) {
                if win.workspace.active_id() != Some(target_ws_id) {
                    let _ = client.dispatch(&DispatchCommand::MoveWindowSilent {
                        workspace: target_ws_id.to_string(),
                        address: addr.to_string(),
                    });
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }

        if let Err(err) = client.dispatch(&DispatchCommand::SetFloating(addr.to_string())) {
            debug!(addr, attempt, error = %err, "SetFloating dispatch retry");
        }
        if let Err(err) = client.dispatch(&DispatchCommand::ResizeWindowExact {
            address: addr.to_string(),
            width: global_rect.w,
            height: global_rect.h,
        }) {
            debug!(addr, attempt, error = %err, "ResizeWindowExact dispatch retry");
        }
        if let Err(err) = client.dispatch(&DispatchCommand::MoveWindowExact {
            address: addr.to_string(),
            x: global_rect.x,
            y: global_rect.y,
        }) {
            debug!(addr, attempt, error = %err, "MoveWindowExact dispatch retry");
        }

        thread::sleep(Duration::from_millis(35));
        if let Ok(clients) = client.clients() {
            if let Some(win) = clients.iter().find(|c| c.address == addr) {
                let pos_ok = (win.at[0] - global_rect.x).abs() <= 4
                    && (win.at[1] - global_rect.y).abs() <= 4;
                let size_ok = (win.size[0] - global_rect.w).abs() <= 4
                    && (win.size[1] - global_rect.h).abs() <= 4;
                if win.floating && pos_ok && size_ok {
                    return;
                }
            }
        }
    }
    warn!(
        addr,
        x = global_rect.x,
        y = global_rect.y,
        w = global_rect.w,
        h = global_rect.h,
        "floating window geometry did not converge within 4px tolerance after retries"
    );
}

/// Focus `target_addr` and wait briefly until Hyprland confirms it is the active window,
/// preventing `preselect` or `splitratio` from hitting the wrong BSP node on multi-monitor setups.
fn ensure_window_focused(client: &HyprlandClient, target_addr: &str) {
    for attempt in 0..5 {
        if let Err(err) = client.dispatch(&DispatchCommand::FocusWindow(target_addr.to_string())) {
            debug!(addr = target_addr, attempt, error = %err, "FocusWindow dispatch retry");
        }
        if client
            .active_window()
            .ok()
            .flatten()
            .is_some_and(|w| w.address == target_addr)
        {
            return;
        }
        thread::sleep(Duration::from_millis(20));
    }
    warn!(
        addr = target_addr,
        "Hyprland active window did not confirm focus before split operation"
    );
}

/// Immediately ensure a newly mapped Showcase window is tiled (not floating) and sits on `target_ws_id`.
fn ensure_window_tiled_on_workspace(client: &HyprlandClient, addr: &str, target_ws_id: i32) {
    let Ok(clients) = client.clients() else {
        return;
    };
    let Some(win) = clients.iter().find(|c| c.address == addr) else {
        return;
    };
    if win.workspace.active_id() != Some(target_ws_id) {
        warn!(
            addr,
            actual_ws = ?win.workspace.active_id(),
            target_ws_id,
            "newly mapped showcase window landed on wrong workspace; moving to target workspace"
        );
        let _ = client.dispatch(&DispatchCommand::MoveWindowSilent {
            workspace: target_ws_id.to_string(),
            address: addr.to_string(),
        });
        thread::sleep(Duration::from_millis(25));
    }
    if win.floating {
        ensure_window_focused(client, addr);
        let _ = client.dispatch(&DispatchCommand::ToggleFloat(addr.to_string()));
        thread::sleep(Duration::from_millis(25));
    }
}

/// Apply dwindle relative `splitratio` to `anchor_addr` with brief retry in case Hyprland
/// has not yet committed the newly split BSP parent node.
fn apply_dwindle_split_ratio(client: &HyprlandClient, anchor_addr: &str, first_ratio: f32) {
    let delta = ratio_to_dwindle_delta(first_ratio);
    if delta.abs() < 0.005 {
        return;
    }
    let msg = format!("splitratio {delta:+.3}");
    for attempt in 0..4 {
        ensure_window_focused(client, anchor_addr);
        match client.dispatch(&DispatchCommand::LayoutMsg(msg.clone())) {
            Ok(()) => return,
            Err(err) => {
                debug!(
                    addr = anchor_addr,
                    msg = %msg,
                    attempt,
                    error = %err,
                    "dwindle splitratio retry waiting for BSP node commit"
                );
                thread::sleep(Duration::from_millis(30));
            }
        }
    }
    warn!(
        addr = anchor_addr,
        msg = %msg,
        "dwindle splitratio dispatch failed after retries"
    );
}

#[allow(clippy::too_many_arguments)]
fn spawn_component_kitty(
    client: &HyprlandClient,
    component: ComponentId,
    exe: &Path,
    instance_dir: &Path,
    kitty_conf: &Path,
    cfg: &Config,
    fastfetch_cfg: &Path,
    cava_conf: &Path,
    pipes_runner: &Path,
    pipes_bin: Option<&Path>,
    powersave_flag: &Path,
    compact_fastfetch: bool,
    session_quote: &str,
    use_nerd_icons: bool,
) -> Result<(u32, String)> {
    let slug = component_slug(component);
    let class = SHOWCASE_APP_ID;
    let title = component_window_title(component);
    let sock_path = instance_dir.join(format!("sock-{slug}"));
    let args = component_command_args(
        component,
        exe,
        cfg,
        instance_dir,
        fastfetch_cfg,
        cava_conf,
        pipes_runner,
        pipes_bin,
        powersave_flag,
        compact_fastfetch,
        use_nerd_icons,
    );

    let child = Command::new("kitty")
        .arg("--class")
        .arg(class)
        .arg("--title")
        .arg(title)
        .arg("--listen-on")
        .arg(format!("unix:{}", sock_path.display()))
        .arg("--directory")
        .arg(instance_dir)
        .arg("-c")
        .arg(kitty_conf)
        .arg("--")
        .args(&args)
        .env("KITTY_CONFIG_DIRECTORY", instance_dir)
        .env("SHOWCASE_SESSION_QUOTE", session_quote)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ShowcaseError::Process(format!("failed to spawn {class} ({slug}): {e}")))?;

    let pid = child.id();
    let addr = wait_for_window_class(client, class, pid, Duration::from_secs(8))?;
    Ok((pid, addr))
}

#[allow(clippy::too_many_arguments)]
fn component_command_args(
    component: ComponentId,
    exe: &Path,
    cfg: &Config,
    instance_dir: &Path,
    fastfetch_cfg: &Path,
    cava_conf: &Path,
    pipes_runner: &Path,
    pipes_bin: Option<&Path>,
    powersave_flag: &Path,
    compact_fastfetch: bool,
    use_nerd_icons: bool,
) -> Vec<String> {
    let exe_str = exe.display().to_string();
    let ps_str = powersave_flag.display().to_string();
    let quote_file_str = instance_dir.join("session_quote").display().to_string();
    match component {
        ComponentId::Clock => {
            let mut v = vec![
                exe_str,
                "clock".to_string(),
                "--powersave-flag".to_string(),
                ps_str,
            ];
            if !cfg.clock.format_24h {
                v.push("--12h".to_string());
            }
            if !use_nerd_icons {
                v.push("--ascii".to_string());
            }
            v
        }
        ComponentId::Fastfetch => {
            let mut v = vec![
                exe_str,
                "fastfetch-pane".to_string(),
                "--config-jsonc".to_string(),
                fastfetch_cfg.display().to_string(),
                "--powersave-flag".to_string(),
                ps_str,
                "--quote-file".to_string(),
                quote_file_str,
                "--refresh-seconds".to_string(),
                cfg.fastfetch.refresh_seconds.to_string(),
            ];
            if compact_fastfetch {
                v.push("--compact".to_string());
            }
            v
        }
        ComponentId::Cava => vec![
            exe_str,
            "cava-pane".to_string(),
            "--cava-conf".to_string(),
            cava_conf.display().to_string(),
        ],
        ComponentId::Matrix => vec![
            "cmatrix".to_string(),
            "-a".to_string(),
            "-b".to_string(),
            "-u".to_string(),
            "6".to_string(),
            "-C".to_string(),
            "magenta".to_string(),
        ],
        ComponentId::Pipes => {
            let mut v = vec![
                exe_str,
                "pipes-pane".to_string(),
                "--runner".to_string(),
                pipes_runner.display().to_string(),
                "--powersave-flag".to_string(),
                ps_str,
            ];
            if let Some(bin) = pipes_bin {
                v.push("--pipes-bin".to_string());
                v.push(bin.display().to_string());
            }
            v
        }
    }
}

fn spawn_daemon(exe: &Path, config_path: &Path, instance_id: &str, logs_dir: &Path) -> Result<()> {
    let _ = fs::create_dir_all(logs_dir);
    let log_file = fs::File::create(logs_dir.join("daemon.log")).ok();
    let stderr = log_file.map_or_else(Stdio::null, Stdio::from);

    Command::new(exe)
        .arg("--config")
        .arg(config_path)
        .arg("daemon")
        .arg("--instance")
        .arg(instance_id)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .map_err(|e| ShowcaseError::Process(format!("failed to spawn showcase daemon: {e}")))?;
    Ok(())
}

/// Find the Hyprland window address matching BOTH exact window `class` AND owning `pid`,
/// AND confirmed mapped with non-zero compositor geometry (preventing premature `preselect` /
/// `splitratio` dispatches before Hyprland tiles a newly spawned Kitty surface into dwindle).
#[must_use]
pub fn find_window_for_class_and_pid(clients: &[Client], class: &str, pid: u32) -> Option<String> {
    clients
        .iter()
        .find(|c| {
            c.class == class
                && u32::try_from(c.pid).ok() == Some(pid)
                && c.mapped
                && c.size[0] > 0
                && c.size[1] > 0
        })
        .map(|c| c.address.clone())
}

fn wait_for_window_class(
    client: &HyprlandClient,
    class: &str,
    pid: u32,
    timeout: Duration,
) -> Result<String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Ok(clients) = client.clients() {
            if let Some(addr) = find_window_for_class_and_pid(&clients, class, pid) {
                return Ok(addr);
            }
        }
        if !is_pid_alive(pid) {
            return Err(ShowcaseError::Process(format!(
                "{class} (pid={pid}) exited before mapping a Hyprland window"
            )));
        }
        thread::sleep(Duration::from_millis(60));
    }
    Err(ShowcaseError::Process(format!(
        "timed out waiting for Hyprland window class '{class}'"
    )))
}

fn wait_for_caller_exit(client: &HyprlandClient, wait_pid: Option<u32>, wait_window: Option<&str>) {
    if let Some(pid) = wait_pid {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && is_pid_alive(pid) {
            thread::sleep(Duration::from_millis(20));
        }
    }
    if let Some(addr) = wait_window {
        let deadline = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < deadline {
            let present = client
                .clients()
                .is_ok_and(|cs| cs.iter().any(|c| c.address == addr));
            if !present {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}

fn wait_pids_exit(pids: &HashSet<u32>, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !pids.iter().any(|&p| is_pid_alive(p)) {
            return;
        }
        thread::sleep(Duration::from_millis(40));
    }
}

/// Create `instance_dir` with strict `0o700` permissions (no umask TOCTOU), refusing symlinks
/// or directories not owned by the current effective UID.
pub fn ensure_secure_instance_dir(instance_dir: &Path) -> Result<()> {
    if let Some(parent) = instance_dir.parent() {
        if !parent.exists() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
    }
    match fs::symlink_metadata(instance_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err(ShowcaseError::Process(format!(
                    "refusing insecure non-directory or symlink runtime path: {}",
                    instance_dir.display()
                )));
            }
            let my_uid = rustix::process::geteuid().as_raw();
            if meta.uid() != my_uid {
                return Err(ShowcaseError::Process(format!(
                    "refusing runtime directory {} owned by uid {} (expected {})",
                    instance_dir.display(),
                    meta.uid(),
                    my_uid
                )));
            }
            fs::set_permissions(instance_dir, fs::Permissions::from_mode(0o700))?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(instance_dir)?;
        }
        Err(err) => return Err(err.into()),
    }
    Ok(())
}

fn is_showcase_kitty_pid(pid: u32) -> bool {
    let Ok(bytes) = fs::read(format!("/proc/{pid}/cmdline")) else {
        return false;
    };
    let replaced: Vec<u8> = bytes
        .into_iter()
        .map(|b| if b == 0 { b' ' } else { b })
        .collect();
    let cmd = String::from_utf8_lossy(&replaced);
    cmd.contains("material-showcase")
        && (cmd.contains("--class showcase-") || cmd.contains("--class material-showcase"))
}

fn pick_target_monitor<'a>(monitors: &'a [Monitor], active_name: &str) -> Result<&'a Monitor> {
    monitors
        .iter()
        .find(|m| !m.disabled && m.name == active_name)
        .or_else(|| monitors.iter().find(|m| !m.disabled && m.focused))
        .or_else(|| monitors.iter().find(|m| !m.disabled))
        .ok_or_else(|| ShowcaseError::Layout("no enabled Hyprland monitor found".to_string()))
}

pub fn verify_runtime_dependencies(cfg: &Config, paths: &ShowcasePaths) -> Result<()> {
    let mut missing = Vec::new();
    if find_executable("kitty").is_none() {
        missing.push("kitty");
    }
    for &c in &cfg.components.enabled {
        match c {
            ComponentId::Clock => {}
            ComponentId::Fastfetch => {
                if find_executable("fastfetch").is_none() {
                    missing.push("fastfetch");
                }
            }
            ComponentId::Cava => {
                if find_executable("cava").is_none() {
                    missing.push("cava");
                }
            }
            ComponentId::Matrix => {
                if find_executable("cmatrix").is_none() {
                    missing.push("cmatrix");
                }
            }
            ComponentId::Pipes => {
                if find_executable("bash").is_none() {
                    missing.push("bash");
                }
                if crate::panes::pipes::resolve_pipes_executable(paths, None).is_none() {
                    missing.push("pipes.sh");
                }
            }
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(ShowcaseError::MissingDependencies(missing.join(", ")))
    }
}

/// Locate an executable on `$PATH`.
#[must_use]
pub fn find_executable(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            if let Ok(meta) = fs::metadata(&candidate) {
                if meta.permissions().mode() & 0o111 != 0 {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn resolve_icon_mode(mode: IconMode) -> bool {
    match mode {
        IconMode::Nerd => true,
        IconMode::Ascii => false,
        IconMode::Auto => {
            if let Ok(out) = Command::new("fc-list").args([":", "family"]).output() {
                let families = String::from_utf8_lossy(&out.stdout);
                return families
                    .lines()
                    .any(|l| l.to_ascii_lowercase().contains("nerd font"));
            }
            false
        }
    }
}

fn resolve_fastfetch_config(paths: &ShowcasePaths, instance_dir: &Path) -> Result<PathBuf> {
    let user_override = paths.config_dir.join("fastfetch.jsonc");
    if user_override.is_file() {
        return Ok(user_override);
    }
    materialize_runtime_asset(paths, instance_dir, ASSET_FASTFETCH_JSONC, false)
}

/// Resolve an immutable asset across user data dir, `/usr/share/material-showcase`,
/// repository checkout relative to `current_exe()`, and current working directory.
#[must_use]
pub fn resolve_bundled_asset(paths: &ShowcasePaths, rel: &str) -> PathBuf {
    resolve_asset_on_disk(paths, rel).unwrap_or_else(|| paths.resolve_asset(rel))
}

const fn component_slug(c: ComponentId) -> &'static str {
    match c {
        ComponentId::Clock => "clock",
        ComponentId::Fastfetch => "fastfetch",
        ComponentId::Cava => "cava",
        ComponentId::Matrix => "matrix",
        ComponentId::Pipes => "pipes",
    }
}

const fn component_short_title(c: ComponentId) -> &'static str {
    match c {
        ComponentId::Clock => "Clock",
        ComponentId::Fastfetch => "Fastfetch",
        ComponentId::Cava => "CAVA",
        ComponentId::Matrix => "Matrix",
        ComponentId::Pipes => "Pipes",
    }
}

const fn component_window_title(c: ComponentId) -> &'static str {
    match c {
        ComponentId::Clock => "Material 3 Clock",
        ComponentId::Fastfetch => "Material 3 Fastfetch",
        ComponentId::Cava => "Material 3 CAVA",
        ComponentId::Matrix => "Material 3 Matrix",
        ComponentId::Pipes => "Material 3 Pipes",
    }
}

fn shell_quote(arg: &str) -> String {
    if arg
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '-' | '_' | ':' | '='))
    {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', "'\\''"))
    }
}
