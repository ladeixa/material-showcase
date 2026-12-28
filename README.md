# Material 3 Showcase

A fast, self-contained Rust workspace controller, responsive layout engine, and TUI suite for a transparent **Material 3 Expressive** showcase on **Hyprland + Kitty**.

Launch five coordinated transparent terminal applications in your active Hyprland workspace with a single command (`showcase` or `material-showcase start`), complete with live Material You color synchronization, adaptive multi-monitor layouts (landscape, ultrawide, portrait, compact), and automatic event-driven power saving whenever the workspace is hidden.

---

## Five Showcase Applications

1. **Material 3 Digital Clock** — Native Rust (`ratatui` + `crossterm`) transparent `HH:MM:SS` TUI clock with 60-second progress bar, weekday/date, timezone, 24h/12h toggle (`h`), automatic Nerd Font / ASCII icon fallback, and zero opaque background painting.
2. **Fastfetch + Random Session Quotes** — Runs `fastfetch` with Material 3 semantic styling and displays one randomly selected quote per session from a bundled 920-quote collection (`assets/defaults/quotes.lua`), kept immutable across refreshes and live monitor re-layouts.
3. **CAVA** — Supervised audio spectrum visualizer with dynamically generated 6-stop Material 3 gradients, automatic `pipewire` → `pulse` → `alsa` backend detection, and live framerate throttling (active vs. power-save) via `SIGUSR1` / `SIGUSR2`.
4. **CMatrix** — Coordinated transparent digital rain (`background == color0` enforced so Kitty transparency stays intact) with live speed throttling over Kitty's Unix socket IPC.
5. **pipes.sh** — Supervised animated pipes wrapped with a zero-fork pure-ANSI `tput` shim (`assets/libexec/pipes-runner.sh`) and automatic power-save throttling.

---

## Adaptive Layout Engine

Material 3 Showcase computes responsive layouts from the live Hyprland monitor's logical resolution, fractional scale, rotation transform (`0°/90°/180°/270°`), reserved bar insets, CSS gaps, and border widths:

| Topology | Aspect / Size | Layout Strategy |
|---|---|---|
| **Landscape** | `16:10` / `16:9` (`>= 1380×820`) | 2-column Bento grid: Clock + CAVA on left; Fastfetch over Matrix + Pipes on right |
| **Ultrawide** | Aspect `>= 2.10` (`2560×1080`, `3440×1440`) | 3-column wide composition preventing overly stretched panes |
| **Portrait** | Aspect `< 0.85` (`1080×1920`, rotated monitors) | Full-width stacked Clock → Fastfetch → CAVA above side-by-side Matrix + Pipes |
| **Square** | Aspect `0.85..1.35` (`1280×1024`, `1024×768`) | Balanced 2×2 / 5-pane split with aspect-aware proportions |
| **Compact / Constrained** | `< 1380w` or `< 820h` (`1366×768`, `800×600`, `640×480`) | Auto-scales font (`10.5pt` → `9.5pt`), switches Fastfetch to compact rows, and applies `drop` (default) or `stack` overflow policy so no pane ever clips or overlaps |

- **Two Launch Modes:** Multi-window (`mode = "multi"`, default — 5 independent transparent Kitty windows tiled via Hyprland `dwindle`) and Single-window (`--single` — 1 Kitty OS window using native Kitty splits driven by the exact same layout tree).
- **Non-`dwindle` Safety:** If the active workspace uses `master` or another layout, `non_dwindle_policy = "fallback_single"` (default) automatically uses `--single` without mutating your Hyprland layout.
- **Live Monitor Adaptation:** Moving the Showcase workspace between landscape and portrait monitors (or changing resolution, scale, or rotation) triggers an automatic quote-preserving re-layout.

---

## Supported Environments

- **Verified (Live Compositor & End-to-End Tested):**
  - **Arch Linux** (`x86_64`) with **Hyprland `0.57.2`** (`LuaApi`), **Kitty**, **Fish**, and **End4Dots** (also tested in Standalone theme mode).
  - Live multi-monitor layouts verified on `1920×1200` (16:10), `2560×1440` (16:9), and `1080×1920` (9:16 rotated portrait).
