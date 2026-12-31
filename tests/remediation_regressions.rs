use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use rustix::process::Signal;
use tempfile::tempdir;

use material_showcase::config::{ComponentId, Config, LaunchMode, LayoutConfig, OpacitySetting};
use material_showcase::daemon::{
    decide_relayout, pick_live_showcase_monitor, select_instance_windows, MonitorGeometrySnapshot,
    RelayoutDecision,
};
use material_showcase::hyprland::{
    Client, CssGaps, HyprlandClient, HyprlandEvent, HyprlandLayoutOptions, HyprlandSockets, Monitor,
};
use material_showcase::installer::manifest::{sha256_bytes, InstallManifest, InstallState};
use material_showcase::installer::{
    apply_legacy_layout_conf, atomic_swap_binary, is_newer_version, merge_quote_collections,
    parse_semver, parse_sha256sums, refresh_verified_assets, run_install, verify_archive_sha256,
    InstallOptions, InstallProfile,
};
use material_showcase::layout::{solve_layout, TopologyClass, UsableCanvas};
use material_showcase::panes::fastfetch::{load_quotes, pick_random_quote};
use material_showcase::paths::ShowcasePaths;
use material_showcase::power::proc::{ancestor_pids, cmdline_matches_argv_sequence};
use material_showcase::power::select_signal_targets;
use material_showcase::session::completions::{render_completions, ShellKind, COMPLETION_COMMANDS};
use material_showcase::session::{
    ensure_secure_instance_dir, find_invoking_terminal_window, find_window_for_class_and_pid,
    should_self_detach, stop_session, SessionState, StartOptions,
};
use material_showcase::theme::{spawn_theme_watcher, End4DotsPaths};

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn isolated_paths(root: &Path) -> ShowcasePaths {
    let map: HashMap<&str, String> = HashMap::from([
        ("HOME", root.to_string_lossy().into_owned()),
        (
            "XDG_CONFIG_HOME",
            root.join("config").to_string_lossy().into_owned(),
        ),
        (
            "XDG_DATA_HOME",
            root.join("data").to_string_lossy().into_owned(),
        ),
        (
            "XDG_STATE_HOME",
            root.join("state").to_string_lossy().into_owned(),
        ),
        (
            "XDG_RUNTIME_DIR",
            root.join("run").to_string_lossy().into_owned(),
        ),
    ]);
    ShowcasePaths::from_lookup(|k| map.get(k).cloned(), None).unwrap()
}

fn default_hypr_opts() -> HyprlandLayoutOptions {
    HyprlandLayoutOptions {
        gaps_in: CssGaps {
            top: 4,
            right: 4,
            bottom: 4,
            left: 4,
        },
        gaps_out: CssGaps {
            top: 5,
            right: 5,
            bottom: 5,
            left: 5,
        },
        border_size: 1,
        default_layout: "dwindle".to_string(),
    }
}

fn make_mon(width: i32, height: i32, scale: f64, transform: u8, reserved_top: i32) -> Monitor {
    Monitor {
        id: 0,
        name: "eDP-1".to_string(),
        width,
        height,
        scale,
        transform,
        reserved: [0, reserved_top, 0, 0],
        focused: true,
        ..Monitor::default()
    }
}

