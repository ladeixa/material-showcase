pub mod distro;
pub mod manifest;
pub mod shell_cleanup;

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::ValueEnum;
use serde::Serialize;

use crate::assets::embedded_asset_bytes;
use crate::config::{ComponentId, Config, LandscapeRatios, LaunchMode, OpacitySetting};
use crate::error::{Result, ShowcaseError};
use crate::hyprland::HyprlandClient;
use crate::installer::distro::{audit_dependencies, DepStatus, DependencyCheck, Distro};
use crate::installer::manifest::{
    sha256_file, BackupRecord, InstallManifest, InstallState, PackageManagerOwner,
};
use crate::installer::shell_cleanup::{apply_legacy_shell_cleanup, detect_legacy_shell_actions};
use crate::panes::fastfetch::load_quotes;
use crate::paths::ShowcasePaths;
use crate::session::completions::{render_completions, ShellKind, COMPLETION_COMMANDS};
use crate::session::{find_executable, resolve_bundled_asset, stop_session, DEFAULT_INSTANCE_ID};
use crate::theme::{detect_cava_audio_method, End4DotsPaths};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum InstallProfile {
    #[default]
    Full,
    Minimal,
}

impl InstallProfile {
    #[must_use]
    pub fn components(self) -> Vec<ComponentId> {
        match self {
            Self::Full => vec![
                ComponentId::Clock,
                ComponentId::Fastfetch,
                ComponentId::Cava,
                ComponentId::Matrix,
                ComponentId::Pipes,
            ],
            Self::Minimal => vec![ComponentId::Clock, ComponentId::Fastfetch],
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Minimal => "minimal",
        }
    }
}

#[derive(Debug, Clone)]
pub struct InstallOptions {
    pub profile: InstallProfile,
    pub custom_components: Option<Vec<ComponentId>>,
    pub dry_run: bool,
    pub yes: bool,
    pub install_packages: bool,
    pub migrate_legacy: bool,
    /// Source root containing `assets/` (defaults to checkout/data dir).
    pub source_assets_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub distro: Distro,
    pub hyprland_version: Option<String>,
    pub hyprland_protocol: Option<String>,
    pub audio_backend: String,
    pub end4dots_detected: bool,
    pub legacy_showcase_detected: bool,
    pub legacy_shell_integration_files: Vec<PathBuf>,
    pub interrupted_install_detected: bool,
    pub dependencies: Vec<DependencyCheck>,
}

/// Non-destructive environment & dependency audit.
#[must_use]
pub fn run_doctor(paths: &ShowcasePaths, cfg: &Config) -> DoctorReport {
    let distro = Distro::detect();
    let (hyprland_version, hyprland_protocol) = match HyprlandClient::connect_from_env() {
        Ok(c) => (
            Some(c.version().to_string()),
            Some(format!("{:?}", c.protocol())),
        ),
        Err(_) => (None, None),
    };
    let xdg_state_base = paths
        .state_dir
        .parent()
        .unwrap_or(paths.state_dir.as_path());
    let end4 = End4DotsPaths::from_state_base(xdg_state_base);
    let legacy_detected = detect_legacy_showcase(&paths.config_dir);
    let legacy_shell_integration_files: Vec<PathBuf> = detect_legacy_shell_actions(paths)
        .into_iter()
        .map(|a| a.path().to_path_buf())
        .collect();
    let interrupted = InstallManifest::load(&paths.install_manifest)
        .ok()
        .flatten()
        .is_some_and(|m| m.state == InstallState::InProgress);

    DoctorReport {
        dependencies: audit_dependencies(&distro, &cfg.components.enabled),
        distro,
        hyprland_version,
        hyprland_protocol,
        audio_backend: detect_cava_audio_method().to_string(),
        end4dots_detected: end4.is_available(),
        legacy_showcase_detected: legacy_detected,
        legacy_shell_integration_files,
        interrupted_install_detected: interrupted,
    }
}

/// Detect whether `config_dir` contains a legacy bash/python Material 3 Showcase installation.
#[must_use]
pub fn detect_legacy_showcase(config_dir: &Path) -> bool {
    config_dir.join("scripts/start-showcase.sh").is_file()
        || config_dir.join("layout.conf").is_file()
        || config_dir.join("fastfetch/quotes.lua").is_file()
}

