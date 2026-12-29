use crate::config::{ComponentId, LandscapeRatios, LayoutConfig, OverflowPolicy, TiledSubprofile};
use crate::error::{Result, ShowcaseError};
use crate::layout::{LayoutPlan, SplitAxis, SplitNode, TopologyClass, UsableCanvas};

const MIN_DISPLAY_W: i32 = 320;
const MIN_DISPLAY_H: i32 = 200;

/// Retention priority (lower number = kept longest when space is constrained).
#[must_use]
pub const fn component_priority(component: ComponentId) -> u8 {
    match component {
        ComponentId::Clock => 1,
        ComponentId::Fastfetch => 2,
        ComponentId::Cava => 3,
        ComponentId::Matrix => 4,
        ComponentId::Pipes => 5,
    }
}

/// Minimum readable terminal `(cols, rows)` required for each component to render naturally.
#[must_use]
pub const fn component_min_cells(component: ComponentId, compact: bool) -> (u16, u16) {
    if compact {
        match component {
            ComponentId::Clock => (38, 10),
            ComponentId::Fastfetch => (50, 18),
            ComponentId::Cava => (30, 7),
            ComponentId::Matrix => (24, 8),
            ComponentId::Pipes => (22, 8),
        }
    } else {
        match component {
            ComponentId::Clock => (44, 12),
            ComponentId::Fastfetch => (52, 22),
            ComponentId::Cava => (34, 8),
            ComponentId::Matrix => (24, 9),
            ComponentId::Pipes => (22, 9),
        }
    }
}

/// Minimum readable `(width, height)` floor in logical pixels for a component.
#[must_use]
pub const fn component_floor(component: ComponentId, compact: bool) -> (i32, i32) {
    if compact {
        match component {
            ComponentId::Clock => (340, 200),
            ComponentId::Fastfetch => (420, 360),
            ComponentId::Cava => (280, 150),
            ComponentId::Matrix => (220, 160),
            ComponentId::Pipes => (210, 160),
        }
    } else {
        match component {
            ComponentId::Clock => (420, 240),
            ComponentId::Fastfetch => (460, 440),
            ComponentId::Cava => (320, 170),
            ComponentId::Matrix => (220, 180),
            ComponentId::Pipes => (210, 180),
        }
    }
}

/// Classify a display canvas into one of the five canonical adaptive topologies.
#[must_use]
pub fn classify_topology(canvas: &UsableCanvas) -> TopologyClass {
    let aspect = canvas.aspect;
    if aspect >= 2.10 {
        TopologyClass::Ultrawide
    } else if aspect < 0.85 {
        TopologyClass::Portrait
    } else if aspect < 1.35 {
        TopologyClass::Square
    } else if canvas.usable.w < 1380 || canvas.usable.h < 820 {
        TopologyClass::Compact
    } else {
        TopologyClass::Landscape
    }
}