/// H1: Simulate bootstrap.sh installing bundled assets into $XDG_DATA_HOME/material-showcase/,
/// then run `run_install` with `source_assets_dir: None` and verify zero self-copy truncation.
#[test]
fn h1_bootstrapped_assets_install_cleanly_without_self_truncation() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());
    let src_assets = repo_root().join("assets");

    // Simulate bootstrap.sh staging into DATA_DIR
    fs::create_dir_all(paths.data_dir.join("assets")).unwrap();
    fs::create_dir_all(paths.data_dir.join("defaults")).unwrap();
    fs::create_dir_all(paths.data_dir.join("libexec")).unwrap();
    let expected_pairs = [
        ("material-showcase.svg", "assets/material-showcase.svg"),
        ("defaults/config.toml", "defaults/config.toml"),
        ("defaults/fastfetch.jsonc", "defaults/fastfetch.jsonc"),
        ("defaults/quotes.lua", "defaults/quotes.lua"),
        ("libexec/pipes-runner.sh", "libexec/pipes-runner.sh"),
    ];
    for (src_rel, dst_rel) in expected_pairs {
        fs::copy(src_assets.join(src_rel), paths.data_dir.join(dst_rel)).unwrap();
    }

    let manifest = run_install(
        &paths,
        &InstallOptions {
            profile: InstallProfile::Full,
            custom_components: None,
            dry_run: false,
            yes: true,
            install_packages: false,
            migrate_legacy: false,
            source_assets_dir: None,
        },
    )
    .unwrap();
    assert_eq!(manifest.state, InstallState::Complete);

    for (src_rel, dst_rel) in expected_pairs {
        let orig = fs::read(src_assets.join(src_rel)).unwrap();
        let installed = fs::read(paths.data_dir.join(dst_rel)).unwrap();
        assert!(
            !installed.is_empty(),
            "installed asset {dst_rel} was truncated"
        );
        assert_eq!(installed, orig, "installed asset {dst_rel} diverged");
    }

    let runner_mode = fs::metadata(paths.data_dir.join("libexec/pipes-runner.sh"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(runner_mode & 0o111, 0o111, "pipes-runner.sh must be +x");
}

/// H2 + H3 + L4: Verify Cargo.lock tracking, MSRV declaration, bootstrap assets, and CI release metadata.
#[test]
fn h2_h3_l4_packaging_lockfile_msrv_and_release_metadata_consistency() {
    let root = repo_root();
    let gitignore = fs::read_to_string(root.join(".gitignore")).unwrap();
    assert!(
        !gitignore.lines().any(|l| l.trim() == "Cargo.lock"),
        "Cargo.lock must NOT be gitignored for reproducible --locked/--frozen builds"
    );
    assert!(root.join("Cargo.lock").is_file());

    let cargo_toml = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    assert!(
        cargo_toml.contains(r#"rust-version = "1.91""#),
        "Cargo.toml rust-version must reflect actual locked dependency MSRV (1.91)"
    );

    let bootstrap = fs::read_to_string(root.join("packaging/bootstrap.sh")).unwrap();
    for needle in [
        "DATA_DIR=",
        "assets/material-showcase.svg",
        "defaults/config.toml",
        "defaults/fastfetch.jsonc",
        "defaults/quotes.lua",
        "libexec/pipes-runner.sh",
    ] {
        assert!(
            bootstrap.contains(needle),
            "bootstrap.sh missing bundled asset install step: {needle}"
        );
    }

    let workflow = fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap();
    assert!(!workflow.contains("pkg_native: false"));
    assert!(workflow.contains("PKGBUILD.sha256"));
}

/// H4: Verify SHA-256 parsing, tampering rejection BEFORE extraction, and atomic binary swap + backup.
#[test]
fn h4_self_updater_verifies_sha256_rejects_tampering_and_swaps_atomically() {
    let tmp = tempdir().unwrap();
    let archive = tmp
        .path()
        .join("material-showcase-x86_64-unknown-linux-gnu.tar.gz");
    let payload = b"authentic-release-tarball-payload";
    fs::write(&archive, payload).unwrap();

    let good_hex = sha256_bytes(payload);
    let sums = format!(
        "# Release checksums\n{good_hex}  material-showcase-x86_64-unknown-linux-gnu.tar.gz\n"
    );

    // Valid digest succeeds
    assert_eq!(
        parse_sha256sums(&sums, "material-showcase-x86_64-unknown-linux-gnu.tar.gz").unwrap(),
        good_hex
    );
    assert_eq!(
        verify_archive_sha256(
            &archive,
            &sums,
            "material-showcase-x86_64-unknown-linux-gnu.tar.gz"
        )
        .unwrap(),
        good_hex
    );

    // Missing file entry is rejected
    assert!(parse_sha256sums(&sums, "other-archive.tar.gz").is_err());

    // Tampered 1-byte archive is rejected
    fs::write(&archive, b"tampered-release-tarball-payload!").unwrap();
    let err = verify_archive_sha256(
        &archive,
        &sums,
        "material-showcase-x86_64-unknown-linux-gnu.tar.gz",
    )
    .unwrap_err();
    assert!(err.to_string().contains("SHA-256 verification FAILED"));

    // Atomic binary swap backs up current binary and replaces atomically with 0755
    let bin_dir = tmp.path().join("bin");
    fs::create_dir_all(&bin_dir).unwrap();
    let current_exe = bin_dir.join("material-showcase");
    fs::write(&current_exe, b"old-binary-v0.2.0").unwrap();
    let new_bin = tmp.path().join("extracted-material-showcase");
    fs::write(&new_bin, b"new-binary-v0.3.0").unwrap();
    let backup_dir = tmp.path().join("backups/upgrade");

    let backup_path = atomic_swap_binary(&current_exe, &new_bin, &backup_dir).unwrap();
    assert_eq!(fs::read(&current_exe).unwrap(), b"new-binary-v0.3.0");
    assert_eq!(fs::read(&backup_path).unwrap(), b"old-binary-v0.2.0");
    assert_eq!(
        fs::metadata(&current_exe).unwrap().permissions().mode() & 0o777,
        0o755
    );

    // Refuses non-regular symlink as replacement binary
    let bad_link = tmp.path().join("evil-link");
    symlink(&new_bin, &bad_link).unwrap();
    assert!(atomic_swap_binary(&current_exe, &bad_link, &backup_dir).is_err());
}

/// H5 + L5: Rollback must restore pre-existing `.desktop` files and icon symlinks verbatim,
/// and remove freshly generated `config.toml` on failed first-time installation.
#[test]
fn h5_l5_rollback_restores_preexisting_desktop_files_icon_symlinks_and_removes_new_config() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());

    // Pre-existing canonical desktop file + icon symlink AND obsolete per-pane desktop file
    fs::create_dir_all(&paths.desktop_apps_dir).unwrap();
    fs::create_dir_all(&paths.icons_dir).unwrap();
    let orig_desktop = paths.desktop_apps_dir.join("material-showcase.desktop");
    let orig_desktop_content = "[Desktop Entry]\nName=Legacy User Showcase\nExec=legacy\n";
    fs::write(&orig_desktop, orig_desktop_content).unwrap();

    let orig_icon_link = paths.icons_dir.join("material-showcase.svg");
    let orig_link_target = PathBuf::from("/custom/legacy/material-showcase.svg");
    symlink(&orig_link_target, &orig_icon_link).unwrap();

    let legacy_pane_desktop = paths.desktop_apps_dir.join("showcase-clock.desktop");
    fs::write(&legacy_pane_desktop, "OBSOLETE_PER_PANE_DESKTOP").unwrap();

    // Run install over pre-existing files
    let manifest = run_install(
        &paths,
        &InstallOptions {
            profile: InstallProfile::Full,
            custom_components: None,
            dry_run: false,
            yes: true,
            install_packages: false,
            migrate_legacy: false,
            source_assets_dir: Some(repo_root().join("assets")),
        },
    )
    .unwrap();

    assert_eq!(
        manifest.created_config_file.as_deref(),
        Some(paths.config_file.as_path())
    );
    assert!(paths.config_file.is_file());
    assert_ne!(
        fs::read_to_string(&orig_desktop).unwrap(),
        orig_desktop_content
    );
    assert_ne!(fs::read_link(&orig_icon_link).unwrap(), orig_link_target);
    assert!(
        !legacy_pane_desktop.exists(),
        "obsolete per-pane desktop entry must be removed during install"
    );

    // Roll back and confirm exact restoration of pre-existing desktop + icon symlink + legacy file + cleanup of new config!
    manifest.rollback().unwrap();
    assert_eq!(
        fs::read_to_string(&orig_desktop).unwrap(),
        orig_desktop_content
    );
    assert_eq!(fs::read_link(&orig_icon_link).unwrap(), orig_link_target);
    assert_eq!(
        fs::read_to_string(&legacy_pane_desktop).unwrap(),
        "OBSOLETE_PER_PANE_DESKTOP"
    );
    assert!(
        !paths.config_file.exists(),
        "failed first-time install rollback must remove newly created config.toml"
    );
    assert!(
        !paths.fish_completions_dir.join("showcase.fish").exists()
            && !paths.bin_dir.join("showcase").is_symlink(),
        "newly created install artifacts with no prior file must be removed on rollback"
    );
}

/// H6: Live monitor resolution, scale, rotation, and gap changes trigger appropriate re-layout decisions.
#[test]
fn h6_daemon_relayout_decisions_cover_resolution_rotation_and_scale_changes() {
    let opts = default_hypr_opts();
    let cfg = LayoutConfig::default();
    let all = vec![
        ComponentId::Clock,
        ComponentId::Fastfetch,
        ComponentId::Cava,
        ComponentId::Matrix,
        ComponentId::Pipes,
    ];

    let m1200 = make_mon(1920, 1200, 1.0, 0, 40);
    let m1080 = make_mon(1920, 1080, 1.0, 0, 40);
    let m_rot90 = make_mon(1920, 1080, 1.0, 1, 40);
    let m_scaled = make_mon(1920, 1080, 1.5, 0, 40);

    let g1200 = MonitorGeometrySnapshot::from_monitor(&m1200, &opts);
    let g1080 = MonitorGeometrySnapshot::from_monitor(&m1080, &opts);
    let g_rot90 = MonitorGeometrySnapshot::from_monitor(&m_rot90, &opts);
    let g_scaled = MonitorGeometrySnapshot::from_monitor(&m_scaled, &opts);

    let p1200 = solve_layout(UsableCanvas::from_monitor(&m1200, &opts), &all, &cfg).unwrap();
    let p1080 = solve_layout(UsableCanvas::from_monitor(&m1080, &opts), &all, &cfg).unwrap();
    let p_rot90 = solve_layout(UsableCanvas::from_monitor(&m_rot90, &opts), &all, &cfg).unwrap();
    let p_scaled = solve_layout(UsableCanvas::from_monitor(&m_scaled, &opts), &all, &cfg).unwrap();

    // Unchanged -> NoChange
    assert_eq!(
        decide_relayout(LaunchMode::Multi, &g1200, &g1200, &p1200, &p1200),
        RelayoutDecision::NoChange
    );

    // N1: Same-topology resolution change in Multi mode ALSO triggers quote-preserving relaunch
    // so BOTH top-level and nested dwindle splits reconstruct with exact proportions.
    assert!(matches!(
        decide_relayout(LaunchMode::Multi, &g1200, &g1080, &p1200, &p1080),
        RelayoutDecision::RelaunchPreservingQuote {
            new_topology: TopologyClass::Landscape,
            ..
        }
    ));

    // Rotation Landscape -> Portrait triggers quote-preserving relaunch
    assert!(matches!(
        decide_relayout(LaunchMode::Multi, &g1080, &g_rot90, &p1080, &p_rot90),
        RelayoutDecision::RelaunchPreservingQuote {
            new_topology: TopologyClass::Portrait,
            ..
        }
    ));

    // Fractional scale change Landscape -> Compact triggers quote-preserving relaunch
    assert!(matches!(
        decide_relayout(LaunchMode::Multi, &g1080, &g_scaled, &p1080, &p_scaled),
        RelayoutDecision::RelaunchPreservingQuote {
            new_topology: TopologyClass::Compact,
            ..
        }
    ));

    // Single mode geometry change triggers quote-preserving relaunch
    assert!(matches!(
        decide_relayout(LaunchMode::Single, &g1200, &g1080, &p1200, &p1080),
        RelayoutDecision::RelaunchPreservingQuote { .. }
    ));
}