- **Protocol & Packaging Support (Unit/Fixture Tested, Not Live-Runtime Verified on Hardware):**
  - **Hyprland `< 0.55`** (`hyprlang` legacy IPC) — verified against protocol fixtures (`0.45.0`), not live-tested on an older compositor binary.
  - **Fedora / Debian / Ubuntu** distro detection, `.deb` / `.rpm` metadata, and disposable container specs (`tests/containers/`).
  - **`aarch64` (ARM64)** cross-target build configuration in CI.

---

## Dependencies

- **Required:**
  - **Hyprland** (`>= 0.35.0`; auto-negotiates `< 0.55` `hyprlang` and `>= 0.55` `hl.dsp.*` Lua API)
  - **Kitty** (`>= 0.26`; `>= 0.30` recommended)
  - **Rust toolchain `>= 1.91`** (for building from source)
- **Optional Visualizers (depending on enabled components):**
  - `fastfetch`
  - `cava`
  - `cmatrix`
  - `pipes.sh` (Arch AUR: `pipes.sh`; Debian/Ubuntu: `pipes-sh`)
  - A Nerd Font such as `ttf-jetbrains-mono-nerd` (automatically falls back to ASCII icons if absent)

---

## Installation From Source

```bash
git clone https://github.com/material-showcase/material-showcase.git
cd material-showcase

# Build with locked dependencies (includes optional interactive GitHub self-updater)
cargo build --release --locked

# Or build for distro-managed environments (self-upgrade disabled at compile time):
# cargo build --release --locked --no-default-features

# Install binary to ~/.local/bin
install -Dm755 target/release/material-showcase ~/.local/bin/material-showcase

# Inspect environment & preview installation plan (makes zero changes)
~/.local/bin/material-showcase doctor
~/.local/bin/material-showcase install --dry-run

# Install bundled assets, icons, desktop entries, and default config (rootless)
~/.local/bin/material-showcase install --profile full
```

See [docs/installation.md](docs/installation.md) for minimal/custom profiles, safe legacy migration (`--migrate-legacy`), Arch `PKGBUILD`, and upgrade instructions.

---

## Shell Integration (Fish, Bash, Zsh)

`material-showcase init <shell>` outputs zero-side-effect launcher functions (`showcase`, `showcase-single`, `showcase-stop`, `showcase-restart`, `showcase-restart-single`, `showcase-status`).

### Fish

Add to `~/.config/fish/config.fish` (or `~/.config/custom/config.fish`):

```fish
if test -x "$HOME/.local/bin/material-showcase"
    "$HOME/.local/bin/material-showcase" init fish | source
else if command -q material-showcase
    material-showcase init fish | source
end
```

### Bash / Zsh

Add to `~/.bashrc` or `~/.zshrc`:

```bash
eval "$(material-showcase init bash)"   # or zsh
```

### Invoking Terminal Behavior

- Running `showcase` (via Fish/Bash/Zsh) or `material-showcase start` directly inside a local interactive Hyprland Kitty terminal detaches the launcher via `setsid` and closes **only** that verified ancestor terminal window so it never remains as an unintended 6th tiled pane.
- Unrelated Kitty windows are never touched.
- Pass `--keep-terminal` to keep the invoking terminal open.
- Launching from inside `tmux`, `screen`, or `SSH` automatically preserves the invoking terminal.

---

## Usage & CLI Commands

```bash
showcase                             # Launch 5 transparent windows (via shell init)
showcase-single                      # Launch 1 transparent window with responsive splits
showcase-stop                        # Stop Showcase without closing your terminal
showcase-restart                     # Cleanly restart without duplicates
showcase-status                      # Print JSON runtime status

material-showcase start              # Direct CLI start (5 windows, detaches local terminal)
material-showcase start --single     # Direct CLI single-window mode
material-showcase start --keep-terminal
material-showcase stop
material-showcase restart
material-showcase status
material-showcase doctor             # Non-destructive dependency & environment audit
material-showcase config show        # Print effective config
material-showcase config validate    # Validate config.toml and schema version
material-showcase config paths       # Print resolved XDG paths
material-showcase hyprland version   # Inspect detected Hyprland version & IPC protocol
```

---

## Configuration

User configuration lives at `$XDG_CONFIG_HOME/material-showcase/config.toml` (`~/.config/material-showcase/config.toml`).