/// Solve a deterministic, constraint-clamped responsive layout for any monitor canvas,
/// enabled component list, and overflow policy.
pub fn solve_layout(
    canvas: UsableCanvas,
    enabled: &[ComponentId],
    layout_cfg: &LayoutConfig,
) -> Result<LayoutPlan> {
    if enabled.is_empty() {
        return Err(ShowcaseError::Layout(
            "at least one component must be enabled".to_string(),
        ));
    }

    if canvas.usable.w < MIN_DISPLAY_W || canvas.usable.h < MIN_DISPLAY_H {
        return Err(ShowcaseError::Layout(format!(
            "usable display area {}x{} is below the minimum supported {}x{}",
            canvas.usable.w, canvas.usable.h, MIN_DISPLAY_W, MIN_DISPLAY_H
        )));
    }

    let topology = classify_topology(&canvas);
    let use_compact_metrics =
        layout_cfg.auto_font_scale && (canvas.usable.h < 820 || canvas.usable.w < 1380);
    let font_size_pt = if use_compact_metrics { 9.5 } else { 10.5 };

    // Sort enabled components by priority so degradation is always deterministic.
    let mut active: Vec<ComponentId> = enabled.to_vec();
    active.sort_by_key(|c| component_priority(*c));

    let mut omitted = Vec::new();
    let mut stacked_groups: Vec<Vec<ComponentId>> = Vec::new();
    let mut warnings = Vec::new();

    // First try full enabled set; degrade gracefully if floors cannot be satisfied.
    let mut compact_floors = use_compact_metrics;
    let effective_landscape_ratios = layout_cfg
        .landscape_ratios
        .unwrap_or_else(|| resolve_default_landscape_ratios(canvas.aspect));
    let chosen_tree = loop {
        let candidate = build_topology_tree(
            topology,
            layout_cfg.tiled_layout,
            &active,
            effective_landscape_ratios,
            canvas.usable.w,
            canvas.usable.h,
        );
        let (min_w, min_h) = subtree_min_size(
            &candidate,
            compact_floors,
            canvas.between_h,
            canvas.between_v,
        );

        if min_w <= canvas.usable.w && min_h <= canvas.usable.h {
            break clamp_tree(
                candidate,
                canvas.usable.w,
                canvas.usable.h,
                compact_floors,
                canvas.between_h,
                canvas.between_v,
            );
        }

        // For 2-component layouts, try the alternate split axis before dropping the 2nd pane.
        if active.len() == 2 {
            let alt = match candidate {
                SplitNode::Split {
                    axis: SplitAxis::Vertical,
                    ..
                } => {
                    SplitNode::hsplit(0.42, SplitNode::Leaf(active[0]), SplitNode::Leaf(active[1]))
                }
                _ => {
                    SplitNode::vsplit(0.48, SplitNode::Leaf(active[0]), SplitNode::Leaf(active[1]))
                }
            };
            let (aw, ah) =
                subtree_min_size(&alt, compact_floors, canvas.between_h, canvas.between_v);
            if aw <= canvas.usable.w && ah <= canvas.usable.h {
                break clamp_tree(
                    alt,
                    canvas.usable.w,
                    canvas.usable.h,
                    compact_floors,
                    canvas.between_h,
                    canvas.between_v,
                );
            }
        }

        // Before dropping/stacking components, try compact typography floors if auto_font_scale is on.
        if !compact_floors && layout_cfg.auto_font_scale {
            compact_floors = true;
            continue;
        }

        // If `OverflowPolicy::Stack` is selected and we have 5 components, try grouping
        // the two lowest-priority ambient visualizers into a single stacked slot first.
        if layout_cfg.overflow_policy == OverflowPolicy::Stack
            && active.len() >= 4
            && stacked_groups.is_empty()
        {
            if let Some((stacked_tree, group)) =
                build_stacked_tree(topology, layout_cfg.tiled_layout, &active)
            {
                let (sw, sh) = subtree_min_size(
                    &stacked_tree,
                    compact_floors,
                    canvas.between_h,
                    canvas.between_v,
                );
                if sw <= canvas.usable.w && sh <= canvas.usable.h {
                    warnings.push(format!(
                        "display {}x{} too constrained for {} separate panes; stacked {:?} together",
                        canvas.usable.w,
                        canvas.usable.h,
                        active.len(),
                        group
                    ));
                    stacked_groups.push(group);
                    break clamp_tree(
                        stacked_tree,
                        canvas.usable.w,
                        canvas.usable.h,
                        compact_floors,
                        canvas.between_h,
                        canvas.between_v,
                    );
                }
            }
        }

        // Drop lowest-priority component until only 1 remains.
        if active.len() > 1 {
            if let Some(dropped) = active.pop() {
                omitted.push(dropped);
                continue;
            }
        }

        // Last resort: single highest-priority component fills the entire usable canvas.
        break SplitNode::Leaf(active[0]);
    };

    if !omitted.is_empty() {
        warnings.push(format!(
            "omitted lower-priority component(s) {:?} on {}x{} usable display to prevent clipping",
            omitted, canvas.usable.w, canvas.usable.h
        ));
    }

    let placements = chosen_tree.resolve_rects(canvas.usable, canvas.between_h, canvas.between_v);
    let compact_fastfetch = compact_floors
        || placements
            .iter()
            .any(|p| p.components.contains(&ComponentId::Fastfetch) && p.rect.h < 470);
    let final_font_size = if compact_floors { 9.5 } else { font_size_pt };

    Ok(LayoutPlan {
        canvas,
        topology,
        font_size_pt: final_font_size,
        compact_fastfetch,
        tree: chosen_tree,
        placements,
        omitted,
        stacked_groups,
        warnings,
    })
}

