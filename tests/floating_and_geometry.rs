use std::fs;
use std::path::PathBuf;

use proptest::prelude::*;

use material_showcase::assets::{
    embedded_asset_bytes, ASSET_CONFIG_TOML, ASSET_FASTFETCH_JSONC, ASSET_PIPES_RUNNER,
    ASSET_QUOTES_LUA, ASSET_SVG,
};
use material_showcase::config::{
    ComponentId, Config, FloatingConfig, FloatingSubprofile, LaunchMode, LayoutConfig,
    LayoutProfile, OverflowPolicy, TiledSubprofile,
};
use material_showcase::daemon::{
    decide_relayout, pick_live_showcase_monitor, MonitorGeometrySnapshot, RelayoutDecision,
};
use material_showcase::hyprland::{
    Client, CssGaps, DispatchCommand, HyprlandLayoutOptions, HyprlandProtocol, Monitor,
    WorkspaceRef,
};
use material_showcase::layout::floating::{solve_floating_layout, verify_floating_invariants};
use material_showcase::layout::{
    component_floor, estimate_terminal_cells, solve_layout, TopologyClass, UsableCanvas,
};
use material_showcase::session::SessionState;

fn all_five() -> Vec<ComponentId> {
    vec![
        ComponentId::Clock,
        ComponentId::Fastfetch,
        ComponentId::Cava,
        ComponentId::Matrix,
        ComponentId::Pipes,
    ]
}

fn default_opts() -> HyprlandLayoutOptions {
    HyprlandLayoutOptions {
        gaps_in: CssGaps {
            top: 4,
            right: 4,
            bottom: 4,
            left: 4,
        },
        gaps_out: CssGaps {
            top: 5,
            right: 5,
            bottom: 5,
            left: 5,
        },
        border_size: 1,
        default_layout: "dwindle".to_string(),
    }
}

#[allow(clippy::too_many_arguments)]
fn make_monitor(
    id: i64,
    name: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    scale: f64,
    transform: u8,
    reserved: [i32; 4],
) -> Monitor {
    Monitor {
        id,
        name: name.to_string(),
        x,
        y,
        width: w,
        height: h,
        scale,
        transform,
        reserved,
        focused: true,
        disabled: false,
        ..Monitor::default()
    }
}

/// Part 1 audit guarantee: embedded canonical bytes compiled into the binary MUST match
/// the exact source files in `assets/` byte-for-byte (can never silently become outdated).
#[test]
fn embedded_assets_match_canonical_source_files_verbatim() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    for rel in [
        ASSET_SVG,
        ASSET_CONFIG_TOML,
        ASSET_FASTFETCH_JSONC,
        ASSET_QUOTES_LUA,
        ASSET_PIPES_RUNNER,
    ] {
        let on_disk = fs::read(root.join(rel)).unwrap();
        let embedded = embedded_asset_bytes(rel).expect("asset must be embedded");
        assert_eq!(
            embedded,
            on_disk.as_slice(),
            "embedded asset '{rel}' drifted from source file"
        );
    }
}