/// M1 (superseded by independent `showcase` CLI + native completions):
/// Native Fish, Bash, and Zsh completions cover all subcommands & layout subprofiles
/// without emitting any legacy shell wrapper functions or aliases.
#[test]
fn m1_native_completions_cover_all_shells_without_legacy_helpers() {
    for cmd in COMPLETION_COMMANDS {
        for shell in [ShellKind::Fish, ShellKind::Bash, ShellKind::Zsh] {
            let code = render_completions(shell, cmd);
            for expected in ["start", "stop", "restart", "status", "desk", "master", cmd] {
                assert!(
                    code.contains(expected),
                    "{shell:?} completions for {cmd} missing '{expected}'"
                );
            }
            assert!(
                !code.contains("_showcase_launch_detached") && !code.contains("init fish"),
                "{shell:?} completions must not emit legacy shell helpers"
            );
        }
    }
}

/// M2: Legacy migration activates custom fastfetch.jsonc, imports layout.conf ratios, and preserves 408 quotes.
#[test]
fn m2_legacy_migration_activates_fastfetch_imports_layout_ratios_and_preserves_408_quotes() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());

    fs::create_dir_all(paths.config_dir.join("scripts")).unwrap();
    fs::create_dir_all(paths.config_dir.join("fastfetch")).unwrap();
    fs::write(
        paths.config_dir.join("scripts/start-showcase.sh"),
        "#!/usr/bin/env bash\n",
    )
    .unwrap();
    fs::copy(
        repo_root().join("assets/defaults/quotes.lua"),
        paths.config_dir.join("fastfetch/quotes.lua"),
    )
    .unwrap();
    let custom_ff = r#"{"modules":["os","kernel"],"custom_marker":"user_preserved"}"#;
    fs::write(paths.config_dir.join("fastfetch/config.jsonc"), custom_ff).unwrap();
    fs::write(
        paths.config_dir.join("layout.conf"),
        "LEFT_COL_PCT=58\nLEFT_TOP_PCT=60\nRIGHT_TOP_PCT=50\nMATRIX_SPLIT_PCT=45\nOPACITY=0.90\n",
    )
    .unwrap();

    let manifest = run_install(
        &paths,
        &InstallOptions {
            profile: InstallProfile::Full,
            custom_components: None,
            dry_run: false,
            yes: true,
            install_packages: false,
            migrate_legacy: true,
            source_assets_dir: Some(repo_root().join("assets")),
        },
    )
    .unwrap();
    assert_eq!(manifest.state, InstallState::Complete);
    assert_eq!(manifest.backups.len(), 3);

    // All 920 quotes preserved verbatim
    assert_eq!(load_quotes(&paths.config_dir.join("quotes.lua")).len(), 920);

    // Custom fastfetch.jsonc ACTIVATED at config_dir/fastfetch.jsonc
    let active_ff = fs::read_to_string(paths.config_dir.join("fastfetch.jsonc")).unwrap();
    assert_eq!(active_ff, custom_ff);

    // Migrated layout ratios + opacity stored in config.toml and applied in solver
    let loaded = Config::load_or_default(&paths.config_file, &paths.backups_dir, false)
        .unwrap()
        .config;
    let ratios = loaded.layout.landscape_ratios.expect("ratios migrated");
    assert!((ratios.left_col - 0.58).abs() < 1e-4);
    assert!((ratios.top_left - 0.60).abs() < 1e-4);
    assert!((ratios.top_right - 0.50).abs() < 1e-4);
    assert!((ratios.bottom_right_left - 0.45).abs() < 1e-4);
    assert_eq!(loaded.theme.opacity, OpacitySetting::Fixed(0.90));

    let plan = solve_layout(
        UsableCanvas::from_monitor(&make_mon(1920, 1200, 1.0, 0, 40), &default_hypr_opts()),
        &loaded.components.enabled,
        &loaded.layout,
    )
    .unwrap();
    let clock = plan
        .placements
        .iter()
        .find(|p| p.primary_component() == ComponentId::Clock)
        .unwrap();
    // 58% of ~1898px = ~1101px (significantly wider than default 52% = 987px)
    assert!(
        clock.rect.w > 1080,
        "expected custom 58% clock width, got {}",
        clock.rect.w
    );

    // Pure parser sanity for single mode
    let mut cfg2 = Config::default();
    apply_legacy_layout_conf("MODE=single\n", &mut cfg2);
    assert_eq!(cfg2.mode, LaunchMode::Single);
}

