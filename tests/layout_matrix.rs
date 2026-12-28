use proptest::prelude::*;

use material_showcase::config::{ComponentId, LayoutConfig, OverflowPolicy};
use material_showcase::hyprland::{CssGaps, HyprlandLayoutOptions, Monitor};
use material_showcase::layout::kitty_session::{
    render_kitty_session, to_dwindle_steps, SplitCommandSpec,
};
use material_showcase::layout::{
    component_floor, component_min_cells, estimate_terminal_cells, solve_layout, LayoutPlan,
    TopologyClass, UsableCanvas,
};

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

fn make_monitor(width: i32, height: i32, scale: f64, transform: u8, reserved_top: i32) -> Monitor {
    Monitor {
        id: 0,
        name: "TEST-1".to_string(),
        width,
        height,
        scale,
        transform,
        reserved: [0, reserved_top, 0, 0],
        focused: true,
        ..Monitor::default()
    }
}

fn all_five() -> Vec<ComponentId> {
    vec![
        ComponentId::Clock,
        ComponentId::Fastfetch,
        ComponentId::Cava,
        ComponentId::Matrix,
        ComponentId::Pipes,
    ]
}

fn assert_plan_invariants(plan: &LayoutPlan) {
    assert_ne!(plan.placements.len(), 0);

    // 1. Every placement is strictly inside usable canvas with positive dimensions.
    for p in &plan.placements {
        assert!(p.rect.w > 0 && p.rect.h > 0, "empty rect: {p:?}");
        assert!(
            plan.canvas.usable.contains(&p.rect),
            "rect {:?} escapes canvas {:?}",
            p.rect,
            plan.canvas.usable
        );
    }

    // 2. Zero overlaps between any two placements.
    for i in 0..plan.placements.len() {
        for j in (i + 1)..plan.placements.len() {
            assert!(
                !plan.placements[i].rect.overlaps(&plan.placements[j].rect),
                "overlap between {:?} and {:?}",
                plan.placements[i],
                plan.placements[j]
            );
        }
    }

    // 3. When >1 pane is active, every active pane meets its pixel floor AND usable terminal cell dimensions.
    if plan.placements.len() > 1 {
        let compact = plan.font_size_pt < 10.0;
        for p in &plan.placements {
            let (cols, rows) = estimate_terminal_cells(p.rect, plan.font_size_pt);
            for &c in &p.components {
                let (mw, mh) = component_floor(c, compact);
                let (min_cols, min_rows) = component_min_cells(c, compact);
                assert!(
                    p.rect.w + 2 >= mw && p.rect.h + 2 >= mh,
                    "component {c:?} got {}x{} < floor {mw}x{mh} (topology={:?}, canvas={:?})",
                    p.rect.w,
                    p.rect.h,
                    plan.topology,
                    plan.canvas.usable
                );
                assert!(
                    cols + 2 >= min_cols && rows + 1 >= min_rows,
                    "component {c:?} got {cols}x{rows} cells < min {min_cols}x{min_rows} (rect={:?}, font={}pt, topology={:?})",
                    p.rect,
                    plan.font_size_pt,
                    plan.topology
                );
            }
        }
    }
}

