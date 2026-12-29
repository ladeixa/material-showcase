use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rustix::process::Signal;
use tempfile::tempdir;

use material_showcase::assets::{
    embedded_asset_bytes, materialize_runtime_asset, resolve_asset_on_disk, ASSET_FASTFETCH_JSONC,
    ASSET_PIPES_RUNNER, ASSET_QUOTES_LUA,
};
use material_showcase::config::PowerConfig;
use material_showcase::hyprland::{Client, Monitor, WorkspaceRef};
use material_showcase::installer::manifest::{sha256_bytes, sha256_file, InstallState};
use material_showcase::installer::{
    refresh_verified_assets, run_install, InstallOptions, InstallProfile,
};
use material_showcase::panes::pipes::{
    resolve_pipes_executable, run_pipes_pane, validate_runner_path,
};
use material_showcase::paths::ShowcasePaths;
use material_showcase::power::proc::{collect_process_tree, is_pid_alive, send_signal};
use material_showcase::power::{apply_power_mode, is_showcase_visible, restore_normal_state};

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

fn write_executable(path: &Path, body: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// 1 & 2: Runner executable discovery, explicit override validation, and missing pipes.sh rejection.
#[test]
fn pipes_executable_discovery_and_missing_binary_handling() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());

    // Explicit non-existent or non-executable override is rejected
    let missing_bin = tmp.path().join("no-such-pipes.sh");
    assert!(resolve_pipes_executable(&paths, Some(&missing_bin)).is_none());

    let non_exec = tmp.path().join("non-exec-pipes.sh");
    fs::write(&non_exec, "#!/usr/bin/env bash\n").unwrap();
    fs::set_permissions(&non_exec, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(resolve_pipes_executable(&paths, Some(&non_exec)).is_none());

    // Explicit executable override resolves cleanly
    let valid_bin = tmp.path().join("custom-pipes.sh");
    write_executable(&valid_bin, "#!/usr/bin/env bash\nexit 0\n");
    assert_eq!(
        resolve_pipes_executable(&paths, Some(&valid_bin)),
        Some(valid_bin.clone())
    );

    // Force an explicit missing override through `run_pipes_pane` to verify strict error reporting.
    let runner = tmp.path().join("pipes-runner.sh");
    write_executable(
        &runner,
        std::str::from_utf8(embedded_asset_bytes(ASSET_PIPES_RUNNER).unwrap()).unwrap(),
    );
    let err = run_pipes_pane(&runner, &tmp.path().join("ps"), Some(&missing_bin), &[]).unwrap_err();
    assert!(
        err.to_string().contains("not executable") || err.to_string().contains("missing"),
        "expected clear missing pipes.sh error, got: {err}"
    );
}

/// 3: Invalid runner path (missing file or directory) returns explicit error before spawning bash.
#[test]
fn invalid_runner_path_is_rejected_explicitly() {
    let tmp = tempdir().unwrap();
    let missing = tmp.path().join("does-not-exist/pipes-runner.sh");
    assert!(validate_runner_path(&missing).is_err());
    assert!(run_pipes_pane(&missing, &tmp.path().join("ps"), None, &[]).is_err());

    // Directory instead of regular file must also be rejected
    let dir_path = tmp.path().join("runner-dir");
    fs::create_dir_all(&dir_path).unwrap();
    assert!(validate_runner_path(&dir_path).is_err());
    assert!(run_pipes_pane(&dir_path, &tmp.path().join("ps"), None, &[]).is_err());
}

/// 4 & 5: Installed asset resolution without `--source-assets`, executable permissions,
/// stale-runner refresh on reinstall, and embedded fallback materialization when uninstalled.
#[test]
fn installed_asset_resolution_permissions_and_embedded_materialization() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());

    // A: Uninstalled environment still materializes executable pipes-runner.sh & quotes.lua cleanly
    let runtime_dir = paths.instance_runtime_dir("uninstalled-check");
    let mat_runner =
        materialize_runtime_asset(&paths, &runtime_dir, ASSET_PIPES_RUNNER, true).unwrap();
    assert!(mat_runner.is_file());
    let mat_mode = fs::metadata(&mat_runner).unwrap().permissions().mode() & 0o777;
    assert_ne!(
        mat_mode & 0o100,
        0,
        "materialized runner must be user-executable (got {mat_mode:o})"
    );
    let mat_quotes =
        materialize_runtime_asset(&paths, &runtime_dir, ASSET_QUOTES_LUA, false).unwrap();
    assert!(mat_quotes.is_file());
    let mat_ff =
        materialize_runtime_asset(&paths, &runtime_dir, ASSET_FASTFETCH_JSONC, false).unwrap();
    assert!(mat_ff.is_file());

    // B: Pre-populate a stale/corrupted pipes-runner.sh with broken mode 0644, then run installer
    // with `source_assets_dir: None` (simulating `~/.local/bin/material-showcase install --profile full`)
    let installed_runner = paths.data_dir.join(ASSET_PIPES_RUNNER);
    fs::create_dir_all(installed_runner.parent().unwrap()).unwrap();
    fs::write(&installed_runner, "#!/usr/bin/env bash\nexit 99\n").unwrap();
    fs::set_permissions(&installed_runner, fs::Permissions::from_mode(0o644)).unwrap();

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

    // Installed runner must be refreshed, executable (0755), and match canonical embedded bytes!
    let resolved = resolve_asset_on_disk(&paths, ASSET_PIPES_RUNNER).unwrap();
    assert_eq!(resolved, installed_runner);
    assert_eq!(
        fs::metadata(&installed_runner)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o755
    );
    let canonical_bytes = embedded_asset_bytes(ASSET_PIPES_RUNNER).unwrap();
    assert_eq!(fs::read(&installed_runner).unwrap(), canonical_bytes);
    assert_eq!(
        manifest
            .file_sha256
            .get(&installed_runner.display().to_string())
            .map(String::as_str),
        Some(sha256_bytes(canonical_bytes).as_str())
    );
}