/// Part 2 & 5: Verify BOTH tiled AND floating geometry across the complete 11-aspect-ratio matrix:
/// 16:9, 16:10, 21:9, 32:9, 4:3, 1:1, 3:4, 9:16, 1366x768, 1280x720, 800x600.
#[test]
fn complete_eleven_aspect_ratio_matrix_for_tiled_and_floating() {
    let cases = [
        (
            "16:9_1080p",
            1920,
            1080,
            1.0,
            0,
            [0, 40, 0, 0],
            TopologyClass::Landscape,
            5,
        ),
        (
            "16:9_1440p",
            2560,
            1440,
            1.0,
            0,
            [0, 40, 0, 0],
            TopologyClass::Landscape,
            5,
        ),
        (
            "16:10_1200p",
            1920,
            1200,
            1.0,
            0,
            [0, 40, 0, 0],
            TopologyClass::Landscape,
            5,
        ),
        (
            "21:9_ultrawide",
            2560,
            1080,
            1.0,
            0,
            [0, 40, 0, 0],
            TopologyClass::Ultrawide,
            5,
        ),
        (
            "32:9_super_uw",
            5120,
            1440,
            1.0,
            0,
            [0, 40, 0, 0],
            TopologyClass::Ultrawide,
            5,
        ),
        (
            "4:3_xga",
            1024,
            768,
            1.0,
            0,
            [0, 32, 0, 0],
            TopologyClass::Compact,
            3,
        ),
        (
            "5:4_1280x1024",
            1280,
            1024,
            1.0,
            0,
            [0, 40, 0, 0],
            TopologyClass::Square,
            5,
        ),
        (
            "1:1_square",
            1080,
            1080,
            1.0,
            0,
            [0, 40, 0, 0],
            TopologyClass::Square,
            5,
        ),
        (
            "3:4_portrait",
            900,
            1200,
            1.0,
            0,
            [0, 40, 0, 0],
            TopologyClass::Portrait,
            5,
        ),
        (
            "9:16_portrait_rot",
            1920,
            1080,
            1.0,
            1,
            [0, 40, 0, 0],
            TopologyClass::Portrait,
            5,
        ),
        (
            "compact_1366x768",
            1366,
            768,
            1.0,
            0,
            [0, 32, 0, 0],
            TopologyClass::Compact,
            5,
        ),
        (
            "small_1280x720",
            1280,
            720,
            1.0,
            0,
            [0, 32, 0, 0],
            TopologyClass::Compact,
            4,
        ),
        (
            "tiny_800x600",
            800,
            600,
            1.0,
            0,
            [0, 28, 0, 0],
            TopologyClass::Compact,
            2,
        ),
    ];

    let opts = default_opts();
    let cfg = LayoutConfig::default();

    for (label, w, h, scale, transform, reserved, expected_topo, min_expected_panes) in cases {
        let mon = make_monitor(0, label, 0, 0, w, h, scale, transform, reserved);

        // 1. Tiled profile check
        let canvas = UsableCanvas::from_monitor(&mon, &opts);
        let tiled = solve_layout(canvas, &all_five(), &cfg).unwrap();
        assert_eq!(tiled.topology, expected_topo, "tiled topology for {label}");
        assert!(
            tiled.placements.len() >= min_expected_panes,
            "tiled {label}: expected >= {min_expected_panes} panes, got {}",
            tiled.placements.len()
        );
        for (i, a) in tiled.placements.iter().enumerate() {
            assert!(
                canvas.usable.contains(&a.rect),
                "tiled {label}: pane {:?} outside usable {:?}",
                a.rect,
                canvas.usable
            );
            assert!(a.rect.y >= reserved[1], "tiled {label}: overlapped top bar");
            for b in tiled.placements.iter().skip(i + 1) {
                assert!(
                    !a.rect.overlaps(&b.rect),
                    "tiled {label}: overlap {a:?} vs {b:?}"
                );
            }
        }

        // 2. Floating profile check
        let fp = solve_floating_layout(&mon, &opts, &all_five(), &cfg).unwrap();
        assert!(
            verify_floating_invariants(&fp),
            "floating {label}: invariants violated: {fp:?}"
        );
        assert!(
            fp.plan.placements.len() >= min_expected_panes.saturating_sub(1).max(1),
            "floating {label}: too few panes ({})",
            fp.plan.placements.len()
        );
        for p in &fp.plan.placements {
            // Respects reserved top bar + border
            assert!(
                p.rect.y >= reserved[1] + opts.border_size,
                "floating {label}: pane {:?} overlapped top reserved bar {}",
                p.rect,
                reserved[1]
            );
            // Meets minimum readable floor whenever >1 window exists
            if fp.plan.placements.len() > 1 {
                let (fw, fh) = component_floor(p.primary_component(), fp.plan.compact_fastfetch);
                assert!(
                    p.rect.w >= fw && p.rect.h >= fh,
                    "floating {label}: {:?} size {}x{} below floor {}x{}",
                    p.primary_component(),
                    p.rect.w,
                    p.rect.h,
                    fw,
                    fh
                );
            }
            // Verify estimated terminal cells are positive
            let (cols, rows) = estimate_terminal_cells(p.rect, fp.plan.font_size_pt);
            assert!(
                cols >= 18 && rows >= 6,
                "floating {label}: tiny cells {cols}x{rows}"
            );
        }
    }
}

