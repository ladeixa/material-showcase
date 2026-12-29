# Installation & Migration Guide

## Prerequisites

- **Compositor:** Hyprland `>= 0.35.0` (auto-detects both `< 0.55` `hyprlang` and `>= 0.55` native Lua API `hl.dsp.*`).
- **Terminal:** Kitty (`>= 0.26`; `>= 0.30` recommended).
- **Building from source:** Rust toolchain `>= 1.91` (`rustup` recommended on Debian/Ubuntu where distro `rustc` may be older).
- **Optional visualizers (depending on profile):** `fastfetch`, `cava`, `cmatrix`, `pipes.sh` (or Debian/Ubuntu `pipes-sh`), and a Nerd Font (`ttf-jetbrains-mono-nerd`, with automatic ASCII fallback if absent).

## 1. Build & Install From Source

```bash
git clone https://github.com/material-showcase/material-showcase.git
cd material-showcase
cargo build --release --locked
install -Dm755 target/release/material-showcase ~/.local/bin/material-showcase
```

For distro-managed builds (disabling the GitHub self-updater):
```bash
cargo build --release --no-default-features
```

## 2. Inspect Plan Before Installing Assets

```bash
material-showcase doctor
material-showcase install --dry-run
```

## 3. User-Local Installation (Rootless)

```bash
# Full profile (Clock, Fastfetch, CAVA, CMatrix, pipes.sh)
material-showcase install --profile full

# Minimal profile (Clock + Fastfetch only)
material-showcase install --profile minimal

# Custom subset
material-showcase install --components clock,fastfetch,cava

# Optional: specify an explicit bundled assets directory
material-showcase install --source-assets /path/to/assets
```

To also offer native package-manager installation for missing dependencies (always asks explicit confirmation before running `sudo`):
```bash
material-showcase install --profile full --install-packages
```

## 4. Safe Migration From Legacy `~/.config/material-showcase/`

When you are ready to switch from the earlier Bash/Python Showcase:
```bash
material-showcase install --profile full --migrate-legacy --dry-run
material-showcase install --profile full --migrate-legacy
```
- Backs up legacy `fastfetch/quotes.lua`, `fastfetch/config.jsonc`, and `layout.conf` under `$XDG_STATE_HOME/material-showcase/backups/legacy-migration-<timestamp>/`.
- Preserves all 408 legacy quotes (and any custom entries) merged with the complete 920-quote collection at `$XDG_CONFIG_HOME/material-showcase/quotes.lua`, activates your custom Fastfetch config at `$XDG_CONFIG_HOME/material-showcase/fastfetch.jsonc`, and imports `layout.conf` split ratios/opacity into `config.toml`.
- Never overwrites an existing `config.toml` or modifies your Fish/Hyprland/Kitty configs without explicit consent.

## 5. Checking & Applying GitHub Upgrades (Non-Distro Builds)

```bash
# Read-only check for a newer GitHub Release (never downloads or replaces binaries)
material-showcase upgrade --check

# Interactive SHA-256-verified self-upgrade (backs up current binary and swaps atomically)
material-showcase upgrade
```
Distro-managed builds (`--no-default-features`, AUR/RPM/DEB) disable `upgrade` at compile time and defer to your native package manager.

## 6. Independent Command & Native Shell Completions (Fish, Bash, Zsh)

`material-showcase install` automatically installs:
- The standalone command symlink `~/.local/bin/showcase -> material-showcase`
- Native Fish completions: `~/.config/fish/completions/{showcase,material-showcase}.fish`
- Native Bash completions: `~/.local/share/bash-completion/completions/{showcase,material-showcase}`
- Native Zsh completions: `~/.local/share/zsh/site-functions/_{showcase,material-showcase}`

No shell aliases, wrapper functions, or `eval` lines in `~/.bashrc`, `~/.zshrc`, or `config.fish` are required. Make sure `~/.local/bin` is on your `$PATH` (and for Zsh, ensure `~/.local/share/zsh/site-functions` is included in `$fpath` before `compinit`).

When upgrading from an older alias- or `init`-based setup, `material-showcase install` automatically backs up any affected shell rc files to `$XDG_STATE_HOME/material-showcase/backups/` and removes only obsolete Showcase `init`/alias entries while leaving all unrelated configuration untouched.

To inspect completion output directly:
```bash
showcase completions fish   # or bash / zsh
```

## 7. Clean Uninstallation

```bash
# Removes manifest-owned assets, desktop entries, icon symlinks,
# the `~/.local/bin/showcase` symlink, and Fish/Bash/Zsh completion files.
# Preserves config.toml and NEVER uninstalls system packages.
showcase uninstall

# Also remove config.toml
showcase uninstall --purge-config
```