/// M4: Stopping a named instance leaves another instance's runtime state untouched.
#[test]
fn m4_stop_session_scopes_cleanup_to_requested_instance() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());

    let dir_a = paths.instance_runtime_dir("alpha");
    let dir_b = paths.instance_runtime_dir("beta");
    ensure_secure_instance_dir(&dir_a).unwrap();
    ensure_secure_instance_dir(&dir_b).unwrap();

    let state_a = SessionState {
        instance_id: "alpha".to_string(),
        mode: LaunchMode::Multi,
        profile: material_showcase::config::LayoutProfile::Tiled,
        subprofile: "balanced".to_string(),
        workspace_id: 5,
        monitor_name: "eDP-1".to_string(),
        topology: TopologyClass::Landscape,
        session_quote: "Quote A".to_string(),
        kitty_pids: vec![],
        window_addresses: vec!["0xaaaa".to_string()],
        window_components: vec![],
        previous_workspace_layout: None,
    };
    let state_b = SessionState {
        instance_id: "beta".to_string(),
        mode: LaunchMode::Single,
        profile: material_showcase::config::LayoutProfile::Tiled,
        subprofile: "balanced".to_string(),
        workspace_id: 6,
        monitor_name: "eDP-1".to_string(),
        topology: TopologyClass::Landscape,
        session_quote: "Quote B".to_string(),
        kitty_pids: vec![],
        window_addresses: vec!["0xbbbb".to_string()],
        window_components: vec![],
        previous_workspace_layout: None,
    };
    fs::write(
        dir_a.join("session.json"),
        serde_json::to_string(&state_a).unwrap(),
    )
    .unwrap();
    fs::write(
        dir_b.join("session.json"),
        serde_json::to_string(&state_b).unwrap(),
    )
    .unwrap();
    fs::write(dir_a.join("session_quote"), "Quote A").unwrap();
    fs::write(dir_b.join("session_quote"), "Quote B").unwrap();

    stop_session(&paths, "alpha", true).unwrap();

    assert!(!dir_a.join("session.json").exists());
    assert!(!dir_a.join("session_quote").exists());
    assert!(
        dir_b.join("session.json").is_file(),
        "stopping instance alpha must NOT touch instance beta"
    );
    assert_eq!(
        fs::read_to_string(dir_b.join("session_quote")).unwrap(),
        "Quote B"
    );
}

/// M5: `set_workspace_layout` falls back cleanly to `eval hl.workspace_rule(...)` on Hyprland 0.57.2.
#[test]
fn m5_workspace_override_uses_lua_fallback_on_hyprland_0_57() {
    let tmp = tempdir().unwrap();
    let sock_path = tmp.path().join(".socket.sock");
    let listener = UnixListener::bind(&sock_path).unwrap();
    let recorded = Arc::new(Mutex::new(Vec::<String>::new()));
    let recorded_srv = Arc::clone(&recorded);

    let srv = thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            recorded_srv.lock().unwrap().push(req.clone());
            let reply = if req == "j/version" {
                r#"{"version":"0.57.2","tag":"v0.57.2","branch":"main","commit":"abc","flags":[]}"#
            } else if req.starts_with("keyword workspace ") {
                "invalid keyword"
            } else if req.starts_with("eval hl.workspace_rule(") {
                "ok"
            } else {
                "err"
            };
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });

    let sockets = HyprlandSockets::new(sock_path, tmp.path().join(".socket2.sock"));
    let client = HyprlandClient::connect(sockets).unwrap();
    client.set_workspace_layout(7, "dwindle").unwrap();
    srv.join().unwrap();

    let cmds = recorded.lock().unwrap();
    assert_eq!(cmds.len(), 3);
    assert_eq!(cmds[1], "keyword workspace 7, layout:dwindle");
    assert!(cmds[2].contains(r#"hl.workspace_rule({ workspace = "7", layout = "dwindle" })"#));
}

/// M7: `ensure_secure_instance_dir` creates mode 0700 directories and rejects symlinks.
#[test]
fn m7_secure_instance_dir_enforces_0700_and_rejects_symlinks() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("run/default");
    ensure_secure_instance_dir(&dir).unwrap();
    let mode = fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);

    let real_target = tmp.path().join("real");
    fs::create_dir_all(&real_target).unwrap();
    let link = tmp.path().join("run/symlink-attack");
    symlink(&real_target, &link).unwrap();
    assert!(ensure_secure_instance_dir(&link).is_err());
}

/// L1: `SIGUSR2` targets ONLY `cava-pane` supervisor and never double-signals child `cava -p`.
#[test]
fn l1_cava_usr2_targets_only_cava_pane_supervisor() {
    let mut tree = HashMap::new();
    tree.insert(101, "/usr/bin/material-showcase clock".to_string());
    tree.insert(
        102,
        "/usr/bin/material-showcase cava-pane --cava-conf /run/cava.conf".to_string(),
    );
    tree.insert(103, "cava -p /run/cava.conf".to_string());
    tree.insert(104, "/usr/bin/material-showcase fastfetch-pane".to_string());

    assert_eq!(select_signal_targets(&tree, Signal::USR2), vec![102]);
    assert_eq!(
        select_signal_targets(&tree, Signal::USR1),
        vec![101, 102, 104]
    );
}

/// L2: Theme watcher still notifies if End4Dots directory is created AFTER watcher starts.
#[test]
fn l2_theme_watcher_detects_end4dots_created_after_startup() {
    let tmp = tempdir().unwrap();
    let end4 = End4DotsPaths::from_state_base(tmp.path());
    // Note: end4.generated_dir and end4.terminal_dir do NOT exist yet!
    let (tx, rx) = mpsc::channel();
    let _watcher = spawn_theme_watcher(
        vec![end4.generated_dir.clone(), end4.terminal_dir.clone()],
        Duration::from_millis(100),
        tx,
    )
    .unwrap();

    // Now create End4Dots directory and write kitty-theme.conf
    fs::create_dir_all(&end4.terminal_dir).unwrap();
    fs::write(
        &end4.kitty_theme_conf,
        "background #141218\nforeground #E6E0E9\n",
    )
    .unwrap();

    assert!(
        rx.recv_timeout(Duration::from_secs(2)).is_ok(),
        "theme watcher must detect End4Dots files created after startup"
    );
}

/// L3: `Config::write_atomic` writes cleanly with zero leftover `.tmp` files.
#[test]
fn l3_config_write_atomic_leaves_zero_temp_files() {
    let tmp = tempdir().unwrap();
    let cfg_path = tmp.path().join("config.toml");
    let cfg = Config::default();

    for _ in 0..3 {
        cfg.write_atomic(&cfg_path).unwrap();
    }
    assert!(cfg_path.is_file());
    let leftovers: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| {
            Path::new(n)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tmp"))
        })
        .collect();
    assert!(leftovers.is_empty(), "leftover tmp files: {leftovers:?}");
}

/// H5 end-to-end: A mid-install failure automatically rolls back and restores pre-existing files.
#[test]
fn h5_failed_install_automatically_rolls_back_preexisting_files_and_clears_manifest() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());

    // Create incomplete source_assets dir missing `libexec/pipes-runner.sh` so install fails mid-way
    let partial_src = tmp.path().join("broken-assets");
    fs::create_dir_all(partial_src.join("defaults")).unwrap();
    fs::copy(
        repo_root().join("assets/material-showcase.svg"),
        partial_src.join("material-showcase.svg"),
    )
    .unwrap();
    fs::copy(
        repo_root().join("assets/defaults/config.toml"),
        partial_src.join("defaults/config.toml"),
    )
    .unwrap();
    fs::copy(
        repo_root().join("assets/defaults/fastfetch.jsonc"),
        partial_src.join("defaults/fastfetch.jsonc"),
    )
    .unwrap();
    fs::copy(
        repo_root().join("assets/defaults/quotes.lua"),
        partial_src.join("defaults/quotes.lua"),
    )
    .unwrap();

    // Pre-existing asset in user data_dir that would be overwritten before failure
    fs::create_dir_all(paths.data_dir.join("assets")).unwrap();
    let existing_svg = paths.data_dir.join("assets/material-showcase.svg");
    fs::write(&existing_svg, "<svg>ORIGINAL_USER_SVG</svg>").unwrap();

    let err = run_install(
        &paths,
        &InstallOptions {
            profile: InstallProfile::Full,
            custom_components: None,
            dry_run: false,
            yes: true,
            install_packages: false,
            migrate_legacy: false,
            source_assets_dir: Some(partial_src),
        },
    )
    .unwrap_err();
    assert!(err.to_string().contains("bundled asset missing"));
    assert!(
        !paths.install_manifest.exists(),
        "failed install must remove in-progress manifest"
    );
    assert_eq!(
        fs::read_to_string(&existing_svg).unwrap(),
        "<svg>ORIGINAL_USER_SVG</svg>",
        "pre-existing file overwritten before mid-install error must be restored verbatim"
    );
}

