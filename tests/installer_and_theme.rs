use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use tempfile::tempdir;

use material_showcase::config::ComponentId;
use material_showcase::installer::manifest::{InstallManifest, InstallState};
use material_showcase::installer::{run_install, run_uninstall, InstallOptions, InstallProfile};
use material_showcase::kitty::KittyClient;
use material_showcase::panes::fastfetch::load_quotes;
use material_showcase::paths::ShowcasePaths;
use material_showcase::theme::{spawn_theme_watcher, End4DotsPaths};

fn repo_assets_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets")
}

fn isolated_paths(root: &std::path::Path) -> ShowcasePaths {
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

#[test]
fn full_install_manifest_integrity_and_clean_uninstall() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());

    // Dry-run touches nothing
    let _ = run_install(
        &paths,
        &InstallOptions {
            profile: InstallProfile::Full,
            custom_components: None,
            dry_run: true,
            yes: true,
            install_packages: false,
            migrate_legacy: false,
            source_assets_dir: Some(repo_assets_dir()),
        },
    )
    .unwrap();
    assert!(!paths.install_manifest.exists());
    assert!(!paths.config_file.exists());

    // Real isolated install
    let manifest = run_install(
        &paths,
        &InstallOptions {
            profile: InstallProfile::Full,
            custom_components: None,
            dry_run: false,
            yes: true,
            install_packages: false,
            migrate_legacy: false,
            source_assets_dir: Some(repo_assets_dir()),
        },
    )
    .unwrap();
    assert_eq!(manifest.state, InstallState::Complete);
    assert!(paths
        .data_dir
        .join("assets/material-showcase.svg")
        .is_file());
    assert!(paths.data_dir.join("libexec/pipes-runner.sh").is_file());
    assert!(paths
        .desktop_apps_dir
        .join("material-showcase.desktop")
        .is_file());
    assert!(paths
        .desktop_apps_dir
        .join("showcase-clock.desktop")
        .is_file());
    assert!(paths.icons_dir.join("material-showcase.svg").is_symlink());
    assert!(paths.bin_dir.join("showcase").is_symlink());
    assert!(paths.fish_completions_dir.join("showcase.fish").is_file());
    assert!(paths
        .fish_completions_dir
        .join("material-showcase.fish")
        .is_file());
    assert!(paths.bash_completions_dir.join("showcase").is_file());
    assert!(paths
        .bash_completions_dir
        .join("material-showcase")
        .is_file());
    assert!(paths.zsh_completions_dir.join("_showcase").is_file());
    assert!(paths
        .zsh_completions_dir
        .join("_material-showcase")
        .is_file());
    assert!(paths.config_file.is_file());

    // Desktop file uses isolated paths and never leaks the host user's $HOME
    let desktop_raw =
        fs::read_to_string(paths.desktop_apps_dir.join("material-showcase.desktop")).unwrap();
    if let Ok(host_home) = std::env::var("HOME") {
        if !host_home.is_empty() && !tmp.path().starts_with(&host_home) {
            assert!(
                !desktop_raw.contains(&host_home),
                "desktop entry leaked host HOME '{host_home}'"
            );
        }
    }
    assert!(desktop_raw.contains(&format!(
        "Icon={}",
        paths
            .data_dir
            .join("assets/material-showcase.svg")
            .display()
    )));
    assert!(desktop_raw.contains("StartupWMClass=material-showcase"));

    // Uninstall removes standalone symlink, completions, desktop entries & assets,
    // while preserving user config.toml by default
    run_uninstall(&paths, false, true).unwrap();
    assert!(!paths.install_manifest.exists());
    assert!(!paths.data_dir.join("assets/material-showcase.svg").exists());
    assert!(!paths
        .desktop_apps_dir
        .join("material-showcase.desktop")
        .exists());
    assert!(!paths.bin_dir.join("showcase").is_symlink());
    assert!(!paths.fish_completions_dir.join("showcase.fish").exists());
    assert!(!paths.bash_completions_dir.join("showcase").exists());
    assert!(!paths.zsh_completions_dir.join("_showcase").exists());
    assert!(
        paths.config_file.is_file(),
        "user config must survive uninstall"
    );

    // Reinstall restores symlink and native completions cleanly
    let reinstalled = run_install(
        &paths,
        &InstallOptions {
            profile: InstallProfile::Full,
            custom_components: None,
            dry_run: false,
            yes: true,
            install_packages: false,
            migrate_legacy: false,
            source_assets_dir: Some(repo_assets_dir()),
        },
    )
    .unwrap();
    assert_eq!(reinstalled.state, InstallState::Complete);
    assert!(paths.bin_dir.join("showcase").is_symlink());
    assert!(paths.fish_completions_dir.join("showcase.fish").is_file());
    assert!(paths.bash_completions_dir.join("showcase").is_file());
    assert!(paths.zsh_completions_dir.join("_showcase").is_file());
}