/// Select aspect-tuned default Landscape proportions:
/// - `16:10` (`1.35..1.70`, e.g. `1920x1200`): exact Image 2 reference (`52% / 54% / 54% / 54%`).
/// - `16:9` (`1.70..2.10`, e.g. `1920x1080`, `2560x1440`): balanced `50% / 55% / 56% / 52%` giving
///   Fastfetch wider horizontal room on wider screens while keeping Clock prominent.
fn resolve_default_landscape_ratios(aspect: f32) -> LandscapeRatios {
    if aspect >= 1.70 {
        LandscapeRatios {
            left_col: 0.50,
            top_left: 0.55,
            top_right: 0.56,
            bottom_right_left: 0.52,
        }
    } else {
        LandscapeRatios::default()
    }
}

/// Build the canonical topology tree for 1..=5 enabled components under the chosen tiled subprofile
/// (`Balanced`, `Master`, or `Columns`).
fn build_topology_tree(
    topology: TopologyClass,
    subprofile: TiledSubprofile,
    active: &[ComponentId],
    landscape_ratios: LandscapeRatios,
    usable_w: i32,
    usable_h: i32,
) -> SplitNode {
    // Check if the exact 5-component canonical set is active.
    if active.len() == 5
        && active.contains(&ComponentId::Clock)
        && active.contains(&ComponentId::Fastfetch)
        && active.contains(&ComponentId::Cava)
        && active.contains(&ComponentId::Matrix)
        && active.contains(&ComponentId::Pipes)
    {
        return match subprofile {
            TiledSubprofile::Balanced => build_balanced_five(topology, landscape_ratios),
            TiledSubprofile::Master => build_master_five(topology),
            TiledSubprofile::Columns => build_columns_five(topology, usable_w),
        };
    }

    // Generalized responsive trees for 1..=4 components (custom profiles or dropped overflow).
    match active {
        [a] => SplitNode::Leaf(*a),
        [a, b] => match topology {
            TopologyClass::Portrait => {
                SplitNode::hsplit(0.42, SplitNode::Leaf(*a), SplitNode::Leaf(*b))
            }
            _ => SplitNode::vsplit(
                if subprofile == TiledSubprofile::Master {
                    0.58
                } else {
                    0.48
                },
                SplitNode::Leaf(*a),
                SplitNode::Leaf(*b),
            ),
        },
        [a, b, c] => match (topology, subprofile) {
            (TopologyClass::Portrait, TiledSubprofile::Columns) if usable_w >= 860 => {
                SplitNode::vsplit(
                    0.50,
                    SplitNode::Leaf(*a),
                    SplitNode::hsplit(0.55, SplitNode::Leaf(*b), SplitNode::Leaf(*c)),
                )
            }
            (TopologyClass::Portrait, _) => SplitNode::hsplit(
                0.34,
                SplitNode::Leaf(*a),
                SplitNode::hsplit(0.55, SplitNode::Leaf(*b), SplitNode::Leaf(*c)),
            ),
            (TopologyClass::Ultrawide, _) | (_, TiledSubprofile::Columns) if usable_w >= 1120 => {
                SplitNode::vsplit(
                    0.34,
                    SplitNode::Leaf(*a),
                    SplitNode::vsplit(0.54, SplitNode::Leaf(*b), SplitNode::Leaf(*c)),
                )
            }
            (_, TiledSubprofile::Master) => SplitNode::vsplit(
                0.56,
                SplitNode::Leaf(*a),
                SplitNode::hsplit(0.58, SplitNode::Leaf(*b), SplitNode::Leaf(*c)),
            ),
            _ => SplitNode::vsplit(
                0.48,
                SplitNode::hsplit(0.56, SplitNode::Leaf(*a), SplitNode::Leaf(*c)),
                SplitNode::Leaf(*b),
            ),
        },
        [a, b, c, d] => match (topology, subprofile) {
            (TopologyClass::Portrait, TiledSubprofile::Columns) if usable_w >= 860 => {
                SplitNode::vsplit(
                    0.52,
                    SplitNode::hsplit(0.40, SplitNode::Leaf(*a), SplitNode::Leaf(*b)),
                    SplitNode::hsplit(0.50, SplitNode::Leaf(*c), SplitNode::Leaf(*d)),
                )
            }
            (TopologyClass::Portrait, _) if usable_w < 680 && usable_h >= 880 => SplitNode::hsplit(
                0.24,
                SplitNode::Leaf(*a),
                SplitNode::hsplit(
                    0.48,
                    SplitNode::Leaf(*b),
                    SplitNode::hsplit(0.48, SplitNode::Leaf(*c), SplitNode::Leaf(*d)),
                ),
            ),
            (TopologyClass::Portrait, _) => SplitNode::hsplit(
                0.27,
                SplitNode::Leaf(*a),
                SplitNode::hsplit(
                    0.50,
                    SplitNode::Leaf(*b),
                    SplitNode::vsplit(0.54, SplitNode::Leaf(*c), SplitNode::Leaf(*d)),
                ),
            ),
            (_, TiledSubprofile::Master) => SplitNode::vsplit(
                0.55,
                SplitNode::Leaf(*a),
                SplitNode::hsplit(
                    0.54,
                    SplitNode::Leaf(*b),
                    SplitNode::vsplit(0.54, SplitNode::Leaf(*c), SplitNode::Leaf(*d)),
                ),
            ),
            (TopologyClass::Ultrawide, _) | (_, TiledSubprofile::Columns) if usable_w >= 1120 => {
                SplitNode::vsplit(
                    0.34,
                    SplitNode::hsplit(0.55, SplitNode::Leaf(*a), SplitNode::Leaf(*c)),
                    SplitNode::vsplit(0.55, SplitNode::Leaf(*b), SplitNode::Leaf(*d)),
                )
            }
            (TopologyClass::Square, _) => SplitNode::hsplit(
                0.54,
                SplitNode::vsplit(0.47, SplitNode::Leaf(*a), SplitNode::Leaf(*b)),
                SplitNode::vsplit(0.54, SplitNode::Leaf(*c), SplitNode::Leaf(*d)),
            ),
            _ => SplitNode::vsplit(
                0.50,
                SplitNode::hsplit(0.55, SplitNode::Leaf(*a), SplitNode::Leaf(*c)),
                SplitNode::hsplit(0.58, SplitNode::Leaf(*b), SplitNode::Leaf(*d)),
            ),
        },
        // Fallback for any unexpected >5 list
        many => {
            let mid = many.len() / 2;
            SplitNode::vsplit(
                0.50,
                build_topology_tree(
                    topology,
                    subprofile,
                    &many[..mid],
                    landscape_ratios,
                    usable_w,
                    usable_h,
                ),
                build_topology_tree(
                    topology,
                    subprofile,
                    &many[mid..],
                    landscape_ratios,
                    usable_w,
                    usable_h,
                ),
            )
        }
    }
}