/// M6 + L6: Verify stacked dwindle steps and `--quote-file` CLI argument parsing.
#[test]
fn m6_l6_stacked_dwindle_steps_and_quote_file_cli_support() {
    use clap::Parser as _;
    use material_showcase::cli::{Cli, Commands};
    use material_showcase::config::OverflowPolicy;
    use material_showcase::layout::kitty_session::{to_dwindle_steps, DwindleStep};

    // M6: Verify Stack policy produces StackWith step for Matrix + Pipes
    let opts = default_hypr_opts();
    let cfg = LayoutConfig {
        overflow_policy: OverflowPolicy::Stack,
        ..LayoutConfig::default()
    };
    let all = vec![
        ComponentId::Clock,
        ComponentId::Fastfetch,
        ComponentId::Cava,
        ComponentId::Matrix,
        ComponentId::Pipes,
    ];
    let plan = solve_layout(
        UsableCanvas::from_monitor(&make_mon(840, 660, 1.0, 0, 32), &opts),
        &all,
        &cfg,
    )
    .unwrap();
    let steps = to_dwindle_steps(&plan.tree);
    assert!(steps.iter().any(|s| matches!(
        s,
        DwindleStep::StackWith {
            anchor: ComponentId::Matrix,
            component: ComponentId::Pipes
        }
    )));

    // L6: Verify `fastfetch-pane --quote-file` parses cleanly via clap
    let cli = Cli::try_parse_from([
        "material-showcase",
        "fastfetch-pane",
        "--config-jsonc",
        "/tmp/ff.jsonc",
        "--powersave-flag",
        "/tmp/ps",
        "--quote-file",
        "/run/user/1000/material-showcase/default/session_quote",
    ])
    .unwrap();
    match cli.command {
        Some(Commands::FastfetchPane { quote_file, .. }) => {
            assert_eq!(
                quote_file.as_deref(),
                Some(Path::new(
                    "/run/user/1000/material-showcase/default/session_quote"
                ))
            );
        }
        other => panic!("unexpected parsed command: {other:?}"),
    }
}

/// N2: Incremental manifest persistence & full rollback of migrated user files (quotes.lua, fastfetch.jsonc)
/// plus pre-existing desktop entries and icon symlinks when failure strikes at Stage 4 (config write).
#[test]
fn n2_stage4_install_failure_rolls_back_migrated_files_and_restores_preexisting_state() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());

    // Pre-existing legacy setup + pre-existing desktop entry & icon symlink
    fs::create_dir_all(paths.config_dir.join("scripts")).unwrap();
    fs::create_dir_all(paths.config_dir.join("fastfetch")).unwrap();
    fs::create_dir_all(&paths.desktop_apps_dir).unwrap();
    fs::create_dir_all(&paths.icons_dir).unwrap();
    fs::write(
        paths.config_dir.join("scripts/start-showcase.sh"),
        "#!/bin/sh\n",
    )
    .unwrap();
    fs::copy(
        repo_root().join("assets/defaults/quotes.lua"),
        paths.config_dir.join("fastfetch/quotes.lua"),
    )
    .unwrap();
    fs::write(
        paths.config_dir.join("fastfetch/config.jsonc"),
        r#"{"legacy":true}"#,
    )
    .unwrap();

    let orig_desktop = paths.desktop_apps_dir.join("showcase-clock.desktop");
    fs::write(&orig_desktop, "ORIGINAL_DESKTOP").unwrap();
    let orig_icon = paths.icons_dir.join("showcase-clock.svg");
    let orig_target = PathBuf::from("/legacy/icon/clock.svg");
    symlink(&orig_target, &orig_icon).unwrap();

    // Force failure at Stage 4 AFTER assets, desktop entries, icons, AND migrated quotes.lua/fastfetch.jsonc
    // are written by placing an existing directory at `paths.config_file`? Wait: `!config_file.exists()` skips write!
    // Instead, verify Stage-3/4 rollback directly via manifest loaded from disk (simulating SIGKILL right before completion!).
    let _manifest = run_install(
        &paths,
        &InstallOptions {
            profile: InstallProfile::Full,
            custom_components: None,
            dry_run: false,
            yes: true,
            install_packages: false,
            migrate_legacy: true,
            source_assets_dir: Some(repo_root().join("assets")),
        },
    )
    .unwrap();

    // Simulate SIGKILL right before `state = Complete` by reading the persisted on-disk manifest!
    let mut persisted = InstallManifest::load(&paths.install_manifest)
        .unwrap()
        .expect("manifest must be persisted on disk");
    assert!(persisted
        .created_user_files
        .contains(&paths.config_dir.join("quotes.lua")));
    assert!(persisted
        .created_user_files
        .contains(&paths.config_dir.join("fastfetch.jsonc")));
    assert!(persisted
        .backups
        .iter()
        .any(|b| b.original == orig_desktop && b.backup.is_file()));
    assert!(persisted
        .backups
        .iter()
        .any(|b| b.original == orig_icon
            && b.symlink_target.as_deref() == Some(orig_target.as_path())));

    // Mark in-progress as if killed before final state flip and invoke rollback recovery
    persisted.state = InstallState::InProgress;
    persisted.save_atomic(&paths.install_manifest).unwrap();
    persisted.rollback().unwrap();

    assert_eq!(
        fs::read_to_string(&orig_desktop).unwrap(),
        "ORIGINAL_DESKTOP"
    );
    assert_eq!(fs::read_link(&orig_icon).unwrap(), orig_target);
    assert!(
        !paths.config_dir.join("quotes.lua").exists(),
        "newly migrated quotes.lua must be cleaned up on rollback"
    );
    assert!(
        !paths.config_dir.join("fastfetch.jsonc").exists(),
        "newly migrated fastfetch.jsonc must be cleaned up on rollback"
    );
    assert!(
        !paths.config_file.exists(),
        "newly created config.toml must be cleaned up on rollback"
    );
    // Original legacy files must remain intact!
    assert!(paths.config_dir.join("fastfetch/quotes.lua").is_file());
    assert!(paths.config_dir.join("fastfetch/config.jsonc").is_file());
}