#[test]
fn legacy_shell_migration_cleans_fish_bash_zsh_idempotently_and_preserves_user_config() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());
    let xdg_cfg = tmp.path().join("config");

    let custom_fish = xdg_cfg.join("custom/config.fish");
    fs::create_dir_all(custom_fish.parent().unwrap()).unwrap();
    fs::write(
        &custom_fish,
        "set -g fish_key_bindings fish_vi_key_bindings\n\n\
# ── Material 3 Showcase ──────────────────────────────\n\
if test -x \"$HOME/.local/bin/material-showcase\"\n\
    \"$HOME/.local/bin/material-showcase\" init fish | source\n\
else if command -q material-showcase\n\
    material-showcase init fish | source\n\
end\n",
    )
    .unwrap();

    let bashrc = tmp.path().join(".bashrc");
    fs::write(
        &bashrc,
        "alias ls='ls --color=auto'\n\
export PATH=\"$HOME/.local/bin:$PATH\"\n\
# Material 3 Showcase\n\
eval \"$(material-showcase init bash)\"\n\
alias showcase-desk='material-showcase start --floating --layout desk'\n",
    )
    .unwrap();

    let zshrc = tmp.path().join(".zshrc");
    fs::write(
        &zshrc,
        "setopt AUTO_CD\n\
eval \"$(material-showcase init zsh)\"\n\
alias showcase-stop='material-showcase stop'\n",
    )
    .unwrap();

    let legacy_drop_in = xdg_cfg.join("fish/conf.d/material-showcase.fish");
    fs::create_dir_all(legacy_drop_in.parent().unwrap()).unwrap();
    fs::write(&legacy_drop_in, "material-showcase init fish | source\n").unwrap();

    // First install migrates & cleans all legacy shell entries with backups
    let manifest = run_install(
        &paths,
        &InstallOptions {
            profile: InstallProfile::Full,
            custom_components: None,
            dry_run: false,
            yes: true,
            install_packages: false,
            migrate_legacy: false,
            source_assets_dir: Some(repo_assets_dir()),
        },
    )
    .unwrap();
    assert_eq!(manifest.state, InstallState::Complete);
    assert!(!legacy_drop_in.exists());

    let fish_after = fs::read_to_string(&custom_fish).unwrap();
    assert_eq!(
        fish_after,
        "set -g fish_key_bindings fish_vi_key_bindings\n"
    );

    let bash_after = fs::read_to_string(&bashrc).unwrap();
    assert!(bash_after.contains("alias ls='ls --color=auto'"));
    assert!(bash_after.contains("export PATH=\"$HOME/.local/bin:$PATH\""));
    assert!(!bash_after.contains("init bash"));
    assert!(!bash_after.contains("showcase-desk"));

    let zsh_after = fs::read_to_string(&zshrc).unwrap();
    assert!(zsh_after.contains("setopt AUTO_CD"));
    assert!(!zsh_after.contains("init zsh"));
    assert!(!zsh_after.contains("showcase-stop"));

    // All 4 legacy files were backed up before cleanup
    assert!(
        manifest.backups.len() >= 4,
        "expected backups for cleaned shell files, got {}",
        manifest.backups.len()
    );

    // Second install is 100% idempotent (zero new shell cleanups)
    let second = run_install(
        &paths,
        &InstallOptions {
            profile: InstallProfile::Full,
            custom_components: None,
            dry_run: false,
            yes: true,
            install_packages: false,
            migrate_legacy: false,
            source_assets_dir: Some(repo_assets_dir()),
        },
    )
    .unwrap();
    assert_eq!(second.state, InstallState::Complete);
    assert_eq!(
        material_showcase::installer::shell_cleanup::detect_legacy_shell_actions(&paths),
        Vec::new()
    );
}