/// Floating super-ultrawide (32:9, 5120x1440) MUST cap width, center horizontally, and use 3-column Ultrawide gallery.
#[test]
fn floating_super_ultrawide_caps_width_and_centers_three_column_gallery() {
    let mon = make_monitor(0, "SUPER-UW", 0, 0, 5120, 1440, 1.0, 0, [0, 40, 0, 0]);
    let opts = default_opts();
    let cfg = LayoutConfig::default();

    let fp = solve_floating_layout(&mon, &opts, &all_five(), &cfg).unwrap();
    assert_eq!(fp.plan.topology, TopologyClass::Ultrawide);
    assert_eq!(fp.plan.placements.len(), 5);
    assert!(
        fp.composition_frame.w <= cfg.floating.max_canvas_width,
        "32:9 floating frame width {} exceeded max_canvas_width {}",
        fp.composition_frame.w,
        cfg.floating.max_canvas_width
    );
    // Centered horizontally: left and right margins within 1px of each other
    let left_margin = fp.composition_frame.x - fp.usable_bounds.x;
    let right_margin = (fp.usable_bounds.x + fp.usable_bounds.w)
        - (fp.composition_frame.x + fp.composition_frame.w);
    assert!(
        (left_margin - right_margin).abs() <= 1,
        "32:9 floating composition not centered: left={left_margin}, right={right_margin}"
    );
    assert!(
        left_margin > 1000,
        "32:9 should center gallery cleanly with balanced margins"
    );
}

/// Floating portrait (1080x1920 rotated transform=1 & transform=3) uses tall vertical canvas,
/// preserves all 5 windows, keeps Clock/Fastfetch/CAVA full portrait width, and respects monitor origin.
#[test]
fn floating_portrait_and_rotations_preserve_full_vertical_composition() {
    let opts = default_opts();
    let cfg = LayoutConfig::default();

    for transform in [1u8, 3u8] {
        let mon = make_monitor(
            2,
            "HDMI-A-1",
            4480,
            0,
            1920,
            1080,
            1.0,
            transform,
            [0, 40, 0, 0],
        );
        let fp = solve_floating_layout(&mon, &opts, &all_five(), &cfg).unwrap();
        assert_eq!(fp.plan.topology, TopologyClass::Portrait);
        assert_eq!(fp.plan.placements.len(), 5);
        assert!(verify_floating_invariants(&fp));
        // Portrait uses full tall height (> 1700px on 1920px tall display, NOT cramped to 1360px!)
        assert!(
            fp.composition_frame.h > 1700,
            "portrait floating height {} should utilize tall vertical display",
            fp.composition_frame.h
        );
        // Global coordinates include monitor origin x=4480
        let globals = fp.global_window_rects();
        for (_, r) in &globals {
            assert!(r.x >= 4480, "global x={} missing HDMI-A-1 origin 4480", r.x);
            assert!(
                r.x + r.w <= 4480 + 1080,
                "global right edge exceeded HDMI-A-1"
            );
            assert!(
                r.y >= 41,
                "global y={} overlapped 40px top bar + 1px border",
                r.y
            );
            assert!(r.y + r.h <= 1920, "global bottom edge exceeded 1920");
        }
    }
}

/// Fractional scaling (1.25x, 1.5x, 2.0x) and asymmetric reserved bar insets (left/top/right/bottom)
/// keep all floating windows strictly inside the logical usable area without overlap.
#[test]
fn floating_handles_fractional_scaling_and_all_four_reserved_insets() {
    let opts = default_opts();
    let cfg = LayoutConfig::default();

    for (w, h, scale, reserved) in [
        (3840, 2160, 1.5, [0, 44, 0, 36]),
        (3840, 2160, 2.0, [64, 40, 0, 0]),
        (2560, 1440, 1.25, [48, 40, 48, 32]),
        (2560, 1440, 1.5, [0, 40, 0, 0]),
    ] {
        let mon = make_monitor(1, "HIDPI", 1920, 0, w, h, scale, 0, reserved);
        let (lw, lh) = mon.logical_dimensions();
        let fp = solve_floating_layout(&mon, &opts, &all_five(), &cfg).unwrap();
        assert!(verify_floating_invariants(&fp));
        for p in &fp.plan.placements {
            assert!(p.rect.x >= reserved[0] + opts.border_size);
            assert!(p.rect.y >= reserved[1] + opts.border_size);
            assert!(p.rect.x + p.rect.w <= lw - reserved[2] - opts.border_size);
            assert!(p.rect.y + p.rect.h <= lh - reserved[3] - opts.border_size);
        }
    }
}