/// Transactional, consent-gated, rootless-first installer with safe legacy migration & rollback.
#[allow(clippy::too_many_lines)]
pub fn run_install(paths: &ShowcasePaths, opts: &InstallOptions) -> Result<InstallManifest> {
    // 1. Check for interrupted previous installation
    if let Some(prev) = InstallManifest::load(&paths.install_manifest)? {
        if prev.state == InstallState::InProgress {
            println!(
                "Detected an interrupted installation (manifest at {}).",
                paths.install_manifest.display()
            );
            if !opts.yes && !prompt_confirm("Roll back partial files and re-run installation?")? {
                return Err(ShowcaseError::Cancelled);
            }
            prev.rollback()?;
            let _ = fs::remove_file(&paths.install_manifest);
        }
    }

    let components = opts
        .custom_components
        .clone()
        .unwrap_or_else(|| opts.profile.components());
    let profile_label = if opts.custom_components.is_some() {
        "custom"
    } else {
        opts.profile.as_str()
    };

    let distro = Distro::detect();
    let dep_checks = audit_dependencies(&distro, &components);
    let native_missing: Vec<String> = dep_checks
        .iter()
        .filter_map(|d| match &d.status {
            DepStatus::MissingNative { package } => Some(package.clone()),
            _ => None,
        })
        .collect();
    let manual_notes: Vec<(String, String)> = dep_checks
        .iter()
        .filter_map(|d| match &d.status {
            DepStatus::MissingManual { guidance } => Some((d.name.clone(), guidance.clone())),
            _ => None,
        })
        .collect();

    let legacy_present = detect_legacy_showcase(&paths.config_dir);
    let legacy_shell_actions = detect_legacy_shell_actions(paths);

    // 2. Present complete installation plan BEFORE making any change
    println!("=== Material 3 Showcase Installation Plan ===");
    println!("  Profile:          {profile_label} ({components:?})");
    println!("  Distro detected:  {distro:?}");
    println!("  Data dir:         {}", paths.data_dir.display());
    println!("  Config dir:       {}", paths.config_dir.display());
    println!("  Desktop entries:  {}", paths.desktop_apps_dir.display());
    println!("  Icons dir:        {}", paths.icons_dir.display());
    println!(
        "  Command symlink:  {} -> material-showcase",
        paths.bin_dir.join("showcase").display()
    );
    println!(
        "  Completions:      Fish ({}), Bash ({}), Zsh ({})",
        paths.fish_completions_dir.display(),
        paths.bash_completions_dir.display(),
        paths.zsh_completions_dir.display()
    );
    if !legacy_shell_actions.is_empty() {
        println!(
            "  Legacy shell rc:  {} file(s) to back up & clean of obsolete `init`/aliases:",
            legacy_shell_actions.len()
        );
        for action in &legacy_shell_actions {
            println!("                    - {}", action.path().display());
        }
    }
    if legacy_present {
        println!(
            "  Legacy Showcase:  DETECTED at {} (migrate={})",
            paths.config_dir.display(),
            opts.migrate_legacy
        );
    }
    if let Some(cmd) = distro.install_command(&native_missing) {
        println!("  Missing native packages: {}", native_missing.join(", "));
        println!("  Proposed native command: {}", cmd.join(" "));
    }
    for (name, guide) in &manual_notes {
        println!("  Manual / optional [{name}]: {guide}");
    }

    if opts.dry_run {
        println!("Dry-run complete. No files or packages were modified.");
        return Ok(InstallManifest::new_in_progress(
            env!("CARGO_PKG_VERSION"),
            profile_label,
            PackageManagerOwner::SelfManaged,
        ));
    }

    // 3. Explicit authorization before touching files or elevating privileges
    if !opts.yes && !prompt_confirm("Proceed with user-local installation?")? {
        return Err(ShowcaseError::Cancelled);
    }

    if opts.install_packages {
        if let Some(cmd) = distro.install_command(&native_missing) {
            let prompt = format!("Run elevated package command `{}`?", cmd.join(" "));
            if !opts.yes && !prompt_confirm(&prompt)? {
                println!("Skipping system package installation.");
            } else {
                let status = Command::new(&cmd[0]).args(&cmd[1..]).status()?;
                if !status.success() {
                    return Err(ShowcaseError::Installer(format!(
                        "package manager exited with status {status}"
                    )));
                }
            }
        }
    }

    // 4. Begin transactional installation manifest (`state = in_progress`)
    let mut manifest = InstallManifest::new_in_progress(
        env!("CARGO_PKG_VERSION"),
        profile_label,
        PackageManagerOwner::SelfManaged,
    );
    manifest.save_atomic(&paths.install_manifest)?;

    let install_result =
        perform_transactional_install(paths, opts, &components, legacy_present, &mut manifest);

    match install_result {
        Ok(()) => {
            manifest.state = InstallState::Complete;
            manifest.save_atomic(&paths.install_manifest)?;
            println!(
                "Installation complete ({} files tracked in {}).",
                manifest.installed_files.len(),
                paths.install_manifest.display()
            );
            Ok(manifest)
        }
        Err(err) => {
            eprintln!("Installation failed ({err}); rolling back partial changes...");
            let _ = manifest.rollback();
            let _ = fs::remove_file(&paths.install_manifest);
            Err(err)
        }
    }
}

