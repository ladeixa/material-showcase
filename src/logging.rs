use clap::ValueEnum;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum LogFormat {
    #[default]
    Text,
    Json,
}

/// Initialize structured `tracing` logging on `stderr` so `stdout` remains clean
/// for machine-readable subcommands (`config show`, `hyprland monitors`, etc.).
pub fn init(verbosity: i8, format: LogFormat) {
    let default_level = match verbosity {
        v if v <= -1 => "error",
        0 => "warn",
        1 => "info",
        _ => "debug",
    };

    let directive = format!("material_showcase={default_level}");
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(directive));

    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_target(true);

    match format {
        LogFormat::Text => {
            let _ = builder.compact().try_init();
        }
        LogFormat::Json => {
            let _ = builder.json().try_init();
        }
    }
}