fn build_balanced_five(topology: TopologyClass, landscape_ratios: LandscapeRatios) -> SplitNode {
    match topology {
        TopologyClass::Landscape => SplitNode::vsplit(
            landscape_ratios.left_col,
            SplitNode::hsplit(
                landscape_ratios.top_left,
                SplitNode::Leaf(ComponentId::Clock),
                SplitNode::Leaf(ComponentId::Cava),
            ),
            SplitNode::hsplit(
                landscape_ratios.top_right,
                SplitNode::Leaf(ComponentId::Fastfetch),
                SplitNode::vsplit(
                    landscape_ratios.bottom_right_left,
                    SplitNode::Leaf(ComponentId::Matrix),
                    SplitNode::Leaf(ComponentId::Pipes),
                ),
            ),
        ),
        TopologyClass::Compact => SplitNode::vsplit(
            0.48,
            SplitNode::hsplit(
                0.56,
                SplitNode::Leaf(ComponentId::Clock),
                SplitNode::Leaf(ComponentId::Cava),
            ),
            SplitNode::hsplit(
                0.58,
                SplitNode::Leaf(ComponentId::Fastfetch),
                SplitNode::vsplit(
                    0.52,
                    SplitNode::Leaf(ComponentId::Matrix),
                    SplitNode::Leaf(ComponentId::Pipes),
                ),
            ),
        ),
        TopologyClass::Ultrawide => SplitNode::vsplit(
            0.34,
            SplitNode::hsplit(
                0.55,
                SplitNode::Leaf(ComponentId::Clock),
                SplitNode::Leaf(ComponentId::Cava),
            ),
            SplitNode::vsplit(
                0.545,
                SplitNode::Leaf(ComponentId::Fastfetch),
                SplitNode::hsplit(
                    0.52,
                    SplitNode::Leaf(ComponentId::Matrix),
                    SplitNode::Leaf(ComponentId::Pipes),
                ),
            ),
        ),
        TopologyClass::Portrait => SplitNode::hsplit(
            0.25,
            SplitNode::Leaf(ComponentId::Clock),
            SplitNode::hsplit(
                0.48,
                SplitNode::Leaf(ComponentId::Fastfetch),
                SplitNode::hsplit(
                    0.47,
                    SplitNode::Leaf(ComponentId::Cava),
                    SplitNode::vsplit(
                        0.52,
                        SplitNode::Leaf(ComponentId::Matrix),
                        SplitNode::Leaf(ComponentId::Pipes),
                    ),
                ),
            ),
        ),
        TopologyClass::Square => SplitNode::hsplit(
            0.52,
            SplitNode::vsplit(
                0.47,
                SplitNode::Leaf(ComponentId::Clock),
                SplitNode::Leaf(ComponentId::Fastfetch),
            ),
            SplitNode::hsplit(
                0.50,
                SplitNode::Leaf(ComponentId::Cava),
                SplitNode::vsplit(
                    0.52,
                    SplitNode::Leaf(ComponentId::Matrix),
                    SplitNode::Leaf(ComponentId::Pipes),
                ),
            ),
        ),
    }
}