fn perform_transactional_install(
    paths: &ShowcasePaths,
    opts: &InstallOptions,
    components: &[ComponentId],
    legacy_present: bool,
    manifest: &mut InstallManifest,
) -> Result<()> {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let preinstall_backup_root = paths.backups_dir.join(format!("pre-install-{ts}"));

    // 1. Copy immutable assets into `$XDG_DATA_HOME/material-showcase/`
    let asset_pairs = [
        (
            "material-showcase.svg",
            "assets/material-showcase.svg",
            false,
        ),
        ("defaults/config.toml", "defaults/config.toml", false),
        (
            "defaults/fastfetch.jsonc",
            "defaults/fastfetch.jsonc",
            false,
        ),
        ("defaults/quotes.lua", "defaults/quotes.lua", false),
        ("libexec/pipes-runner.sh", "libexec/pipes-runner.sh", true),
    ];

    for (src_rel, dst_rel, executable) in asset_pairs {
        let dst = paths.data_dir.join(dst_rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }

        if let Some(src) = resolve_install_source_asset(
            paths,
            opts.source_assets_dir.as_deref(),
            src_rel,
            dst_rel,
        )? {
            if !is_same_file(&src, &dst) {
                backup_existing_path(
                    &dst,
                    &preinstall_backup_root,
                    &format!("data/{dst_rel}"),
                    manifest,
                )?;
                // Persist backup record BEFORE mutating target so SIGKILL/power-loss recovery can restore it.
                manifest.save_atomic(&paths.install_manifest)?;
                fs::copy(&src, &dst)?;
            }
        } else {
            let bytes = embedded_asset_bytes(src_rel).ok_or_else(|| {
                ShowcaseError::Installer(format!("bundled asset missing for '{src_rel}'"))
            })?;
            let needs_write = fs::read(&dst).map_or(true, |cur| cur != bytes);
            if needs_write {
                backup_existing_path(
                    &dst,
                    &preinstall_backup_root,
                    &format!("data/{dst_rel}"),
                    manifest,
                )?;
                manifest.save_atomic(&paths.install_manifest)?;
                fs::write(&dst, bytes)?;
            }
        }

        let mode = if executable { 0o755 } else { 0o644 };
        fs::set_permissions(&dst, fs::Permissions::from_mode(mode))?;
        manifest.record_file(&dst)?;
        manifest.save_atomic(&paths.install_manifest)?;
    }

    // 2. Install portable hicolor SVG icon symlinks & `.desktop` entries (backing up any pre-existing files!)
    let icon_target = paths.data_dir.join("assets/material-showcase.svg");
    fs::create_dir_all(&paths.icons_dir)?;
    fs::create_dir_all(&paths.desktop_apps_dir)?;

    let exe_str = std::env::current_exe()
        .ok()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n == "material-showcase")
        })
        .map_or_else(
            || "material-showcase".to_string(),
            |p| p.display().to_string(),
        );

    // Install the single canonical desktop entry & icon symlink matching `SHOWCASE_APP_ID`
    // so Wayland docks group all Showcase windows under ONE icon.
    let wm_class = "material-showcase";
    let icon_link = paths.icons_dir.join(format!("{wm_class}.svg"));
    backup_existing_path(
        &icon_link,
        &preinstall_backup_root,
        &format!("icons/{wm_class}.svg"),
        manifest,
    )?;
    manifest.save_atomic(&paths.install_manifest)?;
    if fs::symlink_metadata(&icon_link).is_ok() {
        let _ = fs::remove_file(&icon_link);
    }
    symlink(&icon_target, &icon_link)?;
    manifest.installed_files.push(icon_link);
    manifest.save_atomic(&paths.install_manifest)?;

    let desktop_path = paths.desktop_apps_dir.join(format!("{wm_class}.desktop"));
    backup_existing_path(
        &desktop_path,
        &preinstall_backup_root,
        &format!("applications/{wm_class}.desktop"),
        manifest,
    )?;
    manifest.save_atomic(&paths.install_manifest)?;
    let content = format!(
        "[Desktop Entry]\n\
Type=Application\n\
Name=Material 3 Showcase\n\
Exec={exe_str} start\n\
Icon={}\n\
Terminal=false\n\
Categories=Utility;System;\n\
StartupWMClass={wm_class}\n",
        icon_target.display()
    );
    fs::write(&desktop_path, content)?;
    manifest.record_file(&desktop_path)?;
    manifest.save_atomic(&paths.install_manifest)?;

    // Back up and remove obsolete per-pane desktop entries / icon symlinks from older installs
    // so duplicate app metadata never lingers in `$XDG_DATA_HOME`.
    for legacy_cls in [
        "showcase-clock",
        "showcase-fastfetch",
        "showcase-cava",
        "showcase-matrix",
        "showcase-pipes",
    ] {
        let old_icon = paths.icons_dir.join(format!("{legacy_cls}.svg"));
        if fs::symlink_metadata(&old_icon).is_ok() {
            backup_existing_path(
                &old_icon,
                &preinstall_backup_root,
                &format!("icons/{legacy_cls}.svg"),
                manifest,
            )?;
            manifest.save_atomic(&paths.install_manifest)?;
            let _ = fs::remove_file(&old_icon);
        }

        let old_desktop = paths.desktop_apps_dir.join(format!("{legacy_cls}.desktop"));
        if fs::symlink_metadata(&old_desktop).is_ok() {
            backup_existing_path(
                &old_desktop,
                &preinstall_backup_root,
                &format!("applications/{legacy_cls}.desktop"),
                manifest,
            )?;
            manifest.save_atomic(&paths.install_manifest)?;
            let _ = fs::remove_file(&old_desktop);
        }
    }

    // Best-effort icon cache refresh (never fails installation if absent)
    if let Some(hicolor_dir) = paths.icons_dir.parent().and_then(Path::parent) {
        if find_executable("gtk-update-icon-cache").is_some() {
            let _ = Command::new("gtk-update-icon-cache")
                .args(["-f", "-t"])
                .arg(hicolor_dir)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status();
        }
    }

    // 2b. Install independent `showcase` command symlink into `$bin_dir/showcase`
    fs::create_dir_all(&paths.bin_dir)?;
    let showcase_link = paths.bin_dir.join("showcase");
    let link_target = resolve_showcase_symlink_target(&paths.bin_dir);
    backup_existing_path(
        &showcase_link,
        &preinstall_backup_root,
        "bin/showcase",
        manifest,
    )?;
    manifest.save_atomic(&paths.install_manifest)?;
    if fs::symlink_metadata(&showcase_link).is_ok() {
        let _ = fs::remove_file(&showcase_link);
    }
    symlink(&link_target, &showcase_link)?;
    if !manifest.installed_files.contains(&showcase_link) {
        manifest.installed_files.push(showcase_link);
    }
    manifest.save_atomic(&paths.install_manifest)?;

    // 2c. Install native Fish, Bash, and Zsh completion files for `showcase` and `material-showcase`
    install_native_completions(paths, &preinstall_backup_root, manifest)?;

    // 2d. Back up & cleanly remove obsolete Showcase `init` blocks / aliases from shell rc files
    let shell_cleanup_msgs = apply_legacy_shell_cleanup(
        paths,
        &preinstall_backup_root.join("shell-migration"),
        manifest,
    )?;
    for msg in &shell_cleanup_msgs {
        println!("{msg}");
    }

    // 3. Safe legacy migration (only when explicitly requested / authorized!)
    let mut cfg = Config::default();
    cfg.components.enabled = components.to_vec();

    if legacy_present && opts.migrate_legacy {
        let backup_root = paths.backups_dir.join(format!("legacy-migration-{ts}"));
        fs::create_dir_all(&backup_root)?;

        // Back up legacy quotes.lua verbatim and merge with the complete 920-quote bundled collection
        // so every original/custom user quote AND all newly bundled quotes are preserved without duplicates.
        let legacy_quotes = paths.config_dir.join("fastfetch/quotes.lua");
        if legacy_quotes.is_file() {
            let bak_quotes = backup_root.join("quotes.lua");
            fs::copy(&legacy_quotes, &bak_quotes)?;
            manifest.backups.push(BackupRecord {
                original: legacy_quotes.clone(),
                backup: bak_quotes,
                symlink_target: None,
            });
            manifest.save_atomic(&paths.install_manifest)?;
            let migrated_quotes = paths.config_dir.join("quotes.lua");
            if !migrated_quotes.exists() {
                let bundled_quotes = paths.data_dir.join("defaults/quotes.lua");
                let count =
                    merge_quote_collections(&legacy_quotes, &bundled_quotes, &migrated_quotes)?;
                manifest.created_user_files.push(migrated_quotes.clone());
                manifest.save_atomic(&paths.install_manifest)?;
                println!("Preserved {count} quotes at {}", migrated_quotes.display());
            }
            cfg.fastfetch.quotes_file = Some(migrated_quotes);
        }

        // Back up AND activate legacy fastfetch/config.jsonc as user override!
        let legacy_ff = paths.config_dir.join("fastfetch/config.jsonc");
        if legacy_ff.is_file() {
            let bak_ff = backup_root.join("fastfetch.jsonc");
            fs::copy(&legacy_ff, &bak_ff)?;
            manifest.backups.push(BackupRecord {
                original: legacy_ff.clone(),
                backup: bak_ff,
                symlink_target: None,
            });
            manifest.save_atomic(&paths.install_manifest)?;
            let migrated_ff = paths.config_dir.join("fastfetch.jsonc");
            if !migrated_ff.exists() {
                fs::copy(&legacy_ff, &migrated_ff)?;
                manifest.created_user_files.push(migrated_ff.clone());
                manifest.save_atomic(&paths.install_manifest)?;
                println!(
                    "Activated migrated Fastfetch config at {}",
                    migrated_ff.display()
                );
            }
        }

        // Back up AND import legacy layout.conf ratios / mode / opacity if present
        let legacy_layout = paths.config_dir.join("layout.conf");
        if legacy_layout.is_file() {
            let bak_layout = backup_root.join("layout.conf");
            fs::copy(&legacy_layout, &bak_layout)?;
            manifest.backups.push(BackupRecord {
                original: legacy_layout.clone(),
                backup: bak_layout,
                symlink_target: None,
            });
            manifest.save_atomic(&paths.install_manifest)?;
            if let Ok(raw) = fs::read_to_string(&legacy_layout) {
                apply_legacy_layout_conf(&raw, &mut cfg);
            }
        }
    }

    // 4. Write user config.toml ONLY if absent (never clobber existing user config!)
    // Track `created_config_file` so failed first-time installs roll it back cleanly,
    // while normal `uninstall` continues to preserve user config unless `--purge-config`.
    if !paths.config_file.exists() {
        cfg.write_atomic(&paths.config_file)?;
        manifest.created_config_file = Some(paths.config_file.clone());
        manifest.save_atomic(&paths.install_manifest)?;
    }

    manifest.save_atomic(&paths.install_manifest)?;
    Ok(())
}

