use serde::{Deserialize, Serialize};

use crate::config::{
    ComponentId, FloatingConfig, FloatingSubprofile, LandscapeRatios, LayoutConfig, TiledSubprofile,
};
use crate::error::{Result, ShowcaseError};
use crate::hyprland::{HyprlandLayoutOptions, Monitor};
use crate::layout::solver::{component_floor, component_priority, solve_layout};
use crate::layout::{LayoutPlan, PanePlacement, Rect, SplitNode, TopologyClass, UsableCanvas};

/// Complete resolved floating layout plan containing both monitor-local and global
/// compositor coordinates (respecting monitor origin `(x, y)`, scale, transform,
/// reserved bar areas, borders, outer margins, and inter-window gaps).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FloatingPlan {
    pub subprofile: FloatingSubprofile,
    pub monitor_origin_x: i32,
    pub monitor_origin_y: i32,
    pub usable_bounds: Rect,
    pub composition_frame: Rect,
    pub effective_gap: i32,
    pub plan: LayoutPlan,
}

impl FloatingPlan {
    /// Convert a monitor-local placement `Rect` into global compositor coordinates
    /// suitable for Hyprland's `move` dispatcher (`hl.dsp.window.move` / `movewindowpixel exact`).
    #[must_use]
    pub const fn to_global(&self, local: Rect) -> Rect {
        Rect {
            x: self.monitor_origin_x + local.x,
            y: self.monitor_origin_y + local.y,
            w: local.w,
            h: local.h,
        }
    }

    /// Return `(components, global_rect)` for every active floating window in launch order.
    #[must_use]
    pub fn global_window_rects(&self) -> Vec<(Vec<ComponentId>, Rect)> {
        self.plan
            .placements
            .iter()
            .map(|p| (p.components.clone(), self.to_global(p.rect)))
            .collect()
    }
}

