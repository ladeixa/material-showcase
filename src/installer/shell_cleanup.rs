use std::fs;
use std::path::{Path, PathBuf};

use crate::error::Result;
use crate::installer::manifest::{BackupRecord, InstallManifest};
use crate::paths::ShowcasePaths;
use crate::session::completions::ShellKind;

/// Legacy shell command/helper names managed by older Material 3 Showcase releases.
const LEGACY_SHOWCASE_HELPERS: &[&str] = &[
    "_showcase_launch_detached",
    "showcase",
    "showcase-single",
    "showcase-floating",
    "showcase-desk",
    "showcase-stop",
    "showcase-restart",
    "showcase-restart-single",
    "showcase-restart-floating",
    "showcase-status",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyShellAction {
    /// Rewrite an existing user rc file in-place, removing ONLY Showcase-owned lines/blocks.
    StripLines {
        path: PathBuf,
        shell: ShellKind,
        removed_items: Vec<String>,
        cleaned_content: String,
    },
    /// Remove an obsolete Showcase-owned drop-in file (e.g. `conf.d/material-showcase.fish`
    /// or a Showcase-generated `functions/showcase*.fish` file).
    RemoveDropIn { path: PathBuf, reason: String },
}

impl LegacyShellAction {
    #[must_use]
    pub fn path(&self) -> &Path {
        match self {
            Self::StripLines { path, .. } | Self::RemoveDropIn { path, .. } => path,
        }
    }
}

/// Inspect user Fish, Bash, and Zsh startup locations for obsolete Material 3 Showcase
/// `init` blocks, aliases, or helper functions without modifying any files.
#[must_use]
pub fn detect_legacy_shell_actions(paths: &ShowcasePaths) -> Vec<LegacyShellAction> {
    let mut actions = Vec::new();
    let xdg_config = paths
        .config_dir
        .parent()
        .map_or_else(|| paths.home_dir.join(".config"), Path::to_path_buf);

    let rc_candidates = [
        (xdg_config.join("custom/config.fish"), ShellKind::Fish),
        (xdg_config.join("fish/config.fish"), ShellKind::Fish),
        (paths.home_dir.join(".bashrc"), ShellKind::Bash),
        (paths.home_dir.join(".zshrc"), ShellKind::Zsh),
    ];

    for (rc_path, shell) in rc_candidates {
        if let Ok(raw) = fs::read_to_string(&rc_path) {
            let (cleaned, removed) = strip_legacy_shell_integration(&raw, shell);
            if !removed.is_empty() && cleaned != raw {
                actions.push(LegacyShellAction::StripLines {
                    path: rc_path,
                    shell,
                    removed_items: removed,
                    cleaned_content: cleaned,
                });
            }
        }
    }

    // Check obsolete Fish drop-in / autoloaded helper files ONLY if clearly Showcase-owned.
    let drop_in_candidates = [
        xdg_config.join("fish/conf.d/material-showcase.fish"),
        xdg_config.join("fish/conf.d/showcase.fish"),
    ];
    for drop_in in drop_in_candidates {
        if let Ok(raw) = fs::read_to_string(&drop_in) {
            if is_showcase_owned_shell_file(&raw) {
                actions.push(LegacyShellAction::RemoveDropIn {
                    path: drop_in,
                    reason: "obsolete Showcase Fish conf.d helper".to_string(),
                });
            }
        }
    }

    let fish_funcs_dir = xdg_config.join("fish/functions");
    for helper in LEGACY_SHOWCASE_HELPERS {
        let fn_file = fish_funcs_dir.join(format!("{helper}.fish"));
        if let Ok(raw) = fs::read_to_string(&fn_file) {
            if is_showcase_owned_shell_file(&raw) {
                actions.push(LegacyShellAction::RemoveDropIn {
                    path: fn_file,
                    reason: format!("obsolete Showcase Fish helper function '{helper}'"),
                });
            }
        }
    }

    actions
}

/// Apply detected legacy shell cleanups safely:
/// - Copies each touched file verbatim into `backup_root`
/// - Persists the `BackupRecord` to `manifest` BEFORE modifying or deleting the target
/// - Never alters unrelated user lines, aliases, functions, or PATH entries
pub fn apply_legacy_shell_cleanup(
    paths: &ShowcasePaths,
    backup_root: &Path,
    manifest: &mut InstallManifest,
) -> Result<Vec<String>> {
    let actions = detect_legacy_shell_actions(paths);
    let mut summary = Vec::new();

    for (idx, action) in actions.into_iter().enumerate() {
        let target = action.path().to_path_buf();
        let file_name = target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("shell-rc");
        let bak_path = backup_root.join(format!("{idx}-{file_name}"));
        if let Some(parent) = bak_path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&target, &bak_path)?;
        manifest.backups.push(BackupRecord {
            original: target.clone(),
            backup: bak_path,
            symlink_target: None,
        });
        // Persist backup BEFORE modifying target so crash/rollback restores verbatim.
        manifest.save_atomic(&paths.install_manifest)?;

        match action {
            LegacyShellAction::StripLines {
                path,
                removed_items,
                cleaned_content,
                ..
            } => {
                fs::write(&path, cleaned_content)?;
                summary.push(format!(
                    "Cleaned {} ({} legacy Showcase entry/block(s) removed)",
                    path.display(),
                    removed_items.len()
                ));
            }
            LegacyShellAction::RemoveDropIn { path, reason } => {
                fs::remove_file(&path)?;
                summary.push(format!("Removed {} ({reason})", path.display()));
            }
        }
    }

    Ok(summary)
}