fn resolve_showcase_symlink_target(bin_dir: &Path) -> PathBuf {
    let sibling = bin_dir.join("material-showcase");
    if sibling.exists() {
        return PathBuf::from("material-showcase");
    }
    if let Ok(exe) = std::env::current_exe() {
        if exe
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "material-showcase")
        {
            if exe.parent() == Some(bin_dir) {
                return PathBuf::from("material-showcase");
            }
            return exe;
        }
    }
    PathBuf::from("material-showcase")
}

fn install_native_completions(
    paths: &ShowcasePaths,
    preinstall_backup_root: &Path,
    manifest: &mut InstallManifest,
) -> Result<()> {
    let completion_specs: [(ShellKind, PathBuf, &str, &str); 6] = [
        (
            ShellKind::Fish,
            paths.fish_completions_dir.join("showcase.fish"),
            COMPLETION_COMMANDS[0],
            "completions/fish/showcase.fish",
        ),
        (
            ShellKind::Fish,
            paths.fish_completions_dir.join("material-showcase.fish"),
            COMPLETION_COMMANDS[1],
            "completions/fish/material-showcase.fish",
        ),
        (
            ShellKind::Bash,
            paths.bash_completions_dir.join("showcase"),
            COMPLETION_COMMANDS[0],
            "completions/bash/showcase",
        ),
        (
            ShellKind::Bash,
            paths.bash_completions_dir.join("material-showcase"),
            COMPLETION_COMMANDS[1],
            "completions/bash/material-showcase",
        ),
        (
            ShellKind::Zsh,
            paths.zsh_completions_dir.join("_showcase"),
            COMPLETION_COMMANDS[0],
            "completions/zsh/_showcase",
        ),
        (
            ShellKind::Zsh,
            paths.zsh_completions_dir.join("_material-showcase"),
            COMPLETION_COMMANDS[1],
            "completions/zsh/_material-showcase",
        ),
    ];

    for (shell, dst, cmd_name, bak_rel) in completion_specs {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = render_completions(shell, cmd_name);
        let needs_write = fs::read_to_string(&dst).map_or(true, |cur| cur != body);
        if needs_write {
            backup_existing_path(&dst, preinstall_backup_root, bak_rel, manifest)?;
            manifest.save_atomic(&paths.install_manifest)?;
            fs::write(&dst, body)?;
        }
        fs::set_permissions(&dst, fs::Permissions::from_mode(0o644))?;
        manifest.record_file(&dst)?;
        manifest.save_atomic(&paths.install_manifest)?;
    }

    Ok(())
}