/// Solve an adaptive, non-overlapping Material 3 Expressive floating composition for the
/// selected `FloatingSubprofile` (`Studio`, `Desk`, or `Gallery`) across all aspect ratios
/// (16:10, 16:9, 21:9, 32:9, 4:3, 5:4, 1:1, 3:4, 9:16, compact, and small screens).
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
pub fn solve_floating_layout(
    monitor: &Monitor,
    opts: &HyprlandLayoutOptions,
    enabled: &[ComponentId],
    layout_cfg: &LayoutConfig,
) -> Result<FloatingPlan> {
    if enabled.is_empty() {
        return Err(ShowcaseError::Layout(
            "at least one component must be enabled".to_string(),
        ));
    }

    let (logical_w, logical_h) = monitor.logical_dimensions();
    let border = opts.border_size.max(0);

    // Strictly respect monitor reserved bar insets + border thickness so floating windows
    // and their borders NEVER cover panels/bars or clip outside logical screen boundaries.
    let safe_left = monitor.reserved[0].max(0) + border;
    let safe_top = monitor.reserved[1].max(0) + border;
    let safe_right = monitor.reserved[2].max(0) + border;
    let safe_bottom = monitor.reserved[3].max(0) + border;

    let avail_w = (logical_w - safe_left - safe_right).max(0);
    let avail_h = (logical_h - safe_top - safe_bottom).max(0);
    if avail_w < 320 || avail_h < 200 {
        return Err(ShowcaseError::Layout(format!(
            "usable floating monitor area {avail_w}x{avail_h} is below minimum 320x200"
        )));
    }

    let usable_bounds = Rect {
        x: safe_left,
        y: safe_top,
        w: avail_w,
        h: avail_h,
    };

    let subprofile = layout_cfg.floating_layout;
    let fl = &layout_cfg.floating;
    let raw_aspect = avail_w as f32 / avail_h as f32;

    let (eff_margin_x, eff_margin_y, eff_gap) =
        adaptive_floating_spacing(subprofile, avail_w, avail_h, raw_aspect, border, fl);

    let max_frame_w = (avail_w - 2 * eff_margin_x).max(320);
    let max_frame_h = (avail_h - 2 * eff_margin_y).max(200);

    let (frame_w, frame_h) = compute_capped_frame(
        subprofile,
        max_frame_w,
        max_frame_h,
        raw_aspect,
        fl.max_canvas_width,
        fl.max_canvas_height,
    );

    let (frame_x, frame_y) = if fl.center {
        (
            safe_left + (avail_w - frame_w) / 2,
            safe_top + (avail_h - frame_h) / 2,
        )
    } else {
        (safe_left + eff_margin_x, safe_top + eff_margin_y)
    };

    let composition_frame = Rect {
        x: frame_x,
        y: frame_y,
        w: frame_w,
        h: frame_h,
    };

    let frame_aspect = if raw_aspect >= 2.10 && frame_w >= 1680 {
        raw_aspect.min(2.40)
    } else {
        frame_w as f32 / frame_h as f32
    };

    let floating_canvas = UsableCanvas {
        logical_w,
        logical_h,
        usable: composition_frame,
        between_h: eff_gap,
        between_v: eff_gap,
        aspect: frame_aspect,
    };

    // Build effective LayoutConfig for the floating solver (honoring floating overrides).
    let mut eff_cfg = layout_cfg.clone();
    eff_cfg.tiled_layout = TiledSubprofile::Balanced;
    if let Some(fallback) = fl.compact_fallback {
        eff_cfg.overflow_policy = fallback;
    }
    if let Some(ratios) = fl.landscape_ratios {
        eff_cfg.landscape_ratios = Some(ratios);
    } else if subprofile == FloatingSubprofile::Studio {
        // Studio uses a deliberate asymmetric editorial 2x-grid hierarchy (54/46, 57/43, 56/44).
        eff_cfg.landscape_ratios = Some(LandscapeRatios {
            left_col: 0.54,
            top_left: 0.57,
            top_right: 0.56,
            bottom_right_left: 0.54,
        });
    }

    let mut plan = match subprofile {
        FloatingSubprofile::Studio => {
            solve_floating_with_custom_floors(floating_canvas, enabled, &eff_cfg, fl)?
        }
        FloatingSubprofile::Desk => {
            if let Some(desk_plan) =
                try_solve_organic_desk(floating_canvas, enabled, &eff_cfg, fl, eff_gap)
            {
                desk_plan
            } else {
                // Constrained screens where all 5 stepped desk windows cannot satisfy floors:
                // cleanly degrade via constraint-clamped solver while preserving subtle desk feel.
                solve_floating_with_custom_floors(floating_canvas, enabled, &eff_cfg, fl)?
            }
        }
        FloatingSubprofile::Gallery => {
            if let Some(gal_plan) =
                try_solve_gallery_exhibition(floating_canvas, enabled, &eff_cfg, fl, eff_gap)
            {
                gal_plan
            } else {
                solve_floating_with_custom_floors(floating_canvas, enabled, &eff_cfg, fl)?
            }
        }
    };

    // Defensive clamp ensuring every placement strictly resides inside usable_bounds.
    for p in &mut plan.placements {
        p.rect.x = p.rect.x.max(usable_bounds.x);
        p.rect.y = p.rect.y.max(usable_bounds.y);
        if p.rect.x + p.rect.w > usable_bounds.x + usable_bounds.w {
            p.rect.w = (usable_bounds.x + usable_bounds.w - p.rect.x).max(1);
        }
        if p.rect.y + p.rect.h > usable_bounds.y + usable_bounds.h {
            p.rect.h = (usable_bounds.y + usable_bounds.h - p.rect.y).max(1);
        }
    }

    Ok(FloatingPlan {
        subprofile,
        monitor_origin_x: monitor.x,
        monitor_origin_y: monitor.y,
        usable_bounds,
        composition_frame,
        effective_gap: eff_gap,
        plan,
    })
}