/// 6, 8, 9 & 11: Runner startup & ANSI output (including TERM=dumb tput cols/lines fallback),
/// live power-saving throttle & resume, clean SIGTERM shutdown with zero orphans, and clean restart.
#[test]
fn pipes_runner_output_powersave_resume_and_clean_shutdown_without_orphans() {
    let tmp = tempdir().unwrap();
    let runner = tmp.path().join("pipes-runner.sh");
    write_executable(
        &runner,
        std::str::from_utf8(embedded_asset_bytes(ASSET_PIPES_RUNNER).unwrap()).unwrap(),
    );

    // Mock pipes.sh exercising `tput cols`, `tput lines`, `tput smcup`, `tput civis`, and `tput cup`
    let mock_pipes = tmp.path().join("mock-pipes.sh");
    write_executable(
        &mock_pipes,
        r#"#!/usr/bin/env bash
w="$(tput cols)"
h="$(tput lines)"
tput smcup
tput civis
echo "DIMS:${w}x${h}"
i=0
while true; do
    tput cup 1 1
    printf 'FRAME:%d\n' "$i"
    i=$((i + 1))
    sleep 0.02
done
"#,
    );

    let flag = tmp.path().join("powersave");
    let bin = env!("CARGO_BIN_EXE_material-showcase");

    // Start twice sequentially to verify clean shutdown & restart without duplicate orphans
    for round in 0..2 {
        let _ = fs::remove_file(&flag);
        let mut child = Command::new(bin)
            .args(["pipes-pane", "--runner"])
            .arg(&runner)
            .arg("--powersave-flag")
            .arg(&flag)
            .arg("--pipes-bin")
            .arg(&mock_pipes)
            .env("TERM", "dumb")
            .env("COLUMNS", "96")
            .env("LINES", "32")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let supervisor_pid = child.id();
        let mut stdout = child.stdout.take().unwrap();

        let reader = thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut collected = String::new();
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 {
                    break;
                }
                collected.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
            collected
        });

        // Active phase
        thread::sleep(Duration::from_millis(250));
        let active_tree = collect_process_tree(&[supervisor_pid]);
        assert!(
            active_tree.len() >= 2,
            "round {round}: expected supervisor + bash child in process tree, got {active_tree:?}"
        );

        // Power-save transition: create flag, wait, verify process stays alive, then remove flag to resume
        fs::write(&flag, "1\n").unwrap();
        thread::sleep(Duration::from_millis(260));
        assert!(
            child.try_wait().unwrap().is_none(),
            "round {round}: pipes-pane must stay alive during power-save"
        );
        let _ = fs::remove_file(&flag);
        thread::sleep(Duration::from_millis(220));
        assert!(
            child.try_wait().unwrap().is_none(),
            "round {round}: pipes-pane must stay alive after resuming from power-save"
        );

        // Clean SIGTERM shutdown
        let before_pids: Vec<u32> = collect_process_tree(&[supervisor_pid])
            .into_keys()
            .collect();
        send_signal(supervisor_pid, Signal::TERM);
        let status = child.wait().unwrap();
        assert!(
            status.success(),
            "round {round}: pipes-pane should exit cleanly on SIGTERM (got {status})"
        );

        // Confirm zero orphaned descendants remain
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && before_pids.iter().any(|&p| is_pid_alive(p)) {
            thread::sleep(Duration::from_millis(25));
        }
        for pid in before_pids {
            assert!(
                !is_pid_alive(pid),
                "round {round}: orphan process pid={pid} survived pipes-pane shutdown"
            );
        }

        let captured = reader.join().unwrap();
        assert!(
            captured.contains("DIMS:96x32"),
            "round {round}: expected resilient tput cols/lines fallback under TERM=dumb, got: {captured:?}"
        );
        assert!(
            captured.contains("\x1b[2;2H") && captured.contains("FRAME:"),
            "round {round}: expected ANSI cup escape and frame output, got: {captured:?}"
        );
    }
}