/// Tiled `master`: One dominant full-height Clock hero anchor on the left (or dominant top hero
/// on Portrait), with Fastfetch, CAVA, and Matrix|Pipes stacked cleanly in the supporting rail.
fn build_master_five(topology: TopologyClass) -> SplitNode {
    match topology {
        TopologyClass::Landscape | TopologyClass::Compact => SplitNode::vsplit(
            0.54,
            SplitNode::Leaf(ComponentId::Clock),
            SplitNode::hsplit(
                0.48,
                SplitNode::Leaf(ComponentId::Fastfetch),
                SplitNode::hsplit(
                    0.46,
                    SplitNode::Leaf(ComponentId::Cava),
                    SplitNode::vsplit(
                        0.52,
                        SplitNode::Leaf(ComponentId::Matrix),
                        SplitNode::Leaf(ComponentId::Pipes),
                    ),
                ),
            ),
        ),
        TopologyClass::Ultrawide => SplitNode::vsplit(
            0.48,
            SplitNode::Leaf(ComponentId::Clock),
            SplitNode::hsplit(
                0.52,
                SplitNode::Leaf(ComponentId::Fastfetch),
                SplitNode::vsplit(
                    0.44,
                    SplitNode::Leaf(ComponentId::Cava),
                    SplitNode::vsplit(
                        0.52,
                        SplitNode::Leaf(ComponentId::Matrix),
                        SplitNode::Leaf(ComponentId::Pipes),
                    ),
                ),
            ),
        ),
        TopologyClass::Portrait => SplitNode::hsplit(
            0.35,
            SplitNode::Leaf(ComponentId::Clock),
            SplitNode::hsplit(
                0.52,
                SplitNode::Leaf(ComponentId::Fastfetch),
                SplitNode::hsplit(
                    0.46,
                    SplitNode::Leaf(ComponentId::Cava),
                    SplitNode::vsplit(
                        0.52,
                        SplitNode::Leaf(ComponentId::Matrix),
                        SplitNode::Leaf(ComponentId::Pipes),
                    ),
                ),
            ),
        ),
        TopologyClass::Square => SplitNode::vsplit(
            0.48,
            SplitNode::Leaf(ComponentId::Clock),
            SplitNode::hsplit(
                0.48,
                SplitNode::Leaf(ComponentId::Fastfetch),
                SplitNode::hsplit(
                    0.46,
                    SplitNode::Leaf(ComponentId::Cava),
                    SplitNode::vsplit(
                        0.52,
                        SplitNode::Leaf(ComponentId::Matrix),
                        SplitNode::Leaf(ComponentId::Pipes),
                    ),
                ),
            ),
        ),
    }
}