#[test]
fn verifies_complete_nine_resolution_matrix() {
    let opts = default_opts();
    let cfg = LayoutConfig::default();

    // 1. 1920x1080 (16:9 Landscape)
    let p1080 = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(1920, 1080, 1.0, 0, 40), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p1080.topology, TopologyClass::Landscape);
    assert_eq!(p1080.placements.len(), 5);
    assert_eq!(p1080.omitted, Vec::<ComponentId>::new());
    assert_plan_invariants(&p1080);

    // 2. 1920x1200 (16:10 Landscape — exact verified host geometry!)
    let p1200 = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(1920, 1200, 1.0, 0, 40), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p1200.topology, TopologyClass::Landscape);
    assert_eq!(p1200.placements.len(), 5);
    let clock = p1200
        .placements
        .iter()
        .find(|p| p.primary_component() == ComponentId::Clock)
        .unwrap();
    assert_eq!(clock.rect.x, 6);
    assert_eq!(clock.rect.y, 46);
    assert!((clock.rect.w - 987).abs() <= 1);
    assert!((clock.rect.h - 615).abs() <= 1);
    assert_plan_invariants(&p1200);

    // 3. 1080x1920 (Portrait 9:16)
    let p_port = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(1080, 1920, 1.0, 0, 40), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p_port.topology, TopologyClass::Portrait);
    assert_eq!(p_port.placements.len(), 5);
    let port_clock = p_port
        .placements
        .iter()
        .find(|p| p.primary_component() == ComponentId::Clock)
        .unwrap();
    assert_eq!(port_clock.rect.w, p_port.canvas.usable.w);
    assert_plan_invariants(&p_port);

    // 3b. Rotated landscape monitor (1920x1080 with transform=1 -> 1080x1920 portrait!)
    let p_rot = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(1920, 1080, 1.0, 1, 40), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p_rot.topology, TopologyClass::Portrait);
    assert_eq!(p_rot.canvas.logical_w, 1080);
    assert_eq!(p_rot.canvas.logical_h, 1920);
    assert_plan_invariants(&p_rot);

    // 4. 2560x1080 (21:9 Ultrawide)
    let p_uw1 = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(2560, 1080, 1.0, 0, 40), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p_uw1.topology, TopologyClass::Ultrawide);
    assert_eq!(p_uw1.placements.len(), 5);
    assert_plan_invariants(&p_uw1);

    // 5. 3440x1440 (21:9 QHD Ultrawide)
    let p_uw2 = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(3440, 1440, 1.0, 0, 40), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p_uw2.topology, TopologyClass::Ultrawide);
    assert_eq!(p_uw2.placements.len(), 5);
    assert_plan_invariants(&p_uw2);

    // 6. 1366x768 (Compact laptop)
    let p_compact = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(1366, 768, 1.0, 0, 36), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p_compact.topology, TopologyClass::Compact);
    assert_eq!(p_compact.placements.len(), 5);
    assert!(p_compact.compact_fastfetch);
    assert_plan_invariants(&p_compact);

    // 7. 1280x1024 (Unusual 5:4 Square — Fastfetch must get >= 470px height!)
    let p_sq = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(1280, 1024, 1.0, 0, 40), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p_sq.topology, TopologyClass::Square);
    assert_eq!(p_sq.placements.len(), 5);
    let sq_ff = p_sq
        .placements
        .iter()
        .find(|p| p.primary_component() == ComponentId::Fastfetch)
        .unwrap();
    assert!(
        sq_ff.rect.h >= 470,
        "Square Fastfetch height clipped: {}",
        sq_ff.rect.h
    );
    assert_plan_invariants(&p_sq);

    // 8. 800x600 (Small display — retains 4 panes [Clock, Fastfetch, Cava, Matrix] with zero overlap!)
    let p_tiny = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(800, 600, 1.0, 0, 32), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p_tiny.placements.len(), 4);
    for comp in [
        ComponentId::Clock,
        ComponentId::Fastfetch,
        ComponentId::Cava,
        ComponentId::Matrix,
    ] {
        assert!(p_tiny
            .placements
            .iter()
            .any(|p| p.primary_component() == comp));
    }
    assert_eq!(p_tiny.omitted, vec![ComponentId::Pipes]);
    assert_plan_invariants(&p_tiny);

    // 8b. 640x480 (Ultra-tiny display — gracefully degrades to hero Clock only)
    let p_vga = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(640, 480, 1.0, 0, 32), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p_vga.placements.len(), 1);
    assert_eq!(p_vga.placements[0].primary_component(), ComponentId::Clock);
    assert_plan_invariants(&p_vga);

    // 8c. 1280x720 and 1024x768 (Compact laptops / 4:3 — all 5 panes fit with zero overlap)
    for (w, h) in [(1280, 720), (1024, 768)] {
        let p = solve_layout(
            UsableCanvas::from_monitor(&make_monitor(w, h, 1.0, 0, 32), &opts),
            &all_five(),
            &cfg,
        )
        .unwrap();
        assert_eq!(p.placements.len(), 5, "{w}x{h} should fit all 5 panes");
        assert_plan_invariants(&p);
    }

    // 8d. 180° and 270° rotations + fractional scales (1.25x, 1.5x)
    let p_rot180 = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(1920, 1080, 1.0, 2, 40), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p_rot180.topology, TopologyClass::Landscape);
    assert_plan_invariants(&p_rot180);

    let p_rot270 = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(1920, 1080, 1.0, 3, 40), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p_rot270.topology, TopologyClass::Portrait);
    assert_plan_invariants(&p_rot270);

    for scale in [1.25, 1.5] {
        let p_frac = solve_layout(
            UsableCanvas::from_monitor(&make_monitor(1920, 1080, scale, 0, 40), &opts),
            &all_five(),
            &cfg,
        )
        .unwrap();
        assert_eq!(p_frac.placements.len(), 5);
        assert_plan_invariants(&p_frac);
    }

    // 9b. Part 4 adaptive display targets: 2560x1440 (QHD 16:9), 1200x1920 (Portrait 10:16), 800x1280 (Compact Portrait)
    let p_qhd = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(2560, 1440, 1.0, 0, 40), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p_qhd.topology, TopologyClass::Landscape);
    assert_eq!(p_qhd.placements.len(), 5);
    let qhd_ff = p_qhd
        .placements
        .iter()
        .find(|p| p.primary_component() == ComponentId::Fastfetch)
        .unwrap();
    assert!(
        qhd_ff.rect.w >= 1200 && qhd_ff.rect.h >= 700,
        "QHD Fastfetch must have generous room: {:?}",
        qhd_ff.rect
    );
    assert_plan_invariants(&p_qhd);

    for (pw, ph) in [(1080, 1920), (1200, 1920), (800, 1280)] {
        let pp = solve_layout(
            UsableCanvas::from_monitor(&make_monitor(pw, ph, 1.0, 0, 40), &opts),
            &all_five(),
            &cfg,
        )
        .unwrap();
        assert_eq!(pp.topology, TopologyClass::Portrait);
        assert_eq!(
            pp.placements.len(),
            5,
            "portrait {pw}x{ph} should fit all 5 panes"
        );
        // Verify Clock, Fastfetch, and CAVA each span full portrait width (NEVER squeezed into narrow columns!)
        for comp in [
            ComponentId::Clock,
            ComponentId::Fastfetch,
            ComponentId::Cava,
        ] {
            let pane = pp
                .placements
                .iter()
                .find(|p| p.primary_component() == comp)
                .unwrap();
            assert_eq!(
                pane.rect.w, pp.canvas.usable.w,
                "{comp:?} on portrait {pw}x{ph} must span full width, got {:?}",
                pane.rect
            );
        }
        // Matrix & Pipes at bottom must remain wide and readable (never < 350px on 800px+ portrait)
        for comp in [ComponentId::Matrix, ComponentId::Pipes] {
            let pane = pp
                .placements
                .iter()
                .find(|p| p.primary_component() == comp)
                .unwrap();
            assert!(
                pane.rect.w >= 350,
                "{comp:?} on portrait {pw}x{ph} too narrow: {:?}",
                pane.rect
            );
        }
        assert_plan_invariants(&pp);
    }

    // 9. 3840x2160 @ 2.0x HiDPI (resolves to 1920x1080 logical landscape)
    let p_hidpi = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(3840, 2160, 2.0, 0, 40), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(p_hidpi.canvas.logical_w, 1920);
    assert_eq!(p_hidpi.canvas.logical_h, 1080);
    assert_eq!(p_hidpi.topology, TopologyClass::Landscape);
    assert_eq!(p_hidpi.placements.len(), 5);
    assert_plan_invariants(&p_hidpi);
}