/// Resolve an external asset source path for `install`:
/// - When `--source-assets` is explicitly provided, strictly require the asset inside that directory
///   (failing cleanly so rollback tests and custom asset bundles never silently fall back).
/// - Otherwise prefer a local repository checkout relative to `current_exe()` or `current_dir()`,
///   then fall back to `Ok(None)` so the caller writes the binary's canonical embedded bytes
///   (guaranteeing self-contained installs and fresh asset updates over stale prior installs).
fn resolve_install_source_asset(
    paths: &ShowcasePaths,
    source_assets_dir: Option<&Path>,
    src_rel: &str,
    dst_rel: &str,
) -> Result<Option<PathBuf>> {
    if let Some(root) = source_assets_dir {
        let direct = root.join(src_rel);
        if direct.is_file() {
            return Ok(Some(direct));
        }
        let nested = root.join(dst_rel);
        if nested.is_file() {
            return Ok(Some(nested));
        }
        return Err(ShowcaseError::Installer(format!(
            "bundled asset missing at {}",
            direct.display()
        )));
    }

    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            let dev = ancestor.join("assets").join(src_rel);
            if dev.is_file() {
                return Ok(Some(dev));
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let local = cwd.join("assets").join(src_rel);
        if local.is_file() {
            return Ok(Some(local));
        }
    }

    // Check system-packaged `/usr/share/material-showcase` before embedded bytes if present,
    // without matching the user's own `paths.data_dir` destination (so stale user assets get refreshed).
    for rel in [dst_rel, src_rel] {
        let sys = paths.system_data_dir.join(rel);
        if sys.is_file() {
            return Ok(Some(sys));
        }
    }

    // Use canonical compile-time embedded bytes (synchronized with this binary's exact version).
    let _ = resolve_bundled_asset;
    Ok(None)
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

fn backup_existing_path(
    target: &Path,
    backup_root: &Path,
    rel_label: &str,
    manifest: &mut InstallManifest,
) -> Result<()> {
    let Ok(meta) = fs::symlink_metadata(target) else {
        return Ok(());
    };
    if meta.file_type().is_symlink() {
        let link_target = fs::read_link(target)?;
        manifest.backups.push(BackupRecord {
            original: target.to_path_buf(),
            backup: PathBuf::new(),
            symlink_target: Some(link_target),
        });
    } else if meta.file_type().is_file() {
        let bak_path = backup_root.join(rel_label);
        if let Some(parent) = bak_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(target, &bak_path)?;
        manifest.backups.push(BackupRecord {
            original: target.to_path_buf(),
            backup: bak_path,
            symlink_target: None,
        });
    }
    Ok(())
}

/// Merge legacy user quotes with the bundled canonical quote collection, preserving every
/// original and custom user quote first and appending any newly added bundled quotes without duplicates.
pub fn merge_quote_collections(
    legacy_path: &Path,
    bundled_path: &Path,
    output_path: &Path,
) -> Result<usize> {
    let mut seen = std::collections::HashSet::<String>::new();
    let mut merged = Vec::<String>::new();

    for q in load_quotes(legacy_path) {
        if seen.insert(q.clone()) {
            merged.push(q);
        }
    }
    if bundled_path.is_file() {
        for q in load_quotes(bundled_path) {
            if seen.insert(q.clone()) {
                merged.push(q);
            }
        }
    }

    let mut out = String::from("return {\n");
    for q in &merged {
        let escaped = q
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t");
        out.push_str("    \"");
        out.push_str(&escaped);
        out.push_str("\",\n");
    }
    out.push_str("}\n");

    if let Some(parent) = output_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(output_path, out)?;
    Ok(merged.len())
}

/// Parse legacy `KEY=VALUE` `layout.conf` and import valid landscape ratios / mode / opacity.
pub fn apply_legacy_layout_conf(raw: &str, cfg: &mut Config) {
    let mut ratios = LandscapeRatios::default();
    let mut saw_ratio = false;

    let parse_ratio = |val: &str| -> Option<f32> {
        let n: f32 = val
            .trim()
            .trim_matches('"')
            .trim_matches('\'')
            .parse()
            .ok()?;
        let normalized = if n > 1.0 && n <= 100.0 { n / 100.0 } else { n };
        if normalized.is_finite() && (0.15..=0.85).contains(&normalized) {
            Some(normalized)
        } else {
            None
        }
    };

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_uppercase();
        let val = v
            .split('#')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"')
            .trim_matches('\'');
        match key.as_str() {
            "LEFT_COL_PCT" | "LEFT_COL_RATIO" | "LEFT_RATIO" | "COL_RATIO" | "LEFT_WIDTH_PCT" => {
                if let Some(r) = parse_ratio(val) {
                    ratios.left_col = r;
                    saw_ratio = true;
                }
            }
            "LEFT_TOP_PCT" | "TOP_LEFT_RATIO" | "CLOCK_RATIO" | "CLOCK_HEIGHT_PCT" => {
                if let Some(r) = parse_ratio(val) {
                    ratios.top_left = r;
                    saw_ratio = true;
                }
            }
            "RIGHT_TOP_PCT" | "TOP_RIGHT_RATIO" | "FASTFETCH_RATIO" | "FASTFETCH_HEIGHT_PCT" => {
                if let Some(r) = parse_ratio(val) {
                    ratios.top_right = r;
                    saw_ratio = true;
                }
            }
            "MATRIX_SPLIT_PCT"
            | "BOTTOM_RIGHT_LEFT_RATIO"
            | "MATRIX_RATIO"
            | "MATRIX_WIDTH_PCT" => {
                if let Some(r) = parse_ratio(val) {
                    ratios.bottom_right_left = r;
                    saw_ratio = true;
                }
            }
            "DEFAULT_MODE" | "MODE" => {
                if val.eq_ignore_ascii_case("single") {
                    cfg.mode = LaunchMode::Single;
                } else if val.eq_ignore_ascii_case("multi") {
                    cfg.mode = LaunchMode::Multi;
                }
            }
            "OPACITY" | "BACKGROUND_OPACITY" => {
                if let Ok(alpha) = val.parse::<f32>() {
                    if alpha.is_finite() && (0.0..=1.0).contains(&alpha) {
                        cfg.theme.opacity = OpacitySetting::Fixed(alpha);
                    }
                }
            }
            _ => {}
        }
    }

    if saw_ratio {
        cfg.layout.landscape_ratios = Some(ratios);
    }
}