/// Tiled `columns`: Clean multi-column vertical rhythm (3 columns on Landscape/Ultrawide/Compact
/// with full-height center Fastfetch; 2 coherent vertical columns on Portrait & Square).
fn build_columns_five(topology: TopologyClass, usable_w: i32) -> SplitNode {
    match topology {
        TopologyClass::Landscape | TopologyClass::Ultrawide | TopologyClass::Compact
            if usable_w >= 1150 =>
        {
            SplitNode::vsplit(
                0.34,
                SplitNode::hsplit(
                    0.58,
                    SplitNode::Leaf(ComponentId::Clock),
                    SplitNode::Leaf(ComponentId::Cava),
                ),
                SplitNode::vsplit(
                    0.56,
                    SplitNode::Leaf(ComponentId::Fastfetch),
                    SplitNode::hsplit(
                        0.52,
                        SplitNode::Leaf(ComponentId::Matrix),
                        SplitNode::Leaf(ComponentId::Pipes),
                    ),
                ),
            )
        }
        TopologyClass::Portrait if usable_w >= 860 => SplitNode::vsplit(
            0.52,
            SplitNode::hsplit(
                0.38,
                SplitNode::Leaf(ComponentId::Clock),
                SplitNode::Leaf(ComponentId::Fastfetch),
            ),
            SplitNode::hsplit(
                0.34,
                SplitNode::Leaf(ComponentId::Cava),
                SplitNode::hsplit(
                    0.50,
                    SplitNode::Leaf(ComponentId::Matrix),
                    SplitNode::Leaf(ComponentId::Pipes),
                ),
            ),
        ),
        // Narrow portrait or square: 2 well-proportioned columns without narrow strips
        TopologyClass::Square | TopologyClass::Compact => SplitNode::vsplit(
            0.48,
            SplitNode::hsplit(
                0.56,
                SplitNode::Leaf(ComponentId::Clock),
                SplitNode::Leaf(ComponentId::Cava),
            ),
            SplitNode::hsplit(
                0.56,
                SplitNode::Leaf(ComponentId::Fastfetch),
                SplitNode::vsplit(
                    0.52,
                    SplitNode::Leaf(ComponentId::Matrix),
                    SplitNode::Leaf(ComponentId::Pipes),
                ),
            ),
        ),
        _ => build_balanced_five(topology, LandscapeRatios::default()),
    }
}

/// Group the two lowest-priority components into a single `SplitNode::Stacked` slot.
fn build_stacked_tree(
    topology: TopologyClass,
    subprofile: TiledSubprofile,
    active: &[ComponentId],
) -> Option<(SplitNode, Vec<ComponentId>)> {
    if active.len() < 4 {
        return None;
    }
    let split_idx = active.len() - 2;
    let group = active[split_idx..].to_vec();
    let mut reduced = active[..split_idx].to_vec();
    let placeholder = group[0];
    reduced.push(placeholder);

    let base = build_topology_tree(
        topology,
        subprofile,
        &reduced,
        LandscapeRatios::default(),
        1000,
        1000,
    );
    let replaced = replace_leaf_with_stack(base, placeholder, &group);
    Some((replaced, group))
}