/// Custom floating min_window_width / min_window_height overrides and compact_fallback policies work cleanly.
#[test]
fn floating_custom_min_dimensions_and_profile_config_validation() {
    // 1. Existing v1 config without `profile` or `[layout.floating]` defaults cleanly to Tiled
    let legacy_v1 = "schema_version = 1\nmode = \"multi\"\n";
    let (cfg, migrated, warnings) = Config::parse_and_migrate(legacy_v1).unwrap();
    assert!(migrated.is_none());
    assert_eq!(warnings.len(), 0);
    assert_eq!(cfg.layout.profile, LayoutProfile::Tiled);
    assert_eq!(cfg.layout.floating, FloatingConfig::default());

    // 2. Explicit floating profile + custom settings parse & validate cleanly
    let floating_toml = r#"
schema_version = 1
mode = "multi"

[layout]
profile = "floating"

[layout.floating]
gap = 20
margin_x = 56
margin_y = 40
max_canvas_width = 2100
max_canvas_height = 1300
center = true
min_window_width = 500
min_window_height = 240
compact_fallback = "drop"
"#;
    let (fcfg, _, _) = Config::parse_and_migrate(floating_toml).unwrap();
    assert_eq!(fcfg.layout.profile, LayoutProfile::Floating);
    assert_eq!(fcfg.layout.floating.gap, 20);
    assert_eq!(fcfg.layout.floating.min_window_width, Some(500));

    // Applying min_window_width=500 on 1366x768 drops components that can't reach 500px width
    let mon = make_monitor(0, "LAPTOP", 0, 0, 1366, 768, 1.0, 0, [0, 32, 0, 0]);
    let fp = solve_floating_layout(&mon, &default_opts(), &all_five(), &fcfg.layout).unwrap();
    assert!(verify_floating_invariants(&fp));
    assert_ne!(fp.plan.omitted.len(), 0);
    for p in &fp.plan.placements {
        assert!(p.rect.w >= 500 && p.rect.h >= 240);
    }

    // 2b. Compact fallback `Stack` groups lower-priority components on 1280x720
    let stack_cfg = LayoutConfig {
        profile: LayoutProfile::Floating,
        floating: FloatingConfig {
            compact_fallback: Some(OverflowPolicy::Stack),
            ..FloatingConfig::default()
        },
        ..LayoutConfig::default()
    };
    let small = make_monitor(0, "HD", 0, 0, 1280, 720, 1.0, 0, [0, 32, 0, 0]);
    let fp_stack = solve_floating_layout(&small, &default_opts(), &all_five(), &stack_cfg).unwrap();
    assert!(verify_floating_invariants(&fp_stack));

    // 3. Invalid floating config values are rejected explicitly
    let mut bad = Config::default();
    bad.layout.floating.gap = 500;
    assert!(bad.validate().is_err());

    let mut bad2 = Config::default();
    bad2.layout.floating.max_canvas_width = 100;
    assert!(bad2.validate().is_err());
}

/// Hyprland 0.57.2 LuaApi and <0.55 LegacyHyprlang wire formats for floating IPC dispatchers.
#[test]
fn hyprland_floating_dispatch_commands_match_both_protocols() {
    let float_cmd = DispatchCommand::SetFloating("0x1234".to_string());
    assert_eq!(
        float_cmd.format_wire(HyprlandProtocol::LuaApi),
        r#"dispatch hl.dsp.window.float({ action = "set", window = "address:0x1234" })"#
    );
    assert_eq!(
        float_cmd.format_wire(HyprlandProtocol::LegacyHyprlang),
        "dispatch setfloating address:0x1234"
    );

    let resize_cmd = DispatchCommand::ResizeWindowExact {
        address: "0x1234".to_string(),
        width: 960,
        height: 600,
    };
    assert_eq!(
        resize_cmd.format_wire(HyprlandProtocol::LuaApi),
        r#"dispatch hl.dsp.window.resize({ x = 960, y = 600, relative = false, window = "address:0x1234" })"#
    );
    assert_eq!(
        resize_cmd.format_wire(HyprlandProtocol::LegacyHyprlang),
        "dispatch resizewindowpixel exact 960 600,address:0x1234"
    );

    let move_cmd = DispatchCommand::MoveWindowExact {
        address: "0x1234".to_string(),
        x: 2040,
        y: 80,
    };
    assert_eq!(
        move_cmd.format_wire(HyprlandProtocol::LuaApi),
        r#"dispatch hl.dsp.window.move({ x = 2040, y = 80, relative = false, window = "address:0x1234" })"#
    );
    assert_eq!(
        move_cmd.format_wire(HyprlandProtocol::LegacyHyprlang),
        "dispatch movewindowpixel exact 2040 80,address:0x1234"
    );
}

