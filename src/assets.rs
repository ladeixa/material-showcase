use std::fs::{self, DirBuilder, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use tracing::debug;

use crate::error::{Result, ShowcaseError};
use crate::paths::ShowcasePaths;

static ASSET_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub const ASSET_SVG: &str = "material-showcase.svg";
pub const ASSET_CONFIG_TOML: &str = "defaults/config.toml";
pub const ASSET_FASTFETCH_JSONC: &str = "defaults/fastfetch.jsonc";
pub const ASSET_QUOTES_LUA: &str = "defaults/quotes.lua";
pub const ASSET_PIPES_RUNNER: &str = "libexec/pipes-runner.sh";

/// Canonical immutable assets compiled directly into the binary so user-local installs
/// (`~/.local/bin/material-showcase install`) and direct invocations behave identically
/// to running out of a source checkout from any working directory.
const EMBEDDED_SVG: &[u8] = include_bytes!("../assets/material-showcase.svg");
const EMBEDDED_CONFIG_TOML: &[u8] = include_bytes!("../assets/defaults/config.toml");
const EMBEDDED_FASTFETCH_JSONC: &[u8] = include_bytes!("../assets/defaults/fastfetch.jsonc");
const EMBEDDED_QUOTES_LUA: &[u8] = include_bytes!("../assets/defaults/quotes.lua");
const EMBEDDED_PIPES_RUNNER: &[u8] = include_bytes!("../assets/libexec/pipes-runner.sh");

/// Return compile-time embedded bytes for a canonical bundled asset key.
#[must_use]
pub fn embedded_asset_bytes(rel: &str) -> Option<&'static [u8]> {
    match rel {
        "material-showcase.svg" | "assets/material-showcase.svg" => Some(EMBEDDED_SVG),
        "defaults/config.toml" => Some(EMBEDDED_CONFIG_TOML),
        "defaults/fastfetch.jsonc" => Some(EMBEDDED_FASTFETCH_JSONC),
        "defaults/quotes.lua" => Some(EMBEDDED_QUOTES_LUA),
        "libexec/pipes-runner.sh" => Some(EMBEDDED_PIPES_RUNNER),
        _ => None,
    }
}

/// Locate a canonical bundled asset on disk across:
/// 1. `$XDG_DATA_HOME/material-showcase/<rel>`
/// 2. `/usr/share/material-showcase/<rel>`
/// 3. Ancestors of `current_exe()` (`<repo>/assets/<rel>`)
/// 4. Current working directory (`./assets/<rel>`)
#[must_use]
pub fn resolve_asset_on_disk(paths: &ShowcasePaths, rel: &str) -> Option<PathBuf> {
    let standard = paths.resolve_asset(rel);
    if standard.is_file() {
        return Some(standard);
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().skip(1).take(4) {
            let dev = ancestor.join("assets").join(rel);
            if dev.is_file() {
                debug!(path = %dev.display(), "resolved bundled asset relative to executable");
                return Some(dev);
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let local = cwd.join("assets").join(rel);
        if local.is_file() {
            debug!(path = %local.display(), "resolved bundled asset relative to cwd");
            return Some(local);
        }
    }
    None
}

/// Resolve an asset from disk if installed/checked-out, or materialize the binary's
/// compile-time embedded canonical bytes into `instance_dir` (mode `0o700` if executable,
/// `0o600` otherwise) so runtime launches never fail due to missing on-disk assets.
pub fn materialize_runtime_asset(
    paths: &ShowcasePaths,
    instance_dir: &Path,
    rel: &str,
    executable: bool,
) -> Result<PathBuf> {
    if let Some(existing) = resolve_asset_on_disk(paths, rel) {
        if !executable || is_readable_file(&existing) {
            return Ok(existing);
        }
    }

    let bytes = embedded_asset_bytes(rel).ok_or_else(|| {
        ShowcaseError::Process(format!("bundled runtime asset '{rel}' not found"))
    })?;

    if !instance_dir.exists() {
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(instance_dir)?;
    }
    let filename = Path::new(rel)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("asset");
    let seq = ASSET_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let target = instance_dir.join(format!("bundled-{filename}"));
    let tmp = instance_dir.join(format!(
        ".bundled-{filename}.{}.{seq}.tmp",
        std::process::id()
    ));
    let mode = if executable { 0o700 } else { 0o600 };

    let write_res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::set_permissions(&tmp, fs::Permissions::from_mode(mode))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    if let Err(err) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    debug!(
        asset = rel,
        materialized = %target.display(),
        "materialized embedded bundled asset into runtime directory"
    );
    Ok(target)
}

fn is_readable_file(path: &Path) -> bool {
    fs::File::open(path).is_ok()
}