/// Pure, deterministic scrubber that removes ONLY obsolete Material 3 Showcase
/// `init` blocks, aliases, and helper functions while leaving all unrelated user
/// configuration intact.
#[must_use]
pub fn strip_legacy_shell_integration(content: &str, shell: ShellKind) -> (String, Vec<String>) {
    match shell {
        ShellKind::Fish => strip_fish(content),
        ShellKind::Bash | ShellKind::Zsh => strip_posix(content),
    }
}

fn is_showcase_banner_comment(line: &str) -> bool {
    let t = line.trim();
    if !t.starts_with('#') {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    lower.contains("material 3 showcase")
        || lower.contains("material-showcase")
        || lower.contains("material showcase")
}

fn is_showcase_owned_shell_file(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    lower.contains("material-showcase")
        || lower.contains("showcase-launcher.fish")
        || lower.contains("_showcase_launch_detached")
        || lower.contains("start-showcase.sh")
}

fn line_references_showcase_backend(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("material-showcase")
        || lower.contains("showcase-launcher.fish")
        || lower.contains("_showcase_launch_detached")
        || lower.contains("start-showcase.sh")
        || lower.contains("stop-showcase.sh")
        || lower.contains("restart-showcase.sh")
}

fn is_legacy_fish_single_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() || t.starts_with('#') {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    // `material-showcase init fish | source` or `source ... showcase-launcher.fish`
    if lower.contains("material-showcase")
        && lower.contains("init fish")
        && lower.contains("source")
    {
        return true;
    }
    if (lower.starts_with("source ") || lower.contains(" source "))
        && lower.contains("showcase-launcher.fish")
    {
        return true;
    }
    // `alias showcase ...` / `alias showcase-floating=...` / `abbr -a showcase ...`
    if (t.starts_with("alias ") || t.starts_with("abbr ")) && line_references_showcase_backend(t) {
        return LEGACY_SHOWCASE_HELPERS.iter().any(|name| {
            let after_kw = t
                .split_whitespace()
                .skip(1)
                .find(|tok| !tok.starts_with('-'))
                .unwrap_or("");
            let alias_name = after_kw
                .split('=')
                .next()
                .unwrap_or("")
                .trim_matches(['\'', '"']);
            alias_name == *name
        });
    }
    false
}

fn is_fish_block_opener(trimmed: &str) -> bool {
    trimmed.starts_with("if ")
        || trimmed.starts_with("for ")
        || trimmed.starts_with("while ")
        || trimmed.starts_with("switch ")
        || trimmed.starts_with("function ")
        || trimmed == "begin"
        || trimmed.starts_with("begin ")
}

fn strip_fish(content: &str) -> (String, Vec<String>) {
    let lines: Vec<&str> = content.lines().collect();
    let had_trailing_newline = content.ends_with('\n');
    let mut keep = vec![true; lines.len()];
    let mut removed = Vec::new();

    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();

        // 1. Check `if ... end` blocks whose body solely initializes Material 3 Showcase
        if trimmed.starts_with("if ") {
            let mut depth = 1usize;
            let mut j = i + 1;
            while j < lines.len() && depth > 0 {
                let tj = lines[j].trim();
                if is_fish_block_opener(tj) {
                    depth += 1;
                } else if tj == "end" || tj.starts_with("end;") || tj.starts_with("end ") {
                    depth -= 1;
                }
                j += 1;
            }
            if depth == 0 {
                let block = &lines[i..j];
                let block_has_init = block.iter().any(|l| {
                    let lo = l.to_ascii_lowercase();
                    (lo.contains("material-showcase") && lo.contains("init fish"))
                        || lo.contains("showcase-launcher.fish")
                });
                let all_body_lines_showcase = block.iter().all(|l| {
                    let tl = l.trim();
                    tl.is_empty()
                        || tl.starts_with('#')
                        || tl == "end"
                        || tl == "else"
                        || (tl.starts_with("if ") && line_references_showcase_backend(tl))
                        || (tl.starts_with("else if ") && line_references_showcase_backend(tl))
                        || is_legacy_fish_single_line(tl)
                });
                if block_has_init && all_body_lines_showcase {
                    for slot in &mut keep[i..j] {
                        *slot = false;
                    }
                    strip_preceding_banner(&lines, &mut keep, i);
                    removed.push("Fish `material-showcase init fish` block".to_string());
                    i = j;
                    continue;
                }
            }
        }

        // 2. Check legacy Showcase `function <name> ... end` blocks
        if let Some(rest) = trimmed.strip_prefix("function ") {
            let fn_name = rest.split_whitespace().next().unwrap_or("");
            if LEGACY_SHOWCASE_HELPERS.contains(&fn_name) {
                let mut depth = 1usize;
                let mut j = i + 1;
                while j < lines.len() && depth > 0 {
                    let tj = lines[j].trim();
                    if is_fish_block_opener(tj) {
                        depth += 1;
                    } else if tj == "end" || tj.starts_with("end;") || tj.starts_with("end ") {
                        depth -= 1;
                    }
                    j += 1;
                }
                if depth == 0
                    && lines[i..j]
                        .iter()
                        .any(|l| line_references_showcase_backend(l))
                {
                    for slot in &mut keep[i..j] {
                        *slot = false;
                    }
                    strip_preceding_banner(&lines, &mut keep, i);
                    removed.push(format!("Fish legacy function `{fn_name}`"));
                    i = j;
                    continue;
                }
            }
        }

        // 3. Single-line Fish `init fish | source`, `source ... showcase-launcher.fish`, or legacy alias
        if is_legacy_fish_single_line(trimmed) {
            keep[i] = false;
            strip_preceding_banner(&lines, &mut keep, i);
            removed.push(format!("Fish legacy line: {trimmed}"));
        }

        i += 1;
    }

    (
        reassemble_lines(&lines, &keep, had_trailing_newline),
        removed,
    )
}