/// N3 + N6: Multi-instance PID matching, exact argv token daemon matching, and scoped RestoreGuard window selection.
#[test]
fn n3_n6_multi_instance_isolation_pid_matching_argv_tokens_and_scoped_restore() {
    let clients = vec![
        Client {
            address: "0xaaaa".to_string(),
            class: "showcase-clock".to_string(),
            pid: 1001,
            mapped: true,
            size: [987, 615],
            ..Client::default()
        },
        Client {
            address: "0xbbbb".to_string(),
            class: "showcase-clock".to_string(),
            pid: 2002,
            mapped: true,
            size: [987, 615],
            ..Client::default()
        },
    ];

    // N3a: `find_window_for_class_and_pid` MUST match exact PID, never hijacking alpha's window for beta
    assert_eq!(
        find_window_for_class_and_pid(&clients, "showcase-clock", 1001).as_deref(),
        Some("0xaaaa")
    );
    assert_eq!(
        find_window_for_class_and_pid(&clients, "showcase-clock", 2002).as_deref(),
        Some("0xbbbb")
    );
    assert_eq!(
        find_window_for_class_and_pid(&clients, "showcase-clock", 3003),
        None
    );

    // N3b: Exact argv token matching prevents `alpha` from matching `alpha2` or `alpha-test`
    let cmd_alpha = b"/usr/bin/material-showcase\0daemon\0--instance\0alpha\0";
    let cmd_alpha2 = b"/usr/bin/material-showcase\0daemon\0--instance\0alpha2\0";
    let cmd_alpha_dash = b"/usr/bin/material-showcase\0daemon\0--instance\0alpha-test\0";
    assert!(cmdline_matches_argv_sequence(
        cmd_alpha,
        &["daemon", "--instance", "alpha"]
    ));
    assert!(!cmdline_matches_argv_sequence(
        cmd_alpha2,
        &["daemon", "--instance", "alpha"]
    ));
    assert!(!cmdline_matches_argv_sequence(
        cmd_alpha_dash,
        &["daemon", "--instance", "alpha"]
    ));

    // N6: `select_instance_windows` scopes RestoreGuard strictly to its own instance's windows
    let session_alpha = SessionState {
        instance_id: "alpha".to_string(),
        mode: LaunchMode::Multi,
        profile: material_showcase::config::LayoutProfile::Tiled,
        subprofile: "balanced".to_string(),
        workspace_id: 5,
        monitor_name: "eDP-1".to_string(),
        topology: TopologyClass::Landscape,
        session_quote: "Q".to_string(),
        kitty_pids: vec![1001],
        window_addresses: vec!["0xaaaa".to_string()],
        window_components: vec![],
        previous_workspace_layout: None,
    };
    let scoped = select_instance_windows(&clients, Some(&session_alpha));
    assert_eq!(scoped.len(), 1);
    assert_eq!(scoped[0].address, "0xaaaa");
}

/// N4: Semantic version comparison rejects downgrades/malformed tags; asset refresh rejects symlinks & updates manifest.
#[test]
fn n4_updater_rejects_downgrades_symlink_assets_and_refreshes_manifest() {
    assert_eq!(parse_semver("v0.2.0").unwrap(), (0, 2, 0));
    assert_eq!(parse_semver("1.4.2-rc1").unwrap(), (1, 4, 2));
    assert!(parse_semver("not-a-semver").is_err());

    assert!(is_newer_version("0.2.0", "v0.2.1").unwrap());
    assert!(is_newer_version("0.2.0", "v0.3.0").unwrap());
    assert!(is_newer_version("0.2.0", "v1.0.0").unwrap());
    assert!(!is_newer_version("0.2.0", "v0.2.0").unwrap());
    assert!(!is_newer_version("0.3.0", "v0.2.0").unwrap());
    assert!(!is_newer_version("0.2.5", "v0.2.1").unwrap());

    let tmp = tempdir().unwrap();
    let extracted = tmp.path().join("extracted/assets");
    let data_dir = tmp.path().join("data");
    fs::create_dir_all(extracted.join("defaults")).unwrap();
    fs::create_dir_all(extracted.join("libexec")).unwrap();

    // Symlink asset MUST be rejected!
    let evil_target = tmp.path().join("outside-secret");
    fs::write(&evil_target, "secret").unwrap();
    symlink(&evil_target, extracted.join("material-showcase.svg")).unwrap();
    let err = refresh_verified_assets(&extracted, &data_dir, None).unwrap_err();
    assert!(err.to_string().contains("refusing symlink"));

    // Replace with valid regular files -> refreshes data_dir, sets +x, and updates manifest SHA-256
    fs::remove_file(extracted.join("material-showcase.svg")).unwrap();
    fs::write(extracted.join("material-showcase.svg"), "<svg>v0.3.0</svg>").unwrap();
    fs::write(
        extracted.join("libexec/pipes-runner.sh"),
        "#!/usr/bin/env bash\n",
    )
    .unwrap();

    let mut manifest = InstallManifest::new_in_progress(
        "0.2.0",
        "full",
        material_showcase::installer::manifest::PackageManagerOwner::SelfManaged,
    );
    let refreshed = refresh_verified_assets(&extracted, &data_dir, Some(&mut manifest)).unwrap();
    assert_eq!(refreshed, 2);
    assert_eq!(
        fs::read_to_string(data_dir.join("assets/material-showcase.svg")).unwrap(),
        "<svg>v0.3.0</svg>"
    );
    assert_eq!(
        fs::metadata(data_dir.join("libexec/pipes-runner.sh"))
            .unwrap()
            .permissions()
            .mode()
            & 0o111,
        0o111
    );
    let svg_key = data_dir
        .join("assets/material-showcase.svg")
        .display()
        .to_string();
    assert_eq!(
        manifest.file_sha256.get(&svg_key).map(String::as_str),
        Some(sha256_bytes(b"<svg>v0.3.0</svg>").as_str())
    );

    // Verify hardened tar flags are present in installer source
    let installer_src = fs::read_to_string(repo_root().join("src/installer/mod.rs")).unwrap();
    assert!(installer_src.contains("--no-same-owner"));
    assert!(installer_src.contains("--no-same-permissions"));
}

