# Configuration Reference

User configuration lives at `$XDG_CONFIG_HOME/material-showcase/config.toml` (`~/.config/material-showcase/config.toml`).

Run `material-showcase config show` to print effective settings or `material-showcase config validate` to check syntax and schema version.

## Complete Schema (`schema_version = 1`)

```toml
schema_version = 1
mode = "multi"                          # "multi" (5 independent Kitty windows) | "single" (1 window, native splits)

[components]
enabled = ["clock", "fastfetch", "cava", "matrix", "pipes"]

[layout]
profile = "tiled"                       # "tiled" (default dwindle) | "floating" (adaptive floating)
tiled_layout = "balanced"               # "balanced" (Bento) | "master" (full-height hero) | "columns" (vertical columns)
floating_layout = "studio"              # "studio" (asymmetric grid) | "desk" (organic personal desk) | "gallery" (open exhibition)
overflow_policy = "drop"                # "drop" (omit lowest-priority panes on tiny screens) | "stack" (group)
non_dwindle_policy = "fallback_single"  # "fallback_single" (zero WM mutation) | "workspace_override"
auto_font_scale = true                  # scales 10.5pt -> 9.5pt on compact displays (<1380w or <820h)

# Optional custom Landscape 5-pane split proportions (each 0.15..=0.85; auto-imported from legacy layout.conf):
# [layout.landscape_ratios]
# left_col = 0.52                       # Clock + CAVA column width share
# top_left = 0.54                       # Clock height share in left column
# top_right = 0.54                      # Fastfetch height share in right column
# bottom_right_left = 0.54              # Matrix width share vs Pipes

[layout.floating]
gap = 18                                # inter-window floating gap in logical pixels (0..=120)
margin_x = 48                           # preferred horizontal outer margin (0..=400; tightens on compact screens)
margin_y = 36                           # preferred vertical outer margin (0..=400; tightens on compact screens)
max_canvas_width = 2240                 # max composition width (caps stretching on 21:9 / 32:9 monitors)
max_canvas_height = 1360                # max composition height (swapped with width on portrait monitors)
center = true                           # center the floating composition inside usable monitor bounds
# min_window_width = 240                # optional custom min width floor override (180..=1600)
# min_window_height = 160               # optional custom min height floor override (120..=1200)
# compact_fallback = "drop"             # optional override for layout.overflow_policy in floating mode
# [layout.floating.landscape_ratios]    # optional floating-specific landscape proportions

[theme]
mode = "auto"                           # "auto" | "end4dots" | "standalone"
preset = "tonal-violet"                 # "tonal-violet" | "ocean-teal" | "warm-amber" | "rose-quartz"
opacity = "inherit"                     # "inherit" (reads Kitty config, fallback 0.85) | 0.0..=1.0
icons = "auto"                          # "auto" (Nerd Font detection) | "nerd" | "ascii"

[theme.custom_colors]
# Optional hex overrides in standalone mode:
# background = "#141218"
# foreground = "#E6E0E9"
# primary = "#D0BCFF"
# primary_container = "#4F378B"
# on_primary_container = "#EADDFF"
# secondary = "#CCC2DC"
# tertiary = "#EFB8C8"
# outline_variant = "#49454F"

[power]
enabled = true
cava_active_fps = 60                    # 1..=240
cava_powersave_fps = 2                  # 1..=60 (must be <= cava_active_fps)
use_sched_batch = true                  # reversible Linux SCHED_BATCH <-> SCHED_OTHER

[clock]
format_24h = true

[fastfetch]
refresh_seconds = 30                    # 5..=3600
quotes_file = ""                        # optional custom .lua or .toml quote file
```

## Optional User Overrides

Place any of these optional files in `$XDG_CONFIG_HOME/material-showcase/`:
- `fastfetch.jsonc` — custom Fastfetch configuration (overrides bundled default).
- `quotes.lua` or `quotes.toml` — referenced via `fastfetch.quotes_file`.
- `kitty-extra.conf` — extra Kitty directives appended to the generated runtime `kitty.conf`.

## Schema Migrations

When an older unversioned (`v0`) configuration is loaded during `start`, `material-showcase` automatically saves a timestamped backup in `$XDG_STATE_HOME/material-showcase/backups/` before atomically writing the migrated `schema_version = 1` file.