fn replace_leaf_with_stack(
    node: SplitNode,
    target: ComponentId,
    group: &[ComponentId],
) -> SplitNode {
    match node {
        SplitNode::Leaf(c) if c == target => SplitNode::Stacked(group.to_vec()),
        SplitNode::Leaf(c) => SplitNode::Leaf(c),
        SplitNode::Stacked(s) => SplitNode::Stacked(s),
        SplitNode::Split {
            axis,
            ratio,
            first,
            second,
        } => SplitNode::Split {
            axis,
            ratio,
            first: Box::new(replace_leaf_with_stack(*first, target, group)),
            second: Box::new(replace_leaf_with_stack(*second, target, group)),
        },
    }
}

/// Bottom-up minimum `(width, height)` required by a subtree including inter-pane gaps.
#[must_use]
pub fn subtree_min_size(
    node: &SplitNode,
    compact: bool,
    between_h: i32,
    between_v: i32,
) -> (i32, i32) {
    match node {
        SplitNode::Leaf(c) => component_floor(*c, compact),
        SplitNode::Stacked(group) => group.iter().fold((0, 0), |(mw, mh), c| {
            let (cw, ch) = component_floor(*c, compact);
            (mw.max(cw), mh.max(ch))
        }),
        SplitNode::Split {
            axis,
            first,
            second,
            ..
        } => {
            let (w1, h1) = subtree_min_size(first, compact, between_h, between_v);
            let (w2, h2) = subtree_min_size(second, compact, between_h, between_v);
            match axis {
                SplitAxis::Vertical => (w1 + w2 + between_h, h1.max(h2)),
                SplitAxis::Horizontal => (w1.max(w2), h1 + h2 + between_v),
            }
        }
    }
}

/// Top-down constraint clamping ensuring every split ratio keeps both subtrees at or above
/// their minimum floor dimensions.
#[allow(clippy::cast_precision_loss, clippy::cast_possible_truncation)]
fn clamp_tree(
    node: SplitNode,
    avail_w: i32,
    avail_h: i32,
    compact: bool,
    between_h: i32,
    between_v: i32,
) -> SplitNode {
    match node {
        SplitNode::Leaf(_) | SplitNode::Stacked(_) => node,
        SplitNode::Split {
            axis,
            ratio,
            first,
            second,
        } => {
            let (w1_min, h1_min) = subtree_min_size(&first, compact, between_h, between_v);
            let (w2_min, h2_min) = subtree_min_size(&second, compact, between_h, between_v);

            let (clamped_ratio, first_w, first_h, second_w, second_h) = match axis {
                SplitAxis::Vertical => {
                    let net = (avail_w - between_h).max(1) as f32;
                    let lo = (w1_min as f32 / net).clamp(0.15, 0.85);
                    let hi = (1.0 - (w2_min as f32 / net)).clamp(0.15, 0.85);
                    let r = if lo <= hi {
                        ratio.clamp(lo, hi)
                    } else {
                        f32::midpoint(lo, hi)
                    };
                    let fw = (net * r).round() as i32;
                    let sw = (avail_w - between_h - fw).max(0);
                    (r, fw, avail_h, sw, avail_h)
                }
                SplitAxis::Horizontal => {
                    let net = (avail_h - between_v).max(1) as f32;
                    let lo = (h1_min as f32 / net).clamp(0.15, 0.85);
                    let hi = (1.0 - (h2_min as f32 / net)).clamp(0.15, 0.85);
                    let r = if lo <= hi {
                        ratio.clamp(lo, hi)
                    } else {
                        f32::midpoint(lo, hi)
                    };
                    let fh = (net * r).round() as i32;
                    let sh = (avail_h - between_v - fh).max(0);
                    (r, avail_w, fh, avail_w, sh)
                }
            };

            SplitNode::Split {
                axis,
                ratio: clamped_ratio,
                first: Box::new(clamp_tree(
                    *first, first_w, first_h, compact, between_h, between_v,
                )),
                second: Box::new(clamp_tree(
                    *second, second_w, second_h, compact, between_h, between_v,
                )),
            }
        }
    }
}
