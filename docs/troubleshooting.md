# Troubleshooting

## 1. Run Diagnostics First

```bash
material-showcase doctor
material-showcase -vv status
```

## 2. Hyprland IPC Errors

- **`missing required environment variable 'HYPRLAND_INSTANCE_SIGNATURE'`:** Run inside an active Hyprland Wayland session (not a bare TTY or SSH session without exported Hyprland env vars).
- **Non-`dwindle` Hyprland layout (`master`, `scrolling`):** By default (`non_dwindle_policy = "fallback_single"`), `material-showcase` automatically switches to single-window Kitty splits so your Hyprland layout is never mutated. Set `non_dwindle_policy = "workspace_override"` in `config.toml` if you explicitly want 5 windows via a scoped workspace rule.

## 3. Terminal Transparency & Theme Sync

- **End4Dots mode:** Ensure `~/.local/state/quickshell/user/generated/colors.json` and `terminal/kitty-theme.conf` exist. Partial mid-`sed` updates from End4Dots `applycolor.sh` are automatically debounced (300ms) and validated before applying.
- **Standalone mode:** Set `theme.mode = "standalone"` and choose `preset` (`tonal-violet`, `ocean-teal`, `warm-amber`, `rose-quartz`). `background == color0` is enforced automatically so `cmatrix` remains transparent.
- **Opacity:** `theme.opacity = "inherit"` reads `background_opacity` from `~/.config/custom/kitty.conf` or `~/.config/kitty/kitty.conf` (defaulting to `0.85`). Set a fixed number like `opacity = 0.85` to override.

## 4. Missing Optional Visualizers (`pipes.sh`, `fastfetch`, `cava`)

- **Debian/Ubuntu `pipes-sh`:** Installs `/usr/games/pipes`, which `pipes-runner.sh` discovers automatically even if `/usr/games` is not in `$PATH`.
- **Arch/Fedora `pipes.sh`:** Absent from official base repos. Either install `pipes.sh` manually (`paru -S pipes.sh` on Arch) or remove `"pipes"` from `components.enabled` in `config.toml`.
- **CAVA audio backend:** Automatically selects `pipewire` → `pulse` → `alsa` based on active runtime sockets in `$XDG_RUNTIME_DIR`.

## 5. Logs & Crash Recovery

- Daemon logs: `$XDG_STATE_HOME/material-showcase/logs/daemon.log`
- Runtime state: `$XDG_RUNTIME_DIR/material-showcase/default/`
- If the daemon is externally killed (`SIGKILL`) while hidden in power-save mode, running `material-showcase stop` or `material-showcase restart` clears stale `powersave` flags, sockets, and resets normal `SCHED_OTHER` scheduling immediately.