/// Cleanly remove manifest-owned files while preserving user config (unless `purge_config`)
/// and NEVER uninstalling system packages.
pub fn run_uninstall(paths: &ShowcasePaths, purge_config: bool, yes: bool) -> Result<()> {
    let manifest = InstallManifest::load(&paths.install_manifest)?;
    let Some(manifest) = manifest else {
        println!(
            "No installation manifest found at {}; nothing to uninstall.",
            paths.install_manifest.display()
        );
        return Ok(());
    };

    println!(
        "Will remove {} manifest-owned file(s). System packages (kitty, fastfetch, cava, etc.) will NOT be touched.",
        manifest.installed_files.len()
    );
    if purge_config {
        println!(
            "WARNING: --purge-config will also remove {}",
            paths.config_file.display()
        );
    }
    if !yes && !prompt_confirm("Proceed with uninstall?")? {
        return Err(ShowcaseError::Cancelled);
    }

    let _ = stop_session(paths, DEFAULT_INSTANCE_ID, true);

    for path in manifest.installed_files.iter().rev() {
        if path.is_symlink() || path.is_file() {
            let _ = fs::remove_file(path);
        }
    }
    if purge_config && paths.config_file.is_file() {
        let _ = fs::remove_file(&paths.config_file);
    }
    let _ = fs::remove_file(&paths.install_manifest);

    println!("Material 3 Showcase uninstalled cleanly.");
    Ok(())
}

/// Parse a standard `SHA256SUMS` file and return the exact 64-char hex digest for `filename`.
pub fn parse_sha256sums(raw: &str, filename: &str) -> Result<String> {
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hex) = parts.next() else {
            continue;
        };
        let Some(entry_name) = parts.next() else {
            continue;
        };
        let clean_name = entry_name.trim_start_matches('*');
        if clean_name == filename {
            if hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Ok(hex.to_ascii_lowercase());
            }
            return Err(ShowcaseError::Upgrade(format!(
                "malformed SHA-256 digest for {filename} in SHA256SUMS"
            )));
        }
    }
    Err(ShowcaseError::Upgrade(format!(
        "SHA256SUMS does not contain an entry for {filename}"
    )))
}

/// Verify a downloaded release archive against `SHA256SUMS` before extraction or installation.
pub fn verify_archive_sha256(
    archive_path: &Path,
    sha256sums_raw: &str,
    archive_name: &str,
) -> Result<String> {
    let expected = parse_sha256sums(sha256sums_raw, archive_name)?;
    let actual = sha256_file(archive_path)?;
    if actual != expected {
        return Err(ShowcaseError::Upgrade(format!(
            "SHA-256 verification FAILED for {archive_name}: expected {expected}, got {actual}"
        )));
    }
    Ok(actual)
}

/// Back up `current_exe`, stage `verified_new_bin` on the same directory with `0755` + `sync_all()`,
/// and atomically rename over `current_exe`. Restores backup if rename fails.
pub fn atomic_swap_binary(
    current_exe: &Path,
    verified_new_bin: &Path,
    backup_dir: &Path,
) -> Result<PathBuf> {
    let meta = fs::symlink_metadata(verified_new_bin)?;
    if !meta.file_type().is_file() {
        return Err(ShowcaseError::Upgrade(format!(
            "verified binary {} is not a regular file",
            verified_new_bin.display()
        )));
    }
    let parent = current_exe.parent().ok_or_else(|| {
        ShowcaseError::Upgrade(format!(
            "cannot resolve parent directory of {}",
            current_exe.display()
        ))
    })?;

    fs::create_dir_all(backup_dir)?;
    let backup_path = backup_dir.join("material-showcase.bak");
    fs::copy(current_exe, &backup_path)?;

    let staged = parent.join(format!(".material-showcase.new.{}", std::process::id()));
    let stage_res = (|| -> std::io::Result<()> {
        let bytes = fs::read(verified_new_bin)?;
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&staged)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
        Ok(())
    })();
    if let Err(err) = stage_res {
        let _ = fs::remove_file(&staged);
        return Err(ShowcaseError::Upgrade(format!(
            "failed staging new binary: {err}"
        )));
    }

    if let Err(err) = fs::rename(&staged, current_exe) {
        let _ = fs::remove_file(&staged);
        let _ = fs::copy(&backup_path, current_exe);
        return Err(ShowcaseError::Upgrade(format!(
            "failed atomically replacing {}: {err} (backup preserved at {})",
            current_exe.display(),
            backup_path.display()
        )));
    }

    Ok(backup_path)
}

