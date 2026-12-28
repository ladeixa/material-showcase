use std::path::Path;
use std::process::ExitCode;

use clap::Parser;
use tracing::{error, info};

use material_showcase::cli::{parse_component_list, Cli, Commands, ConfigAction, HyprlandAction};
use material_showcase::config::{Config, LaunchMode};
use material_showcase::daemon::run_daemon;
use material_showcase::error::{Result, ShowcaseError};
use material_showcase::hyprland::HyprlandClient;
use material_showcase::installer::{
    run_doctor, run_install, run_uninstall, run_upgrade, InstallOptions,
};
use material_showcase::logging;
use material_showcase::panes::{cava, clock, fastfetch, pipes};
use material_showcase::paths::ShowcasePaths;
use material_showcase::session::shell_init::render_shell_init;
use material_showcase::session::{start_session, status_session, stop_session, StartOptions};

fn main() -> ExitCode {
    let cli = Cli::parse();
    logging::init(cli.verbosity(), cli.log_format);

    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!(error = %err, "command failed");
            eprintln!("Error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[allow(clippy::too_many_lines)]
fn run(cli: Cli) -> Result<()> {
    let paths = ShowcasePaths::from_env()?;
    let config_path = cli.config.unwrap_or_else(|| paths.config_file.clone());

    match cli.command {
        Commands::Config { action } => run_config(&action, &paths, &config_path),
        Commands::Hyprland { action } => run_hyprland(&action),
        Commands::Start {
            single,
            multi,
            instance,
            wait_pid,
            wait_window,
            keep_terminal,
            target_workspace,
            force_quote,
        } => {
            let force_mode = if single {
                Some(LaunchMode::Single)
            } else if multi {
                Some(LaunchMode::Multi)
            } else {
                None
            };
            let opts = StartOptions {
                force_mode,
                instance_id: instance,
                wait_pid,
                wait_window,
                keep_terminal,
                target_workspace,
                force_quote,
            };
            if material_showcase::session::maybe_detach_from_invoking_terminal(
                &paths,
                &config_path,
                &opts,
                false,
            )? {
                return Ok(());
            }
            let state = start_session(&paths, &config_path, &opts)?;
            println!(
                "Material 3 Showcase started ({:?}, {:?}, {} window(s) on workspace {}).",
                state.mode,
                state.topology,
                state.window_addresses.len(),
                state.workspace_id
            );
            Ok(())
        }
        Commands::Stop { instance } => {
            stop_session(&paths, &instance, cli.quiet)?;
            if !cli.quiet {
                println!("Material 3 Showcase stopped.");
            }
            Ok(())
        }
        Commands::Restart {
            single,
            multi,
            instance,
            wait_pid,
            wait_window,
            keep_terminal,
            target_workspace,
        } => {
            let force_mode = if single {
                Some(LaunchMode::Single)
            } else if multi {
                Some(LaunchMode::Multi)
            } else {
                None
            };
            let opts = StartOptions {
                force_mode,
                instance_id: instance.clone(),
                wait_pid,
                wait_window,
                keep_terminal,
                target_workspace,
                force_quote: None,
            };
            if material_showcase::session::maybe_detach_from_invoking_terminal(
                &paths,
                &config_path,
                &opts,
                true,
            )? {
                return Ok(());
            }
            stop_session(&paths, &instance, true)?;
            std::thread::sleep(std::time::Duration::from_millis(150));
            let state = start_session(&paths, &config_path, &opts)?;
            println!(
                "Material 3 Showcase restarted ({:?}, {:?}, {} window(s) on workspace {}).",
                state.mode,
                state.topology,
                state.window_addresses.len(),
                state.workspace_id
            );
            Ok(())
        }
        Commands::Status { instance } => {
            let report = status_session(&paths, &instance)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
            Ok(())
        }
        Commands::Init { shell } => {
            let bin = std::env::current_exe()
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
            print!("{}", render_shell_init(shell, &bin));
            Ok(())
        }
        Commands::Doctor => {
            let cfg = Config::load_or_default(&config_path, &paths.backups_dir, false)?.config;
            let report = run_doctor(&paths, &cfg);
            println!(
                "{}",
                serde_json::to_string_pretty(&report).unwrap_or_default()
            );
            Ok(())
        }
        Commands::Install {
            profile,
            components,
            dry_run,
            yes,
            install_packages,
            migrate_legacy,
            source_assets,
        } => {
            let custom_components = match components {
                Some(raw) => Some(parse_component_list(&raw)?),
                None => None,
            };
            let _ = run_install(
                &paths,
                &InstallOptions {
                    profile,
                    custom_components,
                    dry_run,
                    yes,
                    install_packages,
                    migrate_legacy,
                    source_assets_dir: source_assets,
                },
            )?;
            Ok(())
        }
        Commands::Uninstall { purge_config, yes } => run_uninstall(&paths, purge_config, yes),
        Commands::Upgrade { check, yes } => run_upgrade(&paths, check, yes),
        Commands::Daemon { instance } => {
            let instance_dir = paths.instance_runtime_dir(&instance);
            run_daemon(&paths, &config_path, &instance_dir)
        }
        Commands::Clock {
            powersave_flag,
            use_12h,
            ascii,
        } => clock::run_clock(&powersave_flag, !use_12h, !ascii),
        Commands::FastfetchPane {
            config_jsonc,
            powersave_flag,
            quote_file,
            refresh_seconds,
            compact,
        } => {
            let quote = quote_file
                .as_deref()
                .and_then(|p| std::fs::read_to_string(p).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    std::env::var("SHOWCASE_SESSION_QUOTE")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                })
                .unwrap_or_else(|| "Material 3 Showcase".to_string());
            fastfetch::run_fastfetch_pane(
                &config_jsonc,
                &quote,
                &powersave_flag,
                refresh_seconds,
                compact,
            )
        }
        Commands::CavaPane { cava_conf } => cava::run_cava_pane(&cava_conf),
        Commands::PipesPane {
            runner,
            powersave_flag,
            pipes_bin,
            args,
        } => pipes::run_pipes_pane(&runner, &powersave_flag, pipes_bin.as_deref(), &args),
    }
}

fn run_config(action: &ConfigAction, paths: &ShowcasePaths, config_path: &Path) -> Result<()> {
    match action {
        ConfigAction::Paths => {
            let json = serde_json::to_string_pretty(paths).map_err(|e| {
                ShowcaseError::ConfigValidation(format!("failed to serialize paths: {e}"))
            })?;
            println!("{json}");
            Ok(())
        }
        ConfigAction::Show => {
            let report = Config::load_or_default(config_path, &paths.backups_dir, false)?;
            let rendered = toml::to_string_pretty(&report.config)?;
            print!("{rendered}");
            Ok(())
        }
        ConfigAction::Validate => {
            let report = Config::load_or_default(config_path, &paths.backups_dir, false)?;
            info!(
                schema_version = report.config.schema_version,
                migrated_from = ?report.migrated_from,
                "configuration valid"
            );
            match report.source_path {
                Some(p) => println!(
                    "Configuration OK: {} (schema v{}{})",
                    p.display(),
                    report.config.schema_version,
                    report
                        .migrated_from
                        .map(|v| format!(", migrated in-memory from v{v}"))
                        .unwrap_or_default()
                ),
                None => println!(
                    "Configuration OK: using built-in defaults (no file at {})",
                    config_path.display()
                ),
            }
            for w in &report.warnings {
                eprintln!("Warning: {w}");
            }
            Ok(())
        }
    }
}

fn run_hyprland(action: &HyprlandAction) -> Result<()> {
    let client = HyprlandClient::connect_from_env()?;
    match action {
        HyprlandAction::Version => {
            let info = client.version_info()?;
            let summary = serde_json::json!({
                "version": client.version().to_string(),
                "protocol": client.protocol(),
                "branch": info.branch,
                "commit": info.commit,
                "tag": info.tag,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&summary).unwrap_or_default()
            );
            Ok(())
        }
        HyprlandAction::Monitors => {
            let monitors = client.monitors()?;
            println!(
                "{}",
                serde_json::to_string_pretty(&monitors).unwrap_or_default()
            );
            Ok(())
        }
        HyprlandAction::Workspace => {
            let ws = client.active_workspace()?;
            println!("{}", serde_json::to_string_pretty(&ws).unwrap_or_default());
            Ok(())
        }
        HyprlandAction::Options => {
            let opts = client.layout_options()?;
            println!(
                "{}",
                serde_json::to_string_pretty(&opts).unwrap_or_default()
            );
            Ok(())
        }
        HyprlandAction::ActiveWindow => {
            if let Some(win) = client.active_window()? {
                println!("{}", win.address);
            }
            Ok(())
        }
    }
}