/// Deterministic, human-arranged `desk` composition for all 5 components:
/// - Breaks rigid outer bounding boxes and shared top/bottom baselines
/// - Groups logically related windows via Gestalt proximity (Clock+CAVA zone, Fastfetch card,
///   staggered Matrix+Pipes ambient cluster) separated by organic breathing channels
/// - Varies every window's size and height deliberately while balancing optical weight diagonally
/// - Zero random coordinates; zero overlap guaranteed by explicit non-overlapping region math
/// - Adapts cleanly across Landscape (16:10, 16:9), Ultrawide (21:9, 32:9), Portrait (9:16, 3:4),
///   Square/5:4, and Compact displays; returns `None` when a screen is too small so the
///   constraint-clamped overflow fallback handles graceful degradation.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn try_solve_organic_desk(
    canvas: UsableCanvas,
    enabled: &[ComponentId],
    eff_cfg: &LayoutConfig,
    fl: &FloatingConfig,
    base_gap: i32,
) -> Option<LayoutPlan> {
    if enabled.len() != 5
        || !enabled.contains(&ComponentId::Clock)
        || !enabled.contains(&ComponentId::Fastfetch)
        || !enabled.contains(&ComponentId::Cava)
        || !enabled.contains(&ComponentId::Matrix)
        || !enabled.contains(&ComponentId::Pipes)
    {
        return None;
    }

    let r = canvas.usable;
    let topology = crate::layout::solver::classify_topology(&canvas);
    let compact = eff_cfg.auto_font_scale && (r.h < 820 || r.w < 1380);
    let font_size_pt = if compact { 9.5 } else { 10.5 };
    let min_width_floor = fl.min_window_width.unwrap_or(0);
    let min_height_floor = fl.min_window_height.unwrap_or(0);

    let placements: Vec<PanePlacement> = match topology {
        TopologyClass::Portrait => {
            // Staggered vertical reading desk: alternating left/right horizontal bias creates
            // a natural human rhythm instead of a brick wall of identical-width bars.
            let vgap = base_gap.clamp(14, 28);
            let hgap = base_gap.clamp(14, 26);
            let total_v = r.h - 3 * vgap;
            if total_v < 960 || r.w < 540 {
                return None;
            }
            let clock_h = ((total_v as f32) * 0.23).round() as i32;
            let ff_h = ((total_v as f32) * 0.35).round() as i32;
            let cava_h = ((total_v as f32) * 0.17).round() as i32;
            let bot_h = (total_v - clock_h - ff_h - cava_h).max(180);

            let clock_w = ((r.w as f32) * 0.87).round() as i32;
            let ff_w = ((r.w as f32) * 0.90).round() as i32;
            let cava_w = ((r.w as f32) * 0.88).round() as i32;

            let clock_x = r.x;
            let clock_y = r.y;

            let ff_x = r.x + (r.w - ff_w); // stepped right!
            let ff_y = clock_y + clock_h + vgap;

            let cava_x = r.x + ((r.w - cava_w) / 5); // subtly anchored left
            let cava_y = ff_y + ff_h + vgap;

            let bot_y_base = cava_y + cava_h + vgap;
            let bot_w_avail = r.w - hgap - 16;
            let matrix_w = ((bot_w_avail as f32) * 0.51).round() as i32;
            let pipes_w = bot_w_avail - matrix_w;

            // Matrix sits slightly deeper; Pipes steps slightly higher & shorter for organic tail
            let stagger = (bot_h / 14).clamp(8, 18);
            let matrix_h = (bot_h - stagger).max(180);
            let pipes_h = (bot_h - stagger * 2).max(170);

            vec![
                PanePlacement {
                    components: vec![ComponentId::Clock],
                    rect: Rect {
                        x: clock_x,
                        y: clock_y,
                        w: clock_w,
                        h: clock_h,
                    },
                },
                PanePlacement {
                    components: vec![ComponentId::Fastfetch],
                    rect: Rect {
                        x: ff_x,
                        y: ff_y,
                        w: ff_w,
                        h: ff_h,
                    },
                },
                PanePlacement {
                    components: vec![ComponentId::Cava],
                    rect: Rect {
                        x: cava_x,
                        y: cava_y,
                        w: cava_w,
                        h: cava_h,
                    },
                },
                PanePlacement {
                    components: vec![ComponentId::Matrix],
                    rect: Rect {
                        x: r.x + 8,
                        y: bot_y_base + stagger,
                        w: matrix_w,
                        h: matrix_h,
                    },
                },
                PanePlacement {
                    components: vec![ComponentId::Pipes],
                    rect: Rect {
                        x: r.x + 8 + matrix_w + hgap,
                        y: bot_y_base,
                        w: pipes_w,
                        h: pipes_h,
                    },
                },
            ]
        }
        TopologyClass::Ultrawide => {
            // 3-island organic desk: stepped Clock+CAVA on left, lower-dropped Fastfetch island
            // in center, and elevated Matrix / right-stepped Pipes on the right.
            let channel = (base_gap + 14).clamp(24, 40);
            let vgap = (base_gap + 8).clamp(20, 32);
            let avail_w = r.w - 2 * channel;
            let col1_w = ((avail_w as f32) * 0.36).round() as i32;
            let col2_w = ((avail_w as f32) * 0.37).round() as i32;
            let col3_w = avail_w - col1_w - col2_w;

            let left_inset = (col1_w / 18).clamp(16, 36);
            let clock_w = col1_w - left_inset;
            let clock_h = ((r.h as f32) * 0.48).round() as i32;
            let cava_h = ((r.h as f32) * 0.34).round() as i32;
            let clock_y = r.y + (r.h / 28).clamp(8, 28);
            let cava_y = clock_y + clock_h + vgap;

            // Center Fastfetch sits lower for relaxed diagonal eye path
            let ff_drop = (r.h / 12).clamp(32, 86);
            let ff_h = (r.h - ff_drop - (r.h / 14).clamp(20, 64)).max(440);
            let ff_x = r.x + col1_w + channel;
            let ff_y = r.y + ff_drop;

            // Right ambient island: Matrix high & slim-ish, Pipes stepped right & lower
            let col3_x = ff_x + col2_w + channel;
            let right_inset = (col3_w / 14).clamp(12, 30);
            let matrix_w = col3_w - right_inset;
            let matrix_h = ((r.h as f32) * 0.45).round() as i32;
            let matrix_y = r.y + (r.h / 36).clamp(6, 22);

            let pipes_w = col3_w - right_inset / 2;
            let pipes_h = ((r.h as f32) * 0.38).round() as i32;
            let pipes_x = col3_x + (col3_w - pipes_w);
            let pipes_y = matrix_y + matrix_h + vgap;

            vec![
                PanePlacement {
                    components: vec![ComponentId::Clock],
                    rect: Rect {
                        x: r.x + left_inset,
                        y: clock_y,
                        w: clock_w,
                        h: clock_h,
                    },
                },
                PanePlacement {
                    components: vec![ComponentId::Fastfetch],
                    rect: Rect {
                        x: ff_x,
                        y: ff_y,
                        w: col2_w,
                        h: ff_h,
                    },
                },
                PanePlacement {
                    components: vec![ComponentId::Cava],
                    rect: Rect {
                        x: r.x,
                        y: cava_y,
                        w: col1_w,
                        h: cava_h,
                    },
                },
                PanePlacement {
                    components: vec![ComponentId::Matrix],
                    rect: Rect {
                        x: col3_x,
                        y: matrix_y,
                        w: matrix_w,
                        h: matrix_h,
                    },
                },
                PanePlacement {
                    components: vec![ComponentId::Pipes],
                    rect: Rect {
                        x: pipes_x,
                        y: pipes_y,
                        w: pipes_w,
                        h: pipes_h,
                    },
                },
            ]
        }
        _ => {
            // Landscape / Square / Compact organic stepped desk:
            // Two human work zones separated by a calm breathing channel:
            //   Left zone: Clock (high, slightly inset right) + CAVA (juts left, open bottom-left pocket)
            //   Right zone: Fastfetch (dropped noticeably lower than Clock!) + staggered Matrix (deeper)
            //               and Pipes (elevated slightly higher, shorter, stepped right).
            let channel = (base_gap + 26).clamp(24, 52);
            let vgap_left = (base_gap + 10).clamp(18, 30);
            let vgap_right = (base_gap + 6).clamp(16, 26);
            let hgap_bot = (base_gap + 6).clamp(16, 26);

            let left_zone_w = (((r.w - channel) as f32) * 0.505).round() as i32;
            let right_zone_x = r.x + left_zone_w + channel;
            let right_zone_w = r.w - left_zone_w - channel;

            // Subtle organic staggers proportional to canvas height/width (scales smoothly!)
            let clock_inset_x = (left_zone_w / 28).clamp(12, 36);
            let clock_top_y = r.y + (r.h / 80).clamp(4, 14);
            let clock_w = left_zone_w - clock_inset_x;
            let clock_h = ((r.h as f32) * 0.465).round() as i32;

            let cava_x = r.x;
            let cava_y = clock_top_y + clock_h + vgap_left;
            // Stagger CAVA's right edge slightly inward so Clock & CAVA never form a rigid vertical spine
            let cava_right_inset = (left_zone_w / 36).clamp(8, 26);
            let cava_w = left_zone_w - cava_right_inset;
            let cava_bottom_breath = (r.h / 12).clamp(20, 96);
            let cava_h = (r.y + r.h - cava_bottom_breath - cava_y).max(170);

            // Fastfetch dropped lower than Clock (+5.5% canvas height) and indented slightly from right edge
            let ff_drop = (r.h / 18).clamp(22, 68);
            let ff_right_inset = (right_zone_w / 24).clamp(12, 42);
            let ff_x = right_zone_x;
            let ff_y = r.y + ff_drop;
            let ff_w = right_zone_w - ff_right_inset;
            let ff_h = ((r.h as f32) * 0.485).round() as i32;

            let bot_top = ff_y + ff_h + vgap_right;
            let bot_avail_h = r.y + r.h - bot_top;
            if bot_avail_h < 185 {
                return None;
            }

            // Matrix nudged slightly left into the open margin below Fastfetch, taller/deeper;
            // Pipes steps slightly higher (still clear of Fastfetch!) and shorter for an organic right notch.
            let matrix_nudge_left = (channel / 4).clamp(0, 12);
            let bot_x = right_zone_x - matrix_nudge_left;
            let bot_total_w = (r.x + r.w - bot_x - hgap_bot).max(400);
            let matrix_w = ((bot_total_w as f32) * 0.485).round() as i32;
            let pipes_w = bot_total_w - matrix_w;

            let pipes_lift = (bot_avail_h / 20).clamp(8, 18);
            let matrix_y = bot_top + pipes_lift;
            let matrix_h = (r.y + r.h - matrix_y).max(170);

            let pipes_y = bot_top;
            let pipes_h = (bot_avail_h - (pipes_lift * 2).min(48)).max(165);

            vec![
                PanePlacement {
                    components: vec![ComponentId::Clock],
                    rect: Rect {
                        x: r.x + clock_inset_x,
                        y: clock_top_y,
                        w: clock_w,
                        h: clock_h,
                    },
                },
                PanePlacement {
                    components: vec![ComponentId::Fastfetch],
                    rect: Rect {
                        x: ff_x,
                        y: ff_y,
                        w: ff_w,
                        h: ff_h,
                    },
                },
                PanePlacement {
                    components: vec![ComponentId::Cava],
                    rect: Rect {
                        x: cava_x,
                        y: cava_y,
                        w: cava_w,
                        h: cava_h,
                    },
                },
                PanePlacement {
                    components: vec![ComponentId::Matrix],
                    rect: Rect {
                        x: bot_x,
                        y: matrix_y,
                        w: matrix_w,
                        h: matrix_h,
                    },
                },
                PanePlacement {
                    components: vec![ComponentId::Pipes],
                    rect: Rect {
                        x: bot_x + matrix_w + hgap_bot,
                        y: pipes_y,
                        w: pipes_w,
                        h: pipes_h,
                    },
                },
            ]
        }
    };

    // Strictly validate bounds, zero overlaps, and every component's readable floor!
    for (i, a) in placements.iter().enumerate() {
        let (fw, fh) = component_floor(a.primary_component(), compact);
        if a.rect.w < fw.max(min_width_floor)
            || a.rect.h < fh.max(min_height_floor)
            || !r.contains(&a.rect)
        {
            return None;
        }
        for b in placements.iter().skip(i + 1) {
            if a.rect.overlaps(&b.rect) {
                return None;
            }
        }
    }

    let compact_fastfetch = compact
        || placements
            .iter()
            .any(|p| p.components.contains(&ComponentId::Fastfetch) && p.rect.h < 470);

    Some(LayoutPlan {
        canvas,
        topology,
        font_size_pt,
        compact_fastfetch,
        tree: SplitNode::Leaf(ComponentId::Clock),
        placements,
        omitted: Vec::new(),
        stacked_groups: Vec::new(),
        warnings: Vec::new(),
    })
}