/// Parse a semantic version string (`v0.2.0` or `0.2.0`, ignoring optional `-pre`/`+build` suffix).
pub fn parse_semver(raw: &str) -> Result<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v');
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts
        .next()
        .and_then(|p| p.parse::<u64>().ok())
        .ok_or_else(|| ShowcaseError::Upgrade(format!("invalid semantic version '{raw}'")))?;
    let minor = parts
        .next()
        .and_then(|p| p.parse::<u64>().ok())
        .ok_or_else(|| ShowcaseError::Upgrade(format!("invalid semantic version '{raw}'")))?;
    let patch = parts
        .next()
        .and_then(|p| p.parse::<u64>().ok())
        .ok_or_else(|| ShowcaseError::Upgrade(format!("invalid semantic version '{raw}'")))?;
    if parts.next().is_some() {
        return Err(ShowcaseError::Upgrade(format!(
            "invalid semantic version '{raw}'"
        )));
    }
    Ok((major, minor, patch))
}

/// Returns `Ok(true)` strictly when `remote_tag` is newer than `current` (rejecting downgrades).
pub fn is_newer_version(current: &str, remote_tag: &str) -> Result<bool> {
    let cur = parse_semver(current)?;
    let rem = parse_semver(remote_tag)?;
    Ok(rem > cur)
}

/// Safely refresh bundled immutable assets from an extracted upgrade archive:
/// - Rejects symlinks (`symlink_metadata().file_type().is_file()` only)
/// - Propagates all copy/permission errors
/// - Refreshes SHA-256 digests in `manifest` when provided
pub fn refresh_verified_assets(
    extracted_assets: &Path,
    data_dir: &Path,
    mut manifest: Option<&mut InstallManifest>,
) -> Result<usize> {
    let meta = fs::symlink_metadata(extracted_assets)?;
    if !meta.file_type().is_dir() {
        return Err(ShowcaseError::Upgrade(format!(
            "refusing non-directory or symlink assets path {}",
            extracted_assets.display()
        )));
    }

    let mut refreshed = 0usize;
    for (src_rel, dst_rel, exec) in [
        (
            "material-showcase.svg",
            "assets/material-showcase.svg",
            false,
        ),
        ("defaults/config.toml", "defaults/config.toml", false),
        (
            "defaults/fastfetch.jsonc",
            "defaults/fastfetch.jsonc",
            false,
        ),
        ("defaults/quotes.lua", "defaults/quotes.lua", false),
        ("libexec/pipes-runner.sh", "libexec/pipes-runner.sh", true),
    ] {
        let src = extracted_assets.join(src_rel);
        let src_meta = match fs::symlink_metadata(&src) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => {
                return Err(ShowcaseError::Upgrade(format!(
                    "failed inspecting extracted asset {}: {err}",
                    src.display()
                )));
            }
        };
        if !src_meta.file_type().is_file() {
            return Err(ShowcaseError::Upgrade(format!(
                "refusing symlink or non-regular extracted asset {}",
                src.display()
            )));
        }
        let dst = data_dir.join(dst_rel);
        if let Some(p) = dst.parent() {
            fs::create_dir_all(p)?;
        }
        fs::copy(&src, &dst).map_err(|e| {
            ShowcaseError::Upgrade(format!(
                "failed updating bundled asset {}: {e}",
                dst.display()
            ))
        })?;
        if exec {
            fs::set_permissions(&dst, fs::Permissions::from_mode(0o755))?;
        }
        if let Some(m) = manifest.as_deref_mut() {
            m.record_file(&dst)?;
        }
        refreshed += 1;
    }

    Ok(refreshed)
}