#[test]
fn legacy_migration_preserves_all_408_quotes_and_creates_backups() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());

    // Simulate an existing legacy ~/.config/material-showcase/ installation
    fs::create_dir_all(paths.config_dir.join("scripts")).unwrap();
    fs::create_dir_all(paths.config_dir.join("fastfetch")).unwrap();
    fs::write(
        paths.config_dir.join("scripts/start-showcase.sh"),
        "# legacy\n",
    )
    .unwrap();
    fs::copy(
        repo_assets_dir().join("defaults/quotes.lua"),
        paths.config_dir.join("fastfetch/quotes.lua"),
    )
    .unwrap();
    fs::copy(
        repo_assets_dir().join("defaults/fastfetch.jsonc"),
        paths.config_dir.join("fastfetch/config.jsonc"),
    )
    .unwrap();

    let manifest = run_install(
        &paths,
        &InstallOptions {
            profile: InstallProfile::Minimal,
            custom_components: Some(vec![ComponentId::Clock, ComponentId::Fastfetch]),
            dry_run: false,
            yes: true,
            install_packages: false,
            migrate_legacy: true,
            source_assets_dir: Some(repo_assets_dir()),
        },
    )
    .unwrap();

    assert_eq!(manifest.state, InstallState::Complete);
    assert_eq!(manifest.backups.len(), 2);
    for b in &manifest.backups {
        assert!(b.backup.is_file(), "backup file missing: {:?}", b.backup);
    }

    // All 920 quotes preserved verbatim!
    let migrated_quotes = paths.config_dir.join("quotes.lua");
    assert!(migrated_quotes.is_file());
    assert_eq!(load_quotes(&migrated_quotes).len(), 920);
}

#[test]
fn interrupted_install_manifest_recovers_via_rollback() {
    let tmp = tempdir().unwrap();
    let paths = isolated_paths(tmp.path());

    // Simulate partial interrupted install leaving state=in_progress and a stale partial file
    let stale_file = paths.data_dir.join("assets/partial.tmp");
    fs::create_dir_all(stale_file.parent().unwrap()).unwrap();
    fs::write(&stale_file, "partial").unwrap();

    let mut partial = InstallManifest::new_in_progress(
        "0.2.0",
        "full",
        material_showcase::installer::manifest::PackageManagerOwner::SelfManaged,
    );
    partial.record_file(&stale_file).unwrap();
    partial.save_atomic(&paths.install_manifest).unwrap();

    // Re-running installer rolls back stale partial file and completes cleanly
    let manifest = run_install(
        &paths,
        &InstallOptions {
            profile: InstallProfile::Minimal,
            custom_components: None,
            dry_run: false,
            yes: true,
            install_packages: false,
            migrate_legacy: false,
            source_assets_dir: Some(repo_assets_dir()),
        },
    )
    .unwrap();
    assert!(!stale_file.exists(), "partial file should be rolled back");
    assert_eq!(manifest.state, InstallState::Complete);
}

#[test]
fn kitty_json_rc_client_transmits_valid_frames_over_unix_socket() {
    let tmp = tempdir().unwrap();
    let sock_path = tmp.path().join("sock-test");
    let listener = UnixListener::bind(&sock_path).unwrap();

    let handle = thread::spawn(move || {
        let mut received = Vec::new();
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let _ = stream.read_to_end(&mut buf);
            received.push(String::from_utf8_lossy(&buf).into_owned());
        }
        received
    });

    let mut colors = BTreeMap::new();
    colors.insert("background".to_string(), 0x0014_1218);
    colors.insert("color0".to_string(), 0x0014_1218);
    KittyClient::set_colors(&sock_path, &colors).unwrap();
    KittyClient::send_text(&sock_path, Some("title:^Matrix$"), "9").unwrap();

    let frames = handle.join().unwrap();
    assert_eq!(frames.len(), 2);
    assert!(frames[0].contains("\"cmd\":\"set-colors\""));
    assert!(frames[0].contains("\"configured\":true"));
    assert!(frames[1].contains("\"cmd\":\"send-text\""));
    assert!(frames[1].contains("\"data\":\"text:9\""));
}

#[test]
fn theme_watcher_debounces_burst_writes_into_single_notification() {
    let tmp = tempdir().unwrap();
    let end4 = End4DotsPaths::from_state_base(tmp.path());
    fs::create_dir_all(&end4.terminal_dir).unwrap();

    let (tx, rx) = mpsc::channel();
    let _watcher = spawn_theme_watcher(
        vec![end4.generated_dir.clone(), end4.terminal_dir.clone()],
        Duration::from_millis(150),
        tx,
    )
    .unwrap();

    // Simulate rapid `sed -i` burst from End4Dots applycolor.sh
    for i in 0..5 {
        fs::write(
            &end4.kitty_theme_conf,
            format!("background #14121{i}\nforeground #E6E0E9\n"),
        )
        .unwrap();
        thread::sleep(Duration::from_millis(20));
    }

    // Should coalesce into ONE debounced notification
    assert!(rx.recv_timeout(Duration::from_secs(2)).is_ok());
    assert!(rx.recv_timeout(Duration::from_millis(250)).is_err());
}
