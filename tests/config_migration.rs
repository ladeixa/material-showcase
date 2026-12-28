use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

use tempfile::tempdir;

use material_showcase::config::{
    ComponentId, Config, IconMode, LaunchMode, NonDwindlePolicy, OpacitySetting, OverflowPolicy,
    ThemeMode, CURRENT_SCHEMA_VERSION,
};
use material_showcase::error::ShowcaseError;
use material_showcase::paths::ShowcasePaths;

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

#[test]
fn loads_defaults_when_config_file_does_not_exist() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let backups_dir = dir.path().join("backups");

    let report = Config::load_or_default(&cfg_path, &backups_dir, true).unwrap();
    assert!(report.source_path.is_none());
    assert!(report.migrated_from.is_none());
    assert!(report.backup_path.is_none());
    assert_eq!(report.config, Config::default());
    assert_eq!(report.config.layout.overflow_policy, OverflowPolicy::Drop);
    assert_eq!(
        report.config.layout.non_dwindle_policy,
        NonDwindlePolicy::FallbackSingle
    );
}

#[test]
fn loads_valid_v1_fixture_without_migration() {
    let raw = fs::read_to_string(fixture_path("config_v1_valid.toml")).unwrap();
    let (cfg, migrated, warnings) = Config::parse_and_migrate(&raw).unwrap();

    assert!(migrated.is_none());
    assert_eq!(warnings, Vec::<String>::new());
    assert_eq!(cfg.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(
        cfg.components.enabled,
        vec![
            ComponentId::Clock,
            ComponentId::Fastfetch,
            ComponentId::Cava
        ]
    );
    assert_eq!(cfg.theme.mode, ThemeMode::Standalone);
    assert_eq!(cfg.theme.preset, "ocean-teal");
    assert_eq!(cfg.theme.opacity, OpacitySetting::Fixed(0.85));
    assert_eq!(cfg.theme.icons, IconMode::Ascii);
    assert_eq!(cfg.fastfetch.refresh_seconds, 45);
}

#[test]
fn migrates_v0_legacy_fixture_with_backup_and_atomic_write() {
    let dir = tempdir().unwrap();
    let cfg_path = dir.path().join("config.toml");
    let backups_dir = dir.path().join("backups");
    let legacy_raw = fs::read_to_string(fixture_path("config_v0_legacy.toml")).unwrap();
    fs::write(&cfg_path, &legacy_raw).unwrap();

    let report = Config::load_or_default(&cfg_path, &backups_dir, true).unwrap();
    assert_eq!(report.migrated_from, Some(0));
    assert_eq!(report.config.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(report.config.mode, LaunchMode::Single);
    assert_eq!(report.config.theme.opacity, OpacitySetting::Fixed(0.9));
    assert_eq!(report.config.theme.mode, ThemeMode::Standalone);
    assert!(!report.config.clock.format_24h);
    assert_eq!(
        report.config.fastfetch.quotes_file,
        Some(PathBuf::from("/tmp/my-quotes.lua"))
    );

    // Backup contains verbatim legacy file
    let backup = report.backup_path.expect("backup must be created");
    assert!(backup.is_file());
    assert_eq!(fs::read_to_string(&backup).unwrap(), legacy_raw);

    // Persisted file reloads cleanly as v1 with no further migration
    let reload = Config::load_or_default(&cfg_path, &backups_dir, true).unwrap();
    assert!(reload.migrated_from.is_none());
    assert!(reload.backup_path.is_none());
    assert_eq!(reload.config, report.config);
}

#[test]
fn future_schema_emits_warning_and_ignores_unknown_keys() {
    let raw = fs::read_to_string(fixture_path("config_v99_future.toml")).unwrap();
    let (cfg, migrated, warnings) = Config::parse_and_migrate(&raw).unwrap();
    assert!(migrated.is_none());
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("schema_version=99"));
    assert_eq!(cfg.mode, LaunchMode::Single);
    assert_eq!(cfg.layout.overflow_policy, OverflowPolicy::Stack);
}

#[test]
fn rejects_invalid_config_values_explicitly() {
    let bad_empty_components = r"
schema_version = 1
[components]
enabled = []
";
    assert!(matches!(
        Config::parse_and_migrate(bad_empty_components),
        Err(ShowcaseError::ConfigValidation(_))
    ));

    let bad_opacity = r#"
schema_version = 1
[theme]
opacity = "opaque"
"#;
    assert!(matches!(
        Config::parse_and_migrate(bad_opacity),
        Err(ShowcaseError::ConfigParse(_))
    ));

    let bad_refresh = r"
schema_version = 1
[fastfetch]
refresh_seconds = 1
";
    assert!(matches!(
        Config::parse_and_migrate(bad_refresh),
        Err(ShowcaseError::ConfigValidation(_))
    ));
}

#[test]
fn xdg_paths_respect_custom_environment_variables() {
    let dir = tempdir().unwrap();
    let cfg_home = dir.path().join("cfg");
    let data_home = dir.path().join("data");
    let state_home = dir.path().join("state");
    let runtime_dir = dir.path().join("run");

    let map: HashMap<&str, String> = HashMap::from([
        ("HOME", dir.path().to_string_lossy().into_owned()),
        ("XDG_CONFIG_HOME", cfg_home.to_string_lossy().into_owned()),
        ("XDG_DATA_HOME", data_home.to_string_lossy().into_owned()),
        ("XDG_STATE_HOME", state_home.to_string_lossy().into_owned()),
        (
            "XDG_RUNTIME_DIR",
            runtime_dir.to_string_lossy().into_owned(),
        ),
    ]);

    let paths = ShowcasePaths::from_lookup(|k| map.get(k).cloned(), None).unwrap();
    assert_eq!(
        paths.config_file,
        cfg_home.join("material-showcase/config.toml")
    );
    assert_eq!(paths.data_dir, data_home.join("material-showcase"));
    assert_eq!(paths.logs_dir, state_home.join("material-showcase/logs"));
    assert_eq!(
        paths.backups_dir,
        state_home.join("material-showcase/backups")
    );
    assert_eq!(paths.runtime_root, runtime_dir.join("material-showcase"));
}