fn is_legacy_posix_single_line(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() || t.starts_with('#') {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    if lower.contains("material-showcase")
        && (lower.contains("init bash") || lower.contains("init zsh"))
    {
        return true;
    }
    if let Some(rest) = t.strip_prefix("alias ") {
        let alias_name = rest
            .split('=')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches(['\'', '"']);
        if LEGACY_SHOWCASE_HELPERS.contains(&alias_name) && line_references_showcase_backend(t) {
            return true;
        }
    }
    // Single-line helper function e.g. `showcase() { _showcase_launch_detached start "$@"; }`
    if let Some((lhs, rhs)) = t.split_once("()") {
        let fn_name = lhs.trim().trim_start_matches("function ").trim();
        if LEGACY_SHOWCASE_HELPERS.contains(&fn_name)
            && rhs.contains('{')
            && rhs.contains('}')
            && line_references_showcase_backend(rhs)
        {
            return true;
        }
    }
    false
}

fn strip_posix(content: &str) -> (String, Vec<String>) {
    let lines: Vec<&str> = content.lines().collect();
    let had_trailing_newline = content.ends_with('\n');
    let mut keep = vec![true; lines.len()];
    let mut removed = Vec::new();

    let mut i = 0;
    while i < lines.len() {
        let trimmed = lines[i].trim();

        // 1. Conditional `if ... material-showcase ...; then ... init bash|zsh ... fi` blocks
        if trimmed.starts_with("if ") && line_references_showcase_backend(trimmed) {
            let mut j = i + 1;
            let mut found_fi = false;
            while j < lines.len() {
                if lines[j].trim() == "fi" {
                    found_fi = true;
                    j += 1;
                    break;
                }
                j += 1;
            }
            if found_fi {
                let block = &lines[i..j];
                let has_init = block.iter().any(|l| {
                    let lo = l.to_ascii_lowercase();
                    lo.contains("material-showcase")
                        && (lo.contains("init bash") || lo.contains("init zsh"))
                });
                let safe_body = block.iter().all(|l| {
                    let tl = l.trim();
                    tl.is_empty()
                        || tl.starts_with('#')
                        || tl == "then"
                        || tl == "else"
                        || tl == "fi"
                        || (tl.starts_with("if ") && line_references_showcase_backend(tl))
                        || (tl.starts_with("elif ") && line_references_showcase_backend(tl))
                        || is_legacy_posix_single_line(tl)
                });
                if has_init && safe_body {
                    for slot in &mut keep[i..j] {
                        *slot = false;
                    }
                    strip_preceding_banner(&lines, &mut keep, i);
                    removed.push("POSIX `material-showcase init` block".to_string());
                    i = j;
                    continue;
                }
            }
        }

        // 2. Multi-line legacy function `_showcase_launch_detached() { ... }` or `showcase() { ... }`
        if let Some((lhs, rhs)) = trimmed.split_once("()") {
            let fn_name = lhs.trim().trim_start_matches("function ").trim();
            if LEGACY_SHOWCASE_HELPERS.contains(&fn_name)
                && rhs.trim().ends_with('{')
                && !rhs.contains('}')
            {
                let mut depth = 1usize;
                let mut j = i + 1;
                while j < lines.len() && depth > 0 {
                    for ch in lines[j].chars() {
                        if ch == '{' {
                            depth += 1;
                        } else if ch == '}' {
                            depth = depth.saturating_sub(1);
                        }
                    }
                    j += 1;
                }
                if depth == 0
                    && lines[i..j]
                        .iter()
                        .any(|l| line_references_showcase_backend(l))
                {
                    for slot in &mut keep[i..j] {
                        *slot = false;
                    }
                    strip_preceding_banner(&lines, &mut keep, i);
                    removed.push(format!("POSIX legacy function `{fn_name}`"));
                    i = j;
                    continue;
                }
            }
        }

        // 3. Single-line `eval "$(material-showcase init bash|zsh)"`, alias, or 1-line helper function
        if is_legacy_posix_single_line(trimmed) {
            keep[i] = false;
            strip_preceding_banner(&lines, &mut keep, i);
            removed.push(format!("POSIX legacy line: {trimmed}"));
        }

        i += 1;
    }

    (
        reassemble_lines(&lines, &keep, had_trailing_newline),
        removed,
    )
}

fn strip_preceding_banner(lines: &[&str], keep: &mut [bool], block_start: usize) {
    if block_start > 0
        && keep[block_start - 1]
        && is_showcase_banner_comment(lines[block_start - 1])
    {
        keep[block_start - 1] = false;
    }
}

fn reassemble_lines(lines: &[&str], keep: &[bool], had_trailing_newline: bool) -> String {
    let mut out: Vec<&str> = Vec::with_capacity(lines.len());
    for (idx, line) in lines.iter().enumerate() {
        if !keep[idx] {
            continue;
        }
        // Avoid leaving multiple consecutive blank lines right where a block was stripped
        if line.trim().is_empty() && out.last().is_some_and(|prev| prev.trim().is_empty()) {
            continue;
        }
        out.push(line);
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    let mut joined = out.join("\n");
    if !joined.is_empty() && had_trailing_newline {
        joined.push('\n');
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_fish_init_block_while_preserving_unrelated_user_config() {
        let input = "\
set -g fish_key_bindings fish_vi_key_bindings
alias ll 'eza -la'

# ── Material 3 Showcase ──────────────────────────────
if test -x \"$HOME/.local/bin/material-showcase\"
    \"$HOME/.local/bin/material-showcase\" init fish | source
else if command -q material-showcase
    material-showcase init fish | source
end
";
        let (cleaned, removed) = strip_legacy_shell_integration(input, ShellKind::Fish);
        assert_eq!(removed.len(), 1);
        assert_eq!(
            cleaned,
            "set -g fish_key_bindings fish_vi_key_bindings\nalias ll 'eza -la'\n"
        );
        // Second pass must be strictly idempotent
        let (cleaned2, removed2) = strip_legacy_shell_integration(&cleaned, ShellKind::Fish);
        assert_eq!(removed2, Vec::<String>::new());
        assert_eq!(cleaned2, cleaned);
    }

    #[test]
    fn strips_bash_and_zsh_init_and_aliases_without_touching_unrelated_lines() {
        let input = "\
# ~/.bashrc
alias ls='ls --color=auto'
alias grep='grep --color=auto'
export PATH=\"$HOME/.local/bin:$PATH\"

# Material 3 Showcase
eval \"$(material-showcase init bash)\"
alias showcase-desk='material-showcase start --floating --layout desk'
alias my-other-tool='echo keep me'
";
        let (cleaned, removed) = strip_legacy_shell_integration(input, ShellKind::Bash);
        assert_eq!(removed.len(), 2);
        assert!(cleaned.contains("alias ls='ls --color=auto'"));
        assert!(cleaned.contains("export PATH=\"$HOME/.local/bin:$PATH\""));
        assert!(cleaned.contains("alias my-other-tool='echo keep me'"));
        assert!(!cleaned.contains("init bash"));
        assert!(!cleaned.contains("showcase-desk"));
        assert!(!cleaned.contains("# Material 3 Showcase"));
    }

    #[test]
    fn preserves_unrelated_showcase_named_alias_not_pointing_to_project() {
        let input = "alias showcase='cd ~/my-portfolio'\n";
        let (cleaned, removed) = strip_legacy_shell_integration(input, ShellKind::Bash);
        assert_eq!(removed, Vec::<String>::new());
        assert_eq!(cleaned, input);
    }
}