/// 7: Unexpected child crash / non-zero exit must propagate as an explicit error (never silent Ok).
#[test]
fn unexpected_child_termination_is_reported_as_error() {
    let tmp = tempdir().unwrap();
    let runner = tmp.path().join("pipes-runner.sh");
    write_executable(
        &runner,
        std::str::from_utf8(embedded_asset_bytes(ASSET_PIPES_RUNNER).unwrap()).unwrap(),
    );

    let crashing_pipes = tmp.path().join("crash-pipes.sh");
    write_executable(&crashing_pipes, "#!/usr/bin/env bash\nexit 42\n");

    let err =
        run_pipes_pane(&runner, &tmp.path().join("ps"), Some(&crashing_pipes), &[]).unwrap_err();
    assert!(
        err.to_string().contains("42"),
        "expected exit code 42 in error, got: {err}"
    );
}

/// 10 & 11: Workspace hide/show transitions toggle the powersave flag cleanly and restore normal state.
#[test]
fn workspace_hide_show_transitions_manage_powersave_flag_cleanly() {
    let tmp = tempdir().unwrap();
    let instance_dir = tmp.path().join("inst");
    fs::create_dir_all(&instance_dir).unwrap();

    let mon_active = vec![Monitor {
        id: 1,
        name: "DP-2".to_string(),
        active_workspace: WorkspaceRef {
            id: Some(4),
            name: "4".to_string(),
            ..WorkspaceRef::default()
        },
        ..Monitor::default()
    }];
    let mon_hidden = vec![Monitor {
        id: 1,
        name: "DP-2".to_string(),
        active_workspace: WorkspaceRef {
            id: Some(5),
            name: "5".to_string(),
            ..WorkspaceRef::default()
        },
        ..Monitor::default()
    }];
    let wins = vec![Client {
        class: "showcase-pipes".to_string(),
        workspace: WorkspaceRef {
            id: Some(4),
            name: "4".to_string(),
            ..WorkspaceRef::default()
        },
        ..Client::default()
    }];

    assert!(is_showcase_visible(&mon_active, &wins));
    assert!(!is_showcase_visible(&mon_hidden, &wins));

    let power_cfg = PowerConfig {
        use_sched_batch: false,
        ..PowerConfig::default()
    };
    let empty_tree = HashMap::new();

    // Hide workspace -> powersave flag created
    let _ = apply_power_mode(&instance_dir, true, &power_cfg, &wins, &empty_tree);
    assert!(instance_dir.join("powersave").is_file());

    // Return to workspace -> powersave flag removed
    let _ = apply_power_mode(&instance_dir, false, &power_cfg, &wins, &empty_tree);
    assert!(!instance_dir.join("powersave").exists());

    // Restore on daemon exit also guarantees powersave flag is cleared
    fs::write(instance_dir.join("powersave"), "1\n").unwrap();
    restore_normal_state(&instance_dir, &wins, &empty_tree, true);
    assert!(!instance_dir.join("powersave").exists());
}

/// 12: Installation and upgrade asset consistency for pipes-runner.sh (permissions + manifest SHA-256).
#[test]
fn upgrade_refreshes_pipes_runner_with_exec_permissions_and_manifest_hash() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());

    let mut manifest = run_install(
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

    // Simulate an extracted release archive carrying a newer pipes-runner.sh
    let extracted_assets = tmp.path().join("extracted/assets");
    fs::create_dir_all(extracted_assets.join("libexec")).unwrap();
    let updated_script =
        "#!/usr/bin/env bash\n# upgraded runner v0.3.0\nexec bash /usr/bin/pipes.sh \"$@\"\n";
    let extracted_runner = extracted_assets.join("libexec/pipes-runner.sh");
    fs::write(&extracted_runner, updated_script).unwrap();
    // Simulate tar --no-same-permissions leaving mode 0644 on extracted file
    fs::set_permissions(&extracted_runner, fs::Permissions::from_mode(0o644)).unwrap();

    let count =
        refresh_verified_assets(&extracted_assets, &paths.data_dir, Some(&mut manifest)).unwrap();
    assert_eq!(count, 1);

    let dst_runner = paths.data_dir.join(ASSET_PIPES_RUNNER);
    assert_eq!(fs::read_to_string(&dst_runner).unwrap(), updated_script);
    assert_eq!(
        fs::metadata(&dst_runner).unwrap().permissions().mode() & 0o777,
        0o755,
        "upgraded pipes-runner.sh must always be chmod 0755"
    );
    let expected_hash = sha256_file(&dst_runner).unwrap();
    assert_eq!(
        manifest
            .file_sha256
            .get(&dst_runner.display().to_string())
            .map(String::as_str),
        Some(expected_hash.as_str())
    );
}