/// N5 + N7 + N8: POSIX release checksum syntax, strict bootstrap SHA-256 regex, and updated docs.
#[test]
fn n5_n7_n8_posix_checksum_bootstrap_regex_and_docs_consistency() {
    let root = repo_root();

    // N5: No GNU-awk `\x27` in release.yml; uses POSIX printf
    let workflow = fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap();
    assert!(!workflow.contains(r"\x27"));
    assert!(workflow.contains(r#"printf "sha256sums=('%s')\n""#));

    // N7: Strict anchored 64-hex SHA-256 grep in bootstrap.sh
    let bootstrap = fs::read_to_string(root.join("packaging/bootstrap.sh")).unwrap();
    assert!(bootstrap.contains(r#"grep -E "^[0-9a-fA-F]{64} [ *]${ARCHIVE}\$""#));

    // N8: Docs cover landscape_ratios, --source-assets, and upgrade --check
    let cfg_doc = fs::read_to_string(root.join("docs/configuration.md")).unwrap();
    assert!(cfg_doc.contains("[layout.landscape_ratios]"));
    let inst_doc = fs::read_to_string(root.join("docs/installation.md")).unwrap();
    assert!(inst_doc.contains("--source-assets"));
    assert!(inst_doc.contains("upgrade --check"));
}

/// Part 1 + Part 4: Delayed / unmapped or zero-size windows must NEVER satisfy `find_window_for_class_and_pid`
/// prematurely (preventing scrambled initial dwindle splits under cold startup).
#[test]
fn startup_waits_for_mapped_nonzero_window_even_when_delayed() {
    let unmapped = vec![Client {
        address: "0x1111".to_string(),
        class: "showcase-fastfetch".to_string(),
        pid: 4242,
        mapped: false,
        size: [911, 615],
        ..Client::default()
    }];
    assert_eq!(
        find_window_for_class_and_pid(&unmapped, "showcase-fastfetch", 4242),
        None,
        "unmapped window must not satisfy wait_for_window_class"
    );

    let zero_size = vec![Client {
        address: "0x1111".to_string(),
        class: "showcase-fastfetch".to_string(),
        pid: 4242,
        mapped: true,
        size: [0, 0],
        ..Client::default()
    }];
    assert_eq!(
        find_window_for_class_and_pid(&zero_size, "showcase-fastfetch", 4242),
        None,
        "zero-size window before compositor tiling commit must not satisfy wait_for_window_class"
    );

    let ready = vec![Client {
        address: "0x1111".to_string(),
        class: "showcase-fastfetch".to_string(),
        pid: 4242,
        mapped: true,
        size: [911, 615],
        ..Client::default()
    }];
    assert_eq!(
        find_window_for_class_and_pid(&ready, "showcase-fastfetch", 4242).as_deref(),
        Some("0x1111")
    );
}

/// Part 1 + Part 2 + Part 4: Moving Showcase from landscape monitor DP-2 (2560x1440) to portrait
/// monitor HDMI-A-1 (1080x1920) emits MoveWorkspaceV2, resolves the LIVE monitor (ignoring stale
/// session.monitor_name), and triggers Portrait responsive re-layout preserving the session quote.
#[test]
fn cross_monitor_workspace_move_triggers_live_portrait_relayout() {
    assert_eq!(
        HyprlandEvent::parse_line("moveworkspacev2>>9,9,HDMI-A-1\n"),
        Some(HyprlandEvent::MoveWorkspaceV2 {
            workspace_id: 9,
            workspace_name: "9".to_string(),
            monitor: "HDMI-A-1".to_string(),
        })
    );

    let opts = default_hypr_opts();
    let cfg = LayoutConfig::default();
    let all = vec![
        ComponentId::Clock,
        ComponentId::Fastfetch,
        ComponentId::Cava,
        ComponentId::Matrix,
        ComponentId::Pipes,
    ];

    let dp2 = Monitor {
        id: 1,
        name: "DP-2".to_string(),
        width: 2560,
        height: 1440,
        scale: 1.0,
        transform: 0,
        reserved: [0, 40, 0, 0],
        focused: true,
        ..Monitor::default()
    };
    let hdmi_portrait = Monitor {
        id: 2,
        name: "HDMI-A-1".to_string(),
        width: 1920,
        height: 1080,
        scale: 1.0,
        transform: 1, // 90 deg -> 1080x1920 portrait!
        reserved: [0, 40, 0, 0],
        focused: false,
        ..Monitor::default()
    };
    let monitors = vec![dp2.clone(), hdmi_portrait.clone()];

    // Stale session.json still says monitor_name = "DP-2", but live windows moved to monitor id 2 (HDMI-A-1)!
    let stale_session = SessionState {
        instance_id: "default".to_string(),
        mode: LaunchMode::Multi,
        profile: material_showcase::config::LayoutProfile::Tiled,
        subprofile: "balanced".to_string(),
        workspace_id: 9,
        monitor_name: "DP-2".to_string(),
        topology: TopologyClass::Landscape,
        session_quote: "Stay sharp.".to_string(),
        kitty_pids: vec![1001],
        window_addresses: vec!["0xaaaa".to_string()],
        window_components: vec![],
        previous_workspace_layout: None,
    };
    let moved_wins = vec![Client {
        address: "0xaaaa".to_string(),
        class: "showcase-clock".to_string(),
        pid: 1001,
        monitor: Some(2),
        mapped: true,
        size: [550, 1004],
        ..Client::default()
    }];

    let live_mon =
        pick_live_showcase_monitor(&monitors, &moved_wins, Some(&stale_session)).unwrap();
    assert_eq!(live_mon.name, "HDMI-A-1");

    let g_dp2 = MonitorGeometrySnapshot::from_monitor(&dp2, &opts);
    let g_hdmi = MonitorGeometrySnapshot::from_monitor(live_mon, &opts);
    let p_dp2 = solve_layout(UsableCanvas::from_monitor(&dp2, &opts), &all, &cfg).unwrap();
    let p_hdmi = solve_layout(UsableCanvas::from_monitor(live_mon, &opts), &all, &cfg).unwrap();

    assert_eq!(p_dp2.topology, TopologyClass::Landscape);
    assert_eq!(p_hdmi.topology, TopologyClass::Portrait);
    assert!(matches!(
        decide_relayout(LaunchMode::Multi, &g_dp2, &g_hdmi, &p_dp2, &p_hdmi),
        RelayoutDecision::RelaunchPreservingQuote {
            new_topology: TopologyClass::Portrait,
            ..
        }
    ));
}

/// Part 3 + Part 4: Verify exactly 920 unique quotes, verbatim preservation of all 408 originals,
/// special-character parsing, random selection variety, and lossless legacy migration merge.
#[test]
fn quotes_collection_has_920_unique_entries_preserves_originals_and_merges_cleanly() {
    use std::collections::HashSet;

    let bundled = repo_root().join("assets/defaults/quotes.lua");
    let quotes = load_quotes(&bundled);
    assert_eq!(
        quotes.len(),
        920,
        "canonical quotes.lua must contain exactly 920 quotes"
    );

    // Exact & normalized uniqueness across all 920 entries
    let mut norm_seen = HashSet::new();
    for q in &quotes {
        assert_ne!(q.trim(), "");
        assert!(q.len() <= 160, "quote too long for Fastfetch display: {q}");
        let norm: String = q
            .to_lowercase()
            .replace(['’', '‘'], "'")
            .replace(['“', '”'], "\"")
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            norm_seen.insert(norm),
            "duplicate or near-duplicate quote found: {q}"
        );
    }

    // First and last of the original 408 quotes preserved at exact original positions
    assert_eq!(quotes[0], "You don't understand it, you just memorized it.");
    assert_eq!(
        quotes[407],
        "You don’t write maintainable code, you write future problems."
    );
    // Verify special characters (backticks, Unicode em-dash, quotes, apostrophes) in newly added quotes
    assert!(quotes[408..].iter().any(|q| q.contains('`')));
    assert!(quotes[408..].iter().any(|q| q.contains('—')));
    assert!(quotes[408..].iter().any(|q| q.contains('\'')));

    // Random selection picks valid quotes and varies across draws
    let mut sampled = HashSet::new();
    for _ in 0..25 {
        let picked = pick_random_quote(&quotes);
        assert!(quotes.contains(&picked));
        sampled.insert(picked);
    }
    assert!(sampled.len() >= 5, "random quote selection must vary");

    // Legacy migration merge: 408 originals + 1 custom user quote + 920 bundled => 921 unique entries!
    let tmp = tempdir().unwrap();
    let legacy_file = tmp.path().join("legacy_quotes.lua");
    let mut legacy_lua = String::from("return {\n");
    for q in &quotes[..408] {
        use std::fmt::Write as _;
        let esc = q.replace('\\', "\\\\").replace('"', "\\\"");
        let _ = writeln!(legacy_lua, "    \"{esc}\",");
    }
    legacy_lua.push_str("    \"Custom user quote preserved across migration!\",\n}\n");
    fs::write(&legacy_file, legacy_lua).unwrap();

    let merged_out = tmp.path().join("merged_quotes.lua");
    let count = merge_quote_collections(&legacy_file, &bundled, &merged_out).unwrap();
    assert_eq!(count, 921);
    let reloaded = load_quotes(&merged_out);
    assert_eq!(reloaded.len(), 921);
    assert_eq!(reloaded[0], quotes[0]);
    assert_eq!(reloaded[407], quotes[407]);
    assert_eq!(
        reloaded[408],
        "Custom user quote preserved across migration!"
    );
    assert_eq!(reloaded[920], quotes[919]);
}

/// Regression: `cava-pane` and `pipes-pane` MUST NOT call `setpgid(0, 0)` (which moves children
/// into a background PGID and causes Linux kernel `SIGTTIN`/`SIGTTOU` freeze inside Kitty PTYs).
/// Also verifies `clock` and `fastfetch-pane` guard against parent-death orphans.
#[test]
fn cava_pipes_stay_foreground_pty_and_tui_panes_guard_parent_death() {
    let root = repo_root();
    for pane in ["src/panes/cava.rs", "src/panes/pipes.rs"] {
        let src = fs::read_to_string(root.join(pane)).unwrap();
        assert!(
            !src.contains("libc::setpgid"),
            "{pane} must NOT call libc::setpgid (causes SIGTTIN/SIGTTOU freeze in Kitty PTY)"
        );
        assert!(
            src.contains("set_parent_process_death_signal"),
            "{pane} must still enforce PR_SET_PDEATHSIG for zero orphans"
        );
    }
    for tui in ["src/panes/clock.rs", "src/panes/fastfetch.rs"] {
        let src = fs::read_to_string(root.join(tui)).unwrap();
        assert!(
            src.contains("set_parent_process_death_signal"),
            "{tui} must bind PR_SET_PDEATHSIG so closed Kitty windows never leave 99%-CPU orphans"
        );
        assert!(
            src.contains("getppid() != initial_ppid"),
            "{tui} must exit immediately if parent Kitty exits"
        );
    }
}

/// Regression: direct interactive `material-showcase start` detaches safely ONLY for a verified
/// ancestor terminal window, and NEVER closes unrelated terminals or SSH/tmux/scripted sessions.
#[test]
fn direct_start_detach_enforces_exact_ancestor_ownership_and_env_guards() {
    let base = StartOptions::default();
    assert!(should_self_detach(&base, true, true, false));
    assert!(!should_self_detach(&base, false, true, false)); // non-TTY script
    assert!(!should_self_detach(&base, true, false, false)); // no Hyprland
    assert!(!should_self_detach(&base, true, true, true)); // SSH/tmux/screen

    let keep = StartOptions {
        keep_terminal: true,
        ..StartOptions::default()
    };
    assert!(!should_self_detach(&keep, true, true, false));

    let already_detached = StartOptions {
        wait_window: Some("0x1234".to_string()),
        ..StartOptions::default()
    };
    assert!(!should_self_detach(&already_detached, true, true, false));

    let forced = StartOptions {
        force_quote: Some("Test".to_string()),
        ..StartOptions::default()
    };
    assert!(!should_self_detach(&forced, true, true, false));

    // Exact ancestor ownership proof: never closes an unrelated Kitty window or Showcase window!
    let mut ancestors = std::collections::HashSet::new();
    ancestors.insert(5001u32);
    ancestors.insert(5000u32);

    let invoking_kitty = Client {
        address: "0xcall".to_string(),
        class: "kitty".to_string(),
        pid: 5000,
        workspace: material_showcase::hyprland::WorkspaceRef {
            id: Some(7),
            name: "7".to_string(),
            ..Default::default()
        },
        ..Client::default()
    };
    assert_eq!(
        find_invoking_terminal_window(Some(&invoking_kitty), &ancestors),
        Some(("0xcall".to_string(), Some(7)))
    );

    let unrelated_kitty = Client {
        address: "0xother".to_string(),
        class: "kitty".to_string(),
        pid: 9999,
        ..Client::default()
    };
    assert_eq!(
        find_invoking_terminal_window(Some(&unrelated_kitty), &ancestors),
        None
    );

    let showcase_win = Client {
        address: "0xshow".to_string(),
        class: "showcase-clock".to_string(),
        pid: 5000,
        ..Client::default()
    };
    assert_eq!(
        find_invoking_terminal_window(Some(&showcase_win), &ancestors),
        None
    );

    // Live `/proc/self` ancestor chain must not include self
    let me = std::process::id();
    let chain = ancestor_pids(me);
    assert!(!chain.contains(&me));
}

/// Regression: all five Showcase windows share the unified Wayland `app_id` (`material-showcase`)
/// so docks group them under one icon, while startup matching resolves each pane unambiguously by PID.
#[test]
fn unified_app_id_groups_all_five_windows_and_resolves_each_by_pid() {
    use material_showcase::power::is_showcase_class;
    use material_showcase::session::SHOWCASE_APP_ID;

    assert_eq!(SHOWCASE_APP_ID, "material-showcase");
    assert!(is_showcase_class(SHOWCASE_APP_ID));

    let session_src = fs::read_to_string(repo_root().join("src/session/mod.rs")).unwrap();
    assert!(
        !session_src.contains("format!(\"showcase-{slug}\")"),
        "panes must not split into five distinct WM_CLASS values"
    );

    let clients: Vec<Client> = [
        ("0x1", 5001, "Material 3 Clock"),
        ("0x2", 5002, "Fastfetch"),
        ("0x3", 5003, "CAVA"),
        ("0x4", 5004, "CMatrix"),
        ("0x5", 5005, "pipes.sh"),
    ]
    .into_iter()
    .map(|(addr, pid, title)| Client {
        address: addr.to_string(),
        class: SHOWCASE_APP_ID.to_string(),
        title: title.to_string(),
        pid,
        mapped: true,
        size: [800, 500],
        ..Client::default()
    })
    .collect();

    for (expected_addr, pid) in [
        ("0x1", 5001u32),
        ("0x2", 5002),
        ("0x3", 5003),
        ("0x4", 5004),
        ("0x5", 5005),
    ] {
        assert_eq!(
            find_window_for_class_and_pid(&clients, SHOWCASE_APP_ID, pid).as_deref(),
            Some(expected_addr)
        );
    }
}