/// Release upgrade entry point:
/// - Disabled at compile time for distro-managed packages (`--no-default-features`)
/// - Defers to native package manager if manifest records `Pacman`/`Rpm`/`Deb`
/// - Supports `--check` for read-only update checks
/// - Requires explicit user confirmation, HTTPS-only URLs, strict SHA-256 verification before
///   extraction, backup of the current executable, and atomic swap.
pub fn run_upgrade(paths: &ShowcasePaths, check_only: bool, yes: bool) -> Result<()> {
    #[cfg(not(feature = "self-upgrade"))]
    {
        let _ = (paths, check_only, yes);
        Err(ShowcaseError::SelfUpgradeDisabled)
    }

    #[cfg(feature = "self-upgrade")]
    {
        struct StagingCleanup(PathBuf);
        impl Drop for StagingCleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        if let Some(m) = InstallManifest::load(&paths.install_manifest)? {
            match m.managed_by {
                PackageManagerOwner::SelfManaged => {}
                owner => {
                    return Err(ShowcaseError::Upgrade(format!(
                        "installation is managed by {owner:?}; upgrade using your system package manager"
                    )));
                }
            }
        }

        let target = match std::env::consts::ARCH {
            "x86_64" => "x86_64-unknown-linux-gnu",
            "aarch64" => "aarch64-unknown-linux-gnu",
            other => {
                return Err(ShowcaseError::Upgrade(format!(
                    "unsupported architecture '{other}' for GitHub release self-upgrade"
                )));
            }
        };

        let current = env!("CARGO_PKG_VERSION");
        println!("Current version: v{current}");
        println!("Checking latest GitHub release...");

        let resp = ureq::get(
            "https://api.github.com/repos/material-showcase/material-showcase/releases/latest",
        )
        .header("User-Agent", &format!("material-showcase/{current}"))
        .call()
        .map_err(|e| ShowcaseError::Upgrade(format!("failed querying GitHub Releases API: {e}")))?;

        let raw_json = resp
            .into_body()
            .read_to_string()
            .map_err(|e| ShowcaseError::Upgrade(format!("failed reading release body: {e}")))?;
        let body: serde_json::Value = serde_json::from_str(&raw_json)
            .map_err(|e| ShowcaseError::Upgrade(format!("invalid release JSON: {e}")))?;

        let tag = body
            .get("tag_name")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| {
                ShowcaseError::Upgrade("release payload missing tag_name".to_string())
            })?;

        if !is_newer_version(current, tag)? {
            println!("Already up to date (current: v{current}, latest release: {tag}).");
            return Ok(());
        }

        println!("New release available: {tag} (current: v{current}).");
        if check_only {
            println!("Run `material-showcase upgrade` to download, verify SHA-256, and install.");
            return Ok(());
        }

        if !yes
            && !prompt_confirm(&format!(
                "Download, verify SHA-256, and install release {tag} ({target})?"
            ))?
        {
            return Err(ShowcaseError::Cancelled);
        }

        let archive_name = format!("material-showcase-{target}.tar.gz");
        let base_dl = format!(
            "https://github.com/material-showcase/material-showcase/releases/download/{tag}"
        );
        let archive_url = find_release_asset_url(&body, &archive_name)
            .unwrap_or_else(|| format!("{base_dl}/{archive_name}"));
        let sums_url = find_release_asset_url(&body, "SHA256SUMS")
            .unwrap_or_else(|| format!("{base_dl}/SHA256SUMS"));

        if !archive_url.starts_with("https://") || !sums_url.starts_with("https://") {
            return Err(ShowcaseError::Upgrade(
                "refusing non-HTTPS release download URL".to_string(),
            ));
        }

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let staging_dir = paths
            .state_dir
            .join(format!("upgrade-staging-{}-{ts}", std::process::id()));
        {
            use std::os::unix::fs::DirBuilderExt as _;
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&staging_dir)?;
        }
        let _cleanup = StagingCleanup(staging_dir.clone());

        println!("Downloading SHA256SUMS and {archive_name}...");
        let sums_raw = ureq::get(&sums_url)
            .header("User-Agent", &format!("material-showcase/{current}"))
            .call()
            .map_err(|e| ShowcaseError::Upgrade(format!("failed downloading SHA256SUMS: {e}")))?
            .into_body()
            .read_to_string()
            .map_err(|e| ShowcaseError::Upgrade(format!("failed reading SHA256SUMS: {e}")))?;

        let archive_bytes = ureq::get(&archive_url)
            .header("User-Agent", &format!("material-showcase/{current}"))
            .call()
            .map_err(|e| ShowcaseError::Upgrade(format!("failed downloading {archive_name}: {e}")))?
            .into_body()
            .with_config()
            .limit(64 * 1024 * 1024)
            .read_to_vec()
            .map_err(|e| ShowcaseError::Upgrade(format!("failed reading {archive_name}: {e}")))?;

        let archive_path = staging_dir.join(&archive_name);
        fs::write(&archive_path, &archive_bytes)?;

        let verified_hex = verify_archive_sha256(&archive_path, &sums_raw, &archive_name)?;
        println!("SHA-256 verified: {verified_hex}");

        let extract_dir = staging_dir.join("extract");
        fs::create_dir_all(&extract_dir)?;
        let status = Command::new("tar")
            .args(["--no-same-owner", "--no-same-permissions", "-xzf"])
            .arg(&archive_path)
            .arg("-C")
            .arg(&extract_dir)
            .status()
            .map_err(|e| ShowcaseError::Upgrade(format!("failed invoking tar: {e}")))?;
        if !status.success() {
            return Err(ShowcaseError::Upgrade(format!(
                "tar extraction failed with status {status}"
            )));
        }

        let new_bin = extract_dir.join("material-showcase");
        let current_exe = std::env::current_exe().map_err(|e| {
            ShowcaseError::Upgrade(format!("failed resolving current executable: {e}"))
        })?;
        let backup_dir = paths
            .backups_dir
            .join(format!("upgrade-v{current}-to-{tag}-{ts}"));
        let backup_bin = atomic_swap_binary(&current_exe, &new_bin, &backup_dir)?;

        // Refresh bundled immutable assets (rejecting symlinks, propagating errors),
        // standalone command symlink, and native shell completions, then update manifest.
        let mut manifest_opt = InstallManifest::load(&paths.install_manifest)?;
        let extracted_assets = extract_dir.join("assets");
        if extracted_assets.exists() {
            refresh_verified_assets(&extracted_assets, &paths.data_dir, manifest_opt.as_mut())?;
        }
        if let Some(mut m) = manifest_opt {
            let showcase_link = paths.bin_dir.join("showcase");
            if fs::symlink_metadata(&showcase_link).is_err() {
                let _ = fs::create_dir_all(&paths.bin_dir);
                if symlink(
                    resolve_showcase_symlink_target(&paths.bin_dir),
                    &showcase_link,
                )
                .is_ok()
                    && !m.installed_files.contains(&showcase_link)
                {
                    m.installed_files.push(showcase_link);
                }
            }
            let _ = install_native_completions(paths, &backup_dir.join("completions"), &mut m);
            m.version = tag.trim_start_matches('v').to_string();
            m.save_atomic(&paths.install_manifest)?;
        }

        println!(
            "Upgraded {} to {tag} (previous binary backed up at {}).",
            current_exe.display(),
            backup_bin.display()
        );
        Ok(())
    }
}

#[cfg(feature = "self-upgrade")]
fn find_release_asset_url(body: &serde_json::Value, name: &str) -> Option<String> {
    body.get("assets")?
        .as_array()?
        .iter()
        .find(|a| a.get("name").and_then(serde_json::Value::as_str) == Some(name))
        .and_then(|a| a.get("browser_download_url"))
        .and_then(serde_json::Value::as_str)
        .map(ToString::to_string)
}

fn prompt_confirm(question: &str) -> Result<bool> {
    print!("{question} [y/N]: ");
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    let ans = line.trim().to_ascii_lowercase();
    Ok(ans == "y" || ans == "yes")
}