/// Spacious, visual-first `gallery` exhibition composition:
/// - Landscape / Ultrawide: 2-over-3 open exhibition (Clock | Fastfetch top showcase row,
///   CAVA | Matrix | Pipes side-by-side bottom visual gallery strip) separated by generous gutters.
/// - Portrait: Elevated visual focus (Clock → CAVA → Fastfetch → Matrix | Pipes) with generous margins.
#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn try_solve_gallery_exhibition(
    canvas: UsableCanvas,
    enabled: &[ComponentId],
    eff_cfg: &LayoutConfig,
    fl: &FloatingConfig,
    gap: i32,
) -> Option<LayoutPlan> {
    if enabled.len() != 5
        || !enabled.contains(&ComponentId::Clock)
        || !enabled.contains(&ComponentId::Fastfetch)
        || !enabled.contains(&ComponentId::Cava)
        || !enabled.contains(&ComponentId::Matrix)
        || !enabled.contains(&ComponentId::Pipes)
    {
        return None;
    }

    let r = canvas.usable;
    let topology = crate::layout::solver::classify_topology(&canvas);
    let compact = eff_cfg.auto_font_scale && (r.h < 820 || r.w < 1380);
    let font_size_pt = if compact { 9.5 } else { 10.5 };
    let min_width_floor = fl.min_window_width.unwrap_or(0);
    let min_height_floor = fl.min_window_height.unwrap_or(0);

    let placements = if topology == TopologyClass::Portrait {
        // Portrait Gallery: Clock hero -> CAVA visual centerpiece -> Fastfetch -> Matrix | Pipes
        let total_h = r.h - 3 * gap;
        if total_h < 960 || r.w < 540 {
            return None;
        }
        let clock_h = ((total_h as f32) * 0.24).round() as i32;
        let cava_h = ((total_h as f32) * 0.19).round() as i32;
        let ff_h = ((total_h as f32) * 0.35).round() as i32;
        let bot_h = total_h - clock_h - cava_h - ff_h;

        let bot_w_avail = r.w - gap;
        let matrix_w = ((bot_w_avail as f32) * 0.50).round() as i32;
        let pipes_w = bot_w_avail - matrix_w;

        let y0 = r.y;
        let y1 = y0 + clock_h + gap;
        let y2 = y1 + cava_h + gap;
        let y3 = y2 + ff_h + gap;

        vec![
            PanePlacement {
                components: vec![ComponentId::Clock],
                rect: Rect {
                    x: r.x,
                    y: y0,
                    w: r.w,
                    h: clock_h,
                },
            },
            PanePlacement {
                components: vec![ComponentId::Cava],
                rect: Rect {
                    x: r.x,
                    y: y1,
                    w: r.w,
                    h: cava_h,
                },
            },
            PanePlacement {
                components: vec![ComponentId::Fastfetch],
                rect: Rect {
                    x: r.x,
                    y: y2,
                    w: r.w,
                    h: ff_h,
                },
            },
            PanePlacement {
                components: vec![ComponentId::Matrix],
                rect: Rect {
                    x: r.x,
                    y: y3,
                    w: matrix_w,
                    h: bot_h,
                },
            },
            PanePlacement {
                components: vec![ComponentId::Pipes],
                rect: Rect {
                    x: r.x + matrix_w + gap,
                    y: y3,
                    w: pipes_w,
                    h: bot_h,
                },
            },
        ]
    } else {
        // 2-over-3 open exhibition: Top row (Clock 53% | Fastfetch 47%),
        // Bottom visual row (CAVA 40% | Matrix 31% | Pipes 29%)
        let top_h = (((r.h - gap) as f32) * 0.54).round() as i32;
        let bot_h = r.h - gap - top_h;
        let top_w_avail = r.w - gap;
        let clock_w = ((top_w_avail as f32) * 0.53).round() as i32;
        let ff_w = top_w_avail - clock_w;

        let bot_w_avail = r.w - 2 * gap;
        let cava_w = ((bot_w_avail as f32) * 0.40).round() as i32;
        let matrix_w = ((bot_w_avail as f32) * 0.31).round() as i32;
        let pipes_w = bot_w_avail - cava_w - matrix_w;

        let bot_y = r.y + top_h + gap;

        vec![
            PanePlacement {
                components: vec![ComponentId::Clock],
                rect: Rect {
                    x: r.x,
                    y: r.y,
                    w: clock_w,
                    h: top_h,
                },
            },
            PanePlacement {
                components: vec![ComponentId::Fastfetch],
                rect: Rect {
                    x: r.x + clock_w + gap,
                    y: r.y,
                    w: ff_w,
                    h: top_h,
                },
            },
            PanePlacement {
                components: vec![ComponentId::Cava],
                rect: Rect {
                    x: r.x,
                    y: bot_y,
                    w: cava_w,
                    h: bot_h,
                },
            },
            PanePlacement {
                components: vec![ComponentId::Matrix],
                rect: Rect {
                    x: r.x + cava_w + gap,
                    y: bot_y,
                    w: matrix_w,
                    h: bot_h,
                },
            },
            PanePlacement {
                components: vec![ComponentId::Pipes],
                rect: Rect {
                    x: r.x + cava_w + gap + matrix_w + gap,
                    y: bot_y,
                    w: pipes_w,
                    h: bot_h,
                },
            },
        ]
    };

    for (i, a) in placements.iter().enumerate() {
        let (fw, fh) = component_floor(a.primary_component(), compact);
        if a.rect.w < fw.max(min_width_floor)
            || a.rect.h < fh.max(min_height_floor)
            || !r.contains(&a.rect)
        {
            return None;
        }
        for b in placements.iter().skip(i + 1) {
            if a.rect.overlaps(&b.rect) {
                return None;
            }
        }
    }

    let compact_fastfetch = compact
        || placements
            .iter()
            .any(|p| p.components.contains(&ComponentId::Fastfetch) && p.rect.h < 470);

    Some(LayoutPlan {
        canvas,
        topology,
        font_size_pt,
        compact_fastfetch,
        tree: SplitNode::Leaf(ComponentId::Clock),
        placements,
        omitted: Vec::new(),
        stacked_groups: Vec::new(),
        warnings: Vec::new(),
    })
}