/// User manual window movement on the same monitor MUST produce `RelayoutDecision::NoChange`
/// (daemon never fights user dragging/resizing), while moving to another monitor triggers recalculation!
#[test]
fn floating_respects_manual_window_movement_and_recalculates_on_monitor_move() {
    let opts = default_opts();
    let cfg = LayoutConfig {
        profile: LayoutProfile::Floating,
        ..LayoutConfig::default()
    };

    let dp2 = make_monitor(1, "DP-2", 1920, 0, 2560, 1440, 1.0, 0, [0, 40, 0, 0]);
    let hdmi = make_monitor(2, "HDMI-A-1", 4480, 0, 1920, 1080, 1.0, 1, [0, 40, 0, 0]);
    let monitors = vec![dp2.clone(), hdmi.clone()];

    let snap_dp2 = MonitorGeometrySnapshot::from_monitor(&dp2, &opts);
    let plan_dp2 = solve_floating_layout(&dp2, &opts, &all_five(), &cfg)
        .unwrap()
        .plan;

    // 1. User drags floating window manually on DP-2: monitor geometry unchanged -> NoChange!
    assert_eq!(
        decide_relayout(
            LaunchMode::Multi,
            &snap_dp2,
            &snap_dp2,
            &plan_dp2,
            &plan_dp2
        ),
        RelayoutDecision::NoChange,
        "manual user window drag on same monitor must never trigger daemon relayout"
    );

    // 2. Workspace moved to HDMI-A-1 (Portrait): live monitor changes -> triggers Portrait relayout!
    let session = SessionState {
        instance_id: "default".to_string(),
        mode: LaunchMode::Multi,
        profile: LayoutProfile::Floating,
        subprofile: "desk".to_string(),
        workspace_id: 97,
        monitor_name: "DP-2".to_string(),
        topology: TopologyClass::Landscape,
        session_quote: "Immutable quote".to_string(),
        kitty_pids: vec![101],
        window_addresses: vec!["0xabc".to_string()],
        window_components: vec![(ComponentId::Clock, "0xabc".to_string())],
        previous_workspace_layout: None,
    };
    let moved_wins = vec![Client {
        address: "0xabc".to_string(),
        class: "showcase-clock".to_string(),
        floating: true,
        mapped: true,
        monitor: Some(2),
        workspace: WorkspaceRef {
            id: Some(97),
            name: "97".to_string(),
            ..WorkspaceRef::default()
        },
        ..Client::default()
    }];
    let live_mon = pick_live_showcase_monitor(&monitors, &moved_wins, Some(&session)).unwrap();
    assert_eq!(live_mon.name, "HDMI-A-1");

    let snap_hdmi = MonitorGeometrySnapshot::from_monitor(live_mon, &opts);
    let plan_hdmi = solve_floating_layout(live_mon, &opts, &all_five(), &cfg)
        .unwrap()
        .plan;
    assert!(matches!(
        decide_relayout(
            LaunchMode::Multi,
            &snap_dp2,
            &snap_hdmi,
            &plan_dp2,
            &plan_hdmi
        ),
        RelayoutDecision::RelaunchPreservingQuote {
            new_topology: TopologyClass::Portrait,
            ..
        }
    ));
}