#[test]
fn overflow_stack_policy_groups_lowest_priority_components() {
    let opts = default_opts();
    let cfg = LayoutConfig {
        overflow_policy: OverflowPolicy::Stack,
        ..LayoutConfig::default()
    };

    // 840x660 (Square) cannot fit 5 separate panes vertically (690px > 616px),
    // so OverflowPolicy::Stack cleanly groups Matrix + Pipes into a shared slot!
    let plan = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(840, 660, 1.0, 0, 32), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap();
    assert_eq!(plan.stacked_groups.len(), 1);
    assert_eq!(
        plan.stacked_groups[0],
        vec![ComponentId::Matrix, ComponentId::Pipes]
    );
    assert_eq!(plan.omitted, Vec::<ComponentId>::new());
    assert_plan_invariants(&plan);
}

#[test]
fn rejects_impossibly_tiny_display_explicitly() {
    let opts = default_opts();
    let cfg = LayoutConfig::default();
    let err = solve_layout(
        UsableCanvas::from_monitor(&make_monitor(200, 150, 1.0, 0, 0), &opts),
        &all_five(),
        &cfg,
    )
    .unwrap_err();
    assert!(err.to_string().contains("minimum supported"));
}

#[test]
fn generates_consistent_dwindle_and_kitty_single_plans_for_all_topologies() {
    let opts = default_opts();
    let cfg = LayoutConfig::default();

    for (w, h) in [(1920, 1200), (1080, 1920), (3440, 1440), (1280, 1024)] {
        let plan = solve_layout(
            UsableCanvas::from_monitor(&make_monitor(w, h, 1.0, 0, 40), &opts),
            &all_five(),
            &cfg,
        )
        .unwrap();

        let dwindle = to_dwindle_steps(&plan.tree);
        assert_eq!(dwindle.len(), 5, "expected 5 dwindle steps for {w}x{h}");

        let session = render_kitty_session(&plan.tree, "/tmp/showcase", |c| {
            let (var_name, title) = match c {
                ComponentId::Clock => ("clock", "Clock"),
                ComponentId::Fastfetch => ("fastfetch", "Fastfetch"),
                ComponentId::Cava => ("cava", "CAVA"),
                ComponentId::Matrix => ("matrix", "Matrix"),
                ComponentId::Pipes => ("pipes", "Pipes"),
            };
            SplitCommandSpec {
                var_name,
                title,
                command_line: format!("echo {var_name}"),
            }
        });
        assert!(session.contains("layout splits"));
        assert!(session.contains("var:pane=clock"));
        assert!(session.contains("echo pipes"));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]
    #[test]
    fn fuzz_responsive_layout_invariants(
        width in 640i32..=7680,
        height in 480i32..=4320,
        scale_tenths in 10u32..=30,
        transform in 0u8..=7,
        reserved_top in 0i32..=64,
        gap_in in 0i32..=12,
        gap_out in 0i32..=16,
        border in 0i32..=4,
        n_comps in 1usize..=5,
        use_stack in any::<bool>(),
    ) {
        let scale = f64::from(scale_tenths) / 10.0;
        let mon = make_monitor(width, height, scale, transform, reserved_top);
        let opts = HyprlandLayoutOptions {
            gaps_in: CssGaps { top: gap_in, right: gap_in, bottom: gap_in, left: gap_in },
            gaps_out: CssGaps { top: gap_out, right: gap_out, bottom: gap_out, left: gap_out },
            border_size: border,
            default_layout: "dwindle".to_string(),
        };
        let canvas = UsableCanvas::from_monitor(&mon, &opts);
        let cfg = LayoutConfig {
            overflow_policy: if use_stack { OverflowPolicy::Stack } else { OverflowPolicy::Drop },
            ..LayoutConfig::default()
        };
        let subset = all_five()[..n_comps].to_vec();

        if canvas.usable.w >= 320 && canvas.usable.h >= 200 {
            let plan = solve_layout(canvas, &subset, &cfg).expect("valid display must produce a plan");
            assert_plan_invariants(&plan);
        } else {
            prop_assert!(solve_layout(canvas, &subset, &cfg).is_err());
        }
    }
}