fn solve_floating_with_custom_floors(
    canvas: UsableCanvas,
    enabled: &[ComponentId],
    eff_cfg: &LayoutConfig,
    fl: &FloatingConfig,
) -> Result<LayoutPlan> {
    let mut active: Vec<ComponentId> = enabled.to_vec();
    active.sort_by_key(|c| component_priority(*c));

    let min_width_floor = fl.min_window_width.unwrap_or(0);
    let min_height_floor = fl.min_window_height.unwrap_or(0);

    let mut dropped_extra = Vec::new();
    loop {
        let mut plan = solve_layout(canvas, &active, eff_cfg)?;
        let floors_ok = (min_width_floor == 0 && min_height_floor == 0)
            || plan.placements.iter().all(|p| {
                let (cw, ch) = component_floor(p.primary_component(), plan.compact_fastfetch);
                p.rect.w >= cw.max(min_width_floor) && p.rect.h >= ch.max(min_height_floor)
            });

        if floors_ok || active.len() <= 1 {
            if !dropped_extra.is_empty() {
                plan.omitted.extend(dropped_extra);
            }
            return Ok(plan);
        }

        if let Some(omitted) = active.pop() {
            dropped_extra.push(omitted);
        }
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn adaptive_floating_spacing(
    subprofile: FloatingSubprofile,
    avail_w: i32,
    avail_h: i32,
    aspect: f32,
    border: i32,
    fl: &FloatingConfig,
) -> (i32, i32, i32) {
    let min_gap = (2 * border + 6).min(fl.gap.max(2 * border));

    // Compact / small displays always tighten margins & gaps regardless of subprofile
    if avail_w < 1100 || avail_h < 700 {
        let mx = fl
            .margin_x
            .min((avail_w as f32 * 0.015).round() as i32)
            .max(6);
        let my = fl
            .margin_y
            .min((avail_h as f32 * 0.015).round() as i32)
            .max(6);
        let gap = fl.gap.min(10).max(min_gap);
        return (mx, my, gap);
    }

    if aspect < 0.85 {
        return match subprofile {
            FloatingSubprofile::Gallery => (
                ((avail_w as f32) * 0.036).round() as i32,
                ((avail_h as f32) * 0.030).round() as i32,
                fl.gap.clamp(24, 32),
            ),
            FloatingSubprofile::Desk => (
                ((avail_w as f32) * 0.022).round() as i32,
                ((avail_h as f32) * 0.022).round() as i32,
                fl.gap.clamp(16, 24),
            ),
            FloatingSubprofile::Studio => (
                fl.margin_x
                    .min((avail_w as f32 * 0.026).round() as i32)
                    .max(16),
                fl.margin_y
                    .min((avail_h as f32 * 0.022).round() as i32)
                    .max(18),
                fl.gap.min(18).max(min_gap),
            ),
        };
    }

    if avail_w < 1500 || avail_h < 880 {
        let mx = fl.margin_x.min(20);
        let my = fl.margin_y.min(16);
        let gap = match subprofile {
            FloatingSubprofile::Gallery => fl.gap.clamp(14, 18),
            _ => fl.gap.min(12).max(min_gap),
        };
        return (mx, my, gap);
    }

    // Spacious desktop (1920x1200, 2560x1440, ultrawide, 4K)
    match subprofile {
        FloatingSubprofile::Gallery => {
            // Open museum-like margins & bold separation between framed panes
            let mx = ((avail_w as f32) * 0.072).round() as i32;
            let my = ((avail_h as f32) * 0.068).round() as i32;
            let gap = (fl.gap + 14).clamp(28, 38);
            (mx.max(fl.margin_x), my.max(fl.margin_y), gap)
        }
        FloatingSubprofile::Desk => {
            // Relaxed personal desk margins (individual panes add their own organic staggers)
            let mx = ((avail_w as f32) * 0.036).round() as i32;
            let my = ((avail_h as f32) * 0.032).round() as i32;
            let gap = fl.gap.max(2 * border);
            (mx.max(28), my.max(24), gap)
        }
        FloatingSubprofile::Studio => {
            let mx = fl.margin_x.min((avail_w as f32 * 0.06).round() as i32);
            let my = fl.margin_y.min((avail_h as f32 * 0.05).round() as i32);
            let gap = fl.gap.max(2 * border);
            (mx, my, gap)
        }
    }
}

#[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
fn compute_capped_frame(
    subprofile: FloatingSubprofile,
    max_frame_w: i32,
    max_frame_h: i32,
    raw_aspect: f32,
    cap_w: i32,
    cap_h: i32,
) -> (i32, i32) {
    let sub_cap_w = match subprofile {
        FloatingSubprofile::Gallery => cap_w.min(2120),
        FloatingSubprofile::Desk => cap_w.max(2280),
        FloatingSubprofile::Studio => cap_w,
    };
    let sub_cap_h = match subprofile {
        FloatingSubprofile::Gallery => cap_h.min(1240),
        _ => cap_h,
    };

    // On Portrait displays (aspect < 0.85), swap long/short caps so tall vertical monitors
    // utilize their full vertical height comfortably.
    let (eff_cap_w, eff_cap_h) = if raw_aspect < 0.85 {
        (sub_cap_h.max(640), sub_cap_w.max(640))
    } else {
        (sub_cap_w.max(640), sub_cap_h.max(400))
    };

    let mut w = max_frame_w.min(eff_cap_w);
    let h = max_frame_h.min(eff_cap_h);

    // On super-ultrawide (32:9, e.g. 5120x1440), cap composition aspect at <= 2.35:1
    if raw_aspect >= 2.50 {
        let max_harmonious_w = ((h as f32) * 2.35).round() as i32;
        w = w.min(max_harmonious_w.max(1680));
    }

    (w.max(320), h.max(200))
}

/// Helper summarizing a single placement for diagnostics & verification.
#[must_use]
pub fn classify_floating_topology(plan: &FloatingPlan) -> TopologyClass {
    plan.plan.topology
}

/// Verify that all placements in a `FloatingPlan` are pairwise non-overlapping and contained
/// strictly within `usable_bounds`.
#[must_use]
pub fn verify_floating_invariants(plan: &FloatingPlan) -> bool {
    let placements: &[PanePlacement] = &plan.plan.placements;
    for (i, a) in placements.iter().enumerate() {
        if a.rect.w <= 0 || a.rect.h <= 0 || !plan.usable_bounds.contains(&a.rect) {
            return false;
        }
        for b in placements.iter().skip(i + 1) {
            if a.rect.overlaps(&b.rect) {
                return false;
            }
        }
    }
    true
}