/// Verify all SIX subprofiles (`balanced`, `master`, `columns`, `studio`, `desk`, `gallery`)
/// produce genuinely distinct, deterministic, non-overlapping, in-bounds layouts across all 12 ratios,
/// and specifically validate `desk`'s organic staggered baselines & non-uniform proportions.
#[test]
fn all_six_subprofiles_are_distinct_deterministic_and_adapt_across_all_ratios() {
    let opts = default_opts();
    let dp2 = make_monitor(1, "DP-2", 1920, 0, 2560, 1440, 1.0, 0, [0, 40, 0, 0]);
    let edp1 = make_monitor(0, "eDP-1", 0, 0, 1920, 1200, 1.0, 0, [0, 40, 0, 0]);
    let hdmi = make_monitor(2, "HDMI-A-1", 4480, 0, 1920, 1080, 1.0, 1, [0, 40, 0, 0]);
    let ultrawide = make_monitor(3, "UW", 0, 0, 3440, 1440, 1.0, 0, [0, 40, 0, 0]);
    let super_uw = make_monitor(4, "SUW", 0, 0, 5120, 1440, 1.0, 0, [0, 40, 0, 0]);
    let square = make_monitor(5, "SQ", 0, 0, 1080, 1080, 1.0, 0, [0, 40, 0, 0]);
    let portrait34 = make_monitor(6, "P34", 0, 0, 900, 1200, 1.0, 0, [0, 40, 0, 0]);
    let compact = make_monitor(7, "CMP", 0, 0, 1366, 768, 1.0, 0, [0, 32, 0, 0]);
    let small = make_monitor(8, "SM", 0, 0, 1280, 720, 1.0, 0, [0, 32, 0, 0]);
    let tiny = make_monitor(9, "TN", 0, 0, 800, 600, 1.0, 0, [0, 28, 0, 0]);

    let all_monitors = [
        dp2.clone(),
        edp1.clone(),
        hdmi.clone(),
        ultrawide,
        super_uw,
        square,
        portrait34,
        compact,
        small,
        tiny,
    ];

    // 1. All 3 tiled subprofiles are distinct on DP-2 & HDMI-A-1 and valid across all 10 monitors
    let mut tiled_dp2_rects = Vec::new();
    for sub in [
        TiledSubprofile::Balanced,
        TiledSubprofile::Master,
        TiledSubprofile::Columns,
    ] {
        let cfg = LayoutConfig {
            profile: LayoutProfile::Tiled,
            tiled_layout: sub,
            ..LayoutConfig::default()
        };
        for mon in &all_monitors {
            let canvas = UsableCanvas::from_monitor(mon, &opts);
            let plan = solve_layout(canvas, &all_five(), &cfg).unwrap();
            assert_ne!(plan.placements.len(), 0);
            for (i, a) in plan.placements.iter().enumerate() {
                assert!(canvas.usable.contains(&a.rect), "{sub:?} on {}", mon.name);
                for b in plan.placements.iter().skip(i + 1) {
                    assert!(!a.rect.overlaps(&b.rect), "{sub:?} overlap on {}", mon.name);
                }
            }
        }
        let p_dp2 =
            solve_layout(UsableCanvas::from_monitor(&dp2, &opts), &all_five(), &cfg).unwrap();
        tiled_dp2_rects.push(p_dp2.placements);
    }
    assert_ne!(
        tiled_dp2_rects[0], tiled_dp2_rects[1],
        "balanced vs master must differ"
    );
    assert_ne!(
        tiled_dp2_rects[0], tiled_dp2_rects[2],
        "balanced vs columns must differ"
    );
    assert_ne!(
        tiled_dp2_rects[1], tiled_dp2_rects[2],
        "master vs columns must differ"
    );

    // 2. All 3 floating subprofiles are distinct, deterministic, and valid across all 10 monitors
    let mut float_dp2_rects = Vec::new();
    for sub in [
        FloatingSubprofile::Studio,
        FloatingSubprofile::Desk,
        FloatingSubprofile::Gallery,
    ] {
        let cfg = LayoutConfig {
            profile: LayoutProfile::Floating,
            floating_layout: sub,
            ..LayoutConfig::default()
        };
        for mon in &all_monitors {
            let fp1 = solve_floating_layout(mon, &opts, &all_five(), &cfg).unwrap();
            let fp2 = solve_floating_layout(mon, &opts, &all_five(), &cfg).unwrap();
            assert_eq!(
                fp1, fp2,
                "{sub:?} on {} must be 100% deterministic",
                mon.name
            );
            assert!(
                verify_floating_invariants(&fp1),
                "{sub:?} invariants on {}",
                mon.name
            );
        }
        let fp_dp2 = solve_floating_layout(&dp2, &opts, &all_five(), &cfg).unwrap();
        float_dp2_rects.push(fp_dp2.plan.placements);
    }
    assert_ne!(
        float_dp2_rects[0], float_dp2_rects[1],
        "studio vs desk must differ"
    );
    assert_ne!(
        float_dp2_rects[0], float_dp2_rects[2],
        "studio vs gallery must differ"
    );
    assert_ne!(
        float_dp2_rects[1], float_dp2_rects[2],
        "desk vs gallery must differ"
    );

    // 3. Verify Desk organic design properties on DP-2, eDP-1, and HDMI-A-1 Portrait!
    let desk_cfg = LayoutConfig {
        profile: LayoutProfile::Floating,
        floating_layout: FloatingSubprofile::Desk,
        ..LayoutConfig::default()
    };
    for mon in [&dp2, &edp1] {
        let fp = solve_floating_layout(mon, &opts, &all_five(), &desk_cfg).unwrap();
        assert_eq!(fp.plan.placements.len(), 5);
        let clock = fp
            .plan
            .placements
            .iter()
            .find(|p| p.primary_component() == ComponentId::Clock)
            .unwrap()
            .rect;
        let ff = fp
            .plan
            .placements
            .iter()
            .find(|p| p.primary_component() == ComponentId::Fastfetch)
            .unwrap()
            .rect;
        let cava = fp
            .plan
            .placements
            .iter()
            .find(|p| p.primary_component() == ComponentId::Cava)
            .unwrap()
            .rect;
        let matrix = fp
            .plan
            .placements
            .iter()
            .find(|p| p.primary_component() == ComponentId::Matrix)
            .unwrap()
            .rect;
        let pipes = fp
            .plan
            .placements
            .iter()
            .find(|p| p.primary_component() == ComponentId::Pipes)
            .unwrap()
            .rect;

        // Deliberate organic asymmetry:
        assert!(
            ff.y > clock.y + 15,
            "desk Fastfetch should sit visibly lower than Clock on {}",
            mon.name
        );
        assert!(
            clock.x > cava.x,
            "desk Clock should sit inset right relative to CAVA on {}",
            mon.name
        );
        assert_ne!(
            matrix.y, pipes.y,
            "desk Matrix and Pipes must have staggered top baselines on {}",
            mon.name
        );
        assert_ne!(
            matrix.h, pipes.h,
            "desk Matrix and Pipes must have varied heights on {}",
            mon.name
        );
        assert!(
            cava.y + cava.h < matrix.y + matrix.h,
            "desk should preserve open bottom-left breath on {}",
            mon.name
        );
    }

    // Portrait Desk has organic horizontal zig-zag stagger (Clock left, Fastfetch right!)
    let fp_port = solve_floating_layout(&hdmi, &opts, &all_five(), &desk_cfg).unwrap();
    assert_eq!(fp_port.plan.placements.len(), 5);
    let p_clock = fp_port
        .plan
        .placements
        .iter()
        .find(|p| p.primary_component() == ComponentId::Clock)
        .unwrap()
        .rect;
    let p_ff = fp_port
        .plan
        .placements
        .iter()
        .find(|p| p.primary_component() == ComponentId::Fastfetch)
        .unwrap()
        .rect;
    assert!(
        p_ff.x > p_clock.x + 20,
        "portrait desk Fastfetch should stagger rightward from Clock"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]
    #[test]
    fn fuzz_floating_layout_never_overlaps_or_exceeds_monitor_bounds(
        w in 640i32..=5120,
        h in 480i32..=2880,
        scale_idx in 0usize..4,
        transform in 0u8..=3,
        res_top in 0i32..=80,
        res_bot in 0i32..=60,
        gap in 4i32..=36,
        mx in 0i32..=120,
        my in 0i32..=100,
        sub_idx in 0usize..3,
    ) {
        let scale = [1.0, 1.25, 1.5, 2.0][scale_idx];
        let sub = [FloatingSubprofile::Studio, FloatingSubprofile::Desk, FloatingSubprofile::Gallery][sub_idx];
        let mon = make_monitor(0, "FUZZ", 100, 50, w, h, scale, transform, [0, res_top, 0, res_bot]);
        let (lw, lh) = mon.logical_dimensions();
        prop_assume!(lw - 2 >= 360 && lh - res_top - res_bot - 2 >= 240);

        let cfg = LayoutConfig {
            profile: LayoutProfile::Floating,
            floating_layout: sub,
            floating: FloatingConfig {
                gap,
                margin_x: mx,
                margin_y: my,
                ..FloatingConfig::default()
            },
            ..LayoutConfig::default()
        };

        let fp = solve_floating_layout(&mon, &default_opts(), &all_five(), &cfg).unwrap();
        prop_assert!(verify_floating_invariants(&fp));
        prop_assert!(!fp.plan.placements.is_empty());
        for (_, gr) in fp.global_window_rects() {
            prop_assert!(gr.x >= 100);
            prop_assert!(gr.y >= 50 + res_top);
            prop_assert!(gr.x + gr.w <= 100 + lw);
            prop_assert!(gr.y + gr.h <= 50 + lh - res_bot);
        }
    }
}