- **Theme Modes (`theme.mode`):** `"auto"` (uses End4Dots Material You files if present, otherwise Standalone), `"end4dots"`, or `"standalone"` (`tonal-violet`, `ocean-teal`, `warm-amber`, `rose-quartz`, plus optional `[theme.custom_colors]` hex overrides).
- **Transparency (`theme.opacity`):** `"inherit"` reads your existing Kitty `background_opacity` (defaulting to `0.85`) without modifying your global Kitty config, or set a fixed value `0.0..=1.0`.
- **Power Saving (`[power]`):** Automatically transitions hidden Showcase workspaces to reversible Linux `SCHED_BATCH` scheduling, throttles CAVA (`60` → `2` FPS), slows CMatrix (`6` → `9`), slows `pipes.sh`, and pauses Fastfetch/Clock redraws, restoring everything immediately on focus or exit.

See [docs/configuration.md](docs/configuration.md) for the full `schema_version = 1` reference and optional user overrides (`fastfetch.jsonc`, `quotes.lua`, `kitty-extra.conf`).

---

## Architecture Overview

- **`src/hyprland/`** — Native Unix-socket IPC client (`.socket.sock`) and auto-reconnecting event stream (`.socket2.sock`) supporting both `< 0.55` `hyprlang` and `>= 0.55` `hl.dsp.*` Lua API.
- **`src/layout/`** — Pure constraint-solving layout engine outputting a single `SplitNode` tree consumed by both multi-window Hyprland `dwindle` tiling and `--single` Kitty sessions.
- **`src/kitty/` & `src/theme/`** — Native Kitty DCS JSON remote-control client, End4Dots debounced `inotify` watcher with partial-write validation, and Standalone Material 3 palettes.
- **`src/power/` & `src/daemon.rs`** — Single-instance `flock`-guarded daemon with RAII `RestoreGuard`, multi-monitor visibility tracking, and live monitor geometry re-layout.
- **`src/panes/`** — Built-in Ratatui clock, Fastfetch + Lua/TOML quote pane, and foreground-PTY supervisors (`PR_SET_PDEATHSIG`) for CAVA and `pipes.sh`.
- **`src/installer/`** — Consent-gated transactional installer, incremental `install-manifest.json` with SHA-256 rollback, legacy migration, and SHA-256-verified self-updater.

---

## Uninstallation

```bash
# Removes only manifest-owned assets, desktop entries, and icon symlinks.
# Preserves your config.toml and NEVER uninstalls system packages.
material-showcase uninstall

# Also remove ~/.config/material-showcase/config.toml:
material-showcase uninstall --purge-config
```

Remove the `material-showcase init ...` block from your shell config and delete `~/.local/bin/material-showcase` to finish removal.

---

## Troubleshooting & Known Limitations

See [docs/troubleshooting.md](docs/troubleshooting.md) for diagnostics (`material-showcase doctor`, `-vv status`, daemon logs, and crash recovery).

**Known Limitations:**
- Live runtime compositor verification has been completed on Arch Linux (`x86_64`) + Hyprland `0.57.2`. Older Hyprland versions (`< 0.55`), Fedora/Debian/Ubuntu packages, and `aarch64` binaries are supported in code/CI but have not been live-tested on physical hardware.
- CAVA visualizes active audio from PipeWire/PulseAudio/ALSA; when no audio stream is playing, CAVA renders a flat baseline.
- `material-showcase upgrade` checks GitHub Releases for the configured repository URL (`Cargo.toml` / `src/installer/mod.rs`); distro-packaged builds (`--no-default-features`) disable self-upgrade so upgrades remain under your system package manager.

---

## Development & Testing

```bash
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --no-default-features --all-targets -- -D warnings
cargo test --locked
cargo test --locked --no-default-features
bash -n assets/libexec/pipes-runner.sh packaging/bootstrap.sh tests/headless_hyprland.sh
```

---

## License & Third-Party Notices

Licensed under the **MIT License** — see [LICENSE](LICENSE).

- External applications (`kitty`, `fastfetch`, `cava`, `cmatrix`, `pipes.sh`) and Nerd Fonts are **not** bundled or redistributed; they are invoked from the host system when installed.
- Rust crate dependencies in `Cargo.lock` use MIT, Apache-2.0, BSD-3-Clause, ISC, Zlib, Unlicense, CC0-1.0, CDLA-Permissive-2.0 (`webpki-roots`), and MPL-2.0 (`option-ext`, unmodified library dependency via `directories`).
