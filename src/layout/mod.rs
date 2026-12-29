pub mod floating;
pub mod kitty_session;
pub mod solver;

use serde::{Deserialize, Serialize};

use crate::config::ComponentId;
use crate::hyprland::{HyprlandLayoutOptions, Monitor};

pub use floating::{solve_floating_layout, FloatingPlan};
pub use kitty_session::{DwindleDirection, DwindleStep, SplitCommandSpec};
pub use solver::{component_floor, component_min_cells, component_priority, solve_layout};

/// Estimate usable terminal `(cols, rows)` inside a Kitty window rectangle at `font_size_pt`
/// (accounting for Kitty's `window_padding_width 12 16` = 32px H / 24px V and monospace metrics).
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
pub fn estimate_terminal_cells(rect: Rect, font_size_pt: f32) -> (u16, u16) {
    let pt = font_size_pt.clamp(6.0, 32.0);
    let cell_w = (pt * 0.80).max(5.0);
    let cell_h = (pt * 1.67).max(10.0);
    let inner_w = (rect.w - 32).max(0) as f32;
    let inner_h = (rect.h - 24).max(0) as f32;
    let cols = (inner_w / cell_w).floor().clamp(0.0, f32::from(u16::MAX)) as u16;
    let rows = (inner_h / cell_h).floor().clamp(0.0, f32::from(u16::MAX)) as u16;
    (cols, rows)
}

/// Axis-aligned rectangle in logical screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    #[must_use]
    pub fn overlaps(&self, other: &Self) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }

    #[must_use]
    pub fn contains(&self, inner: &Self) -> bool {
        inner.x >= self.x
            && inner.y >= self.y
            && inner.x + inner.w <= self.x + self.w
            && inner.y + inner.h <= self.y + self.h
    }
}

/// Exact usable workspace canvas derived from monitor dimensions, rotation transform,
/// HiDPI scale, reserved bar insets, CSS gaps, and border thickness.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct UsableCanvas {
    pub logical_w: i32,
    pub logical_h: i32,
    pub usable: Rect,
    pub between_h: i32,
    pub between_v: i32,
    pub aspect: f32,
}

impl UsableCanvas {
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn from_monitor(monitor: &Monitor, opts: &HyprlandLayoutOptions) -> Self {
        let (logical_w, logical_h) = monitor.logical_dimensions();
        let border = opts.border_size.max(0);

        let outer_left = monitor.reserved[0].max(0) + opts.gaps_out.left.max(0) + border;
        let outer_top = monitor.reserved[1].max(0) + opts.gaps_out.top.max(0) + border;
        let outer_right = monitor.reserved[2].max(0) + opts.gaps_out.right.max(0) + border;
        let outer_bottom = monitor.reserved[3].max(0) + opts.gaps_out.bottom.max(0) + border;

        let usable_w = (logical_w - outer_left - outer_right).max(0);
        let usable_h = (logical_h - outer_top - outer_bottom).max(0);
        let between_h = opts.gaps_in.left.max(0) + opts.gaps_in.right.max(0) + 2 * border;
        let between_v = opts.gaps_in.top.max(0) + opts.gaps_in.bottom.max(0) + 2 * border;
        let aspect = if usable_h > 0 {
            usable_w as f32 / usable_h as f32
        } else {
            1.0
        };

        Self {
            logical_w,
            logical_h,
            usable: Rect {
                x: outer_left,
                y: outer_top,
                w: usable_w,
                h: usable_h,
            },
            between_h,
            between_v,
            aspect,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TopologyClass {
    Landscape,
    Compact,
    Ultrawide,
    Portrait,
    Square,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitAxis {
    /// Side-by-side split (left | right).
    Vertical,
    /// Stacked split (top / bottom).
    Horizontal,
}

/// Unified binary split tree driving BOTH 5-window Hyprland tiling AND `--single` Kitty splits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SplitNode {
    Leaf(ComponentId),
    /// Grouped components rendered in a shared tabbed/stacked slot (`OverflowPolicy::Stack`).
    Stacked(Vec<ComponentId>),
    Split {
        axis: SplitAxis,
        /// Fraction `[0.15, 0.85]` allocated to `first`.
        ratio: f32,
        first: Box<SplitNode>,
        second: Box<SplitNode>,
    },
}

impl SplitNode {
    #[must_use]
    pub fn vsplit(ratio: f32, first: Self, second: Self) -> Self {
        Self::Split {
            axis: SplitAxis::Vertical,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    #[must_use]
    pub fn hsplit(ratio: f32, first: Self, second: Self) -> Self {
        Self::Split {
            axis: SplitAxis::Horizontal,
            ratio,
            first: Box::new(first),
            second: Box::new(second),
        }
    }

    /// Collect all active component IDs in tree pre-order.
    #[must_use]
    pub fn components(&self) -> Vec<ComponentId> {
        let mut out = Vec::new();
        self.collect_components(&mut out);
        out
    }

    fn collect_components(&self, out: &mut Vec<ComponentId>) {
        match self {
            Self::Leaf(c) => out.push(*c),
            Self::Stacked(group) => out.extend(group.iter().copied()),
            Self::Split { first, second, .. } => {
                first.collect_components(out);
                second.collect_components(out);
            }
        }
    }

    /// Resolve exact pixel rectangles for every leaf/stack node inside `area`.
    #[must_use]
    pub fn resolve_rects(&self, area: Rect, between_h: i32, between_v: i32) -> Vec<PanePlacement> {
        let mut out = Vec::new();
        self.resolve_into(area, between_h, between_v, &mut out);
        out
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn resolve_into(
        &self,
        area: Rect,
        between_h: i32,
        between_v: i32,
        out: &mut Vec<PanePlacement>,
    ) {
        match self {
            Self::Leaf(c) => out.push(PanePlacement {
                components: vec![*c],
                rect: area,
            }),
            Self::Stacked(group) => out.push(PanePlacement {
                components: group.clone(),
                rect: area,
            }),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => match axis {
                SplitAxis::Vertical => {
                    let avail = (area.w - between_h).max(0);
                    let w1 = ((avail as f32) * ratio).round() as i32;
                    let w1 = w1.clamp(0, avail);
                    let w2 = (avail - w1).max(0);
                    let r1 = Rect {
                        x: area.x,
                        y: area.y,
                        w: w1,
                        h: area.h,
                    };
                    let r2 = Rect {
                        x: area.x + w1 + between_h,
                        y: area.y,
                        w: w2,
                        h: area.h,
                    };
                    first.resolve_into(r1, between_h, between_v, out);
                    second.resolve_into(r2, between_h, between_v, out);
                }
                SplitAxis::Horizontal => {
                    let avail = (area.h - between_v).max(0);
                    let h1 = ((avail as f32) * ratio).round() as i32;
                    let h1 = h1.clamp(0, avail);
                    let h2 = (avail - h1).max(0);
                    let r1 = Rect {
                        x: area.x,
                        y: area.y,
                        w: area.w,
                        h: h1,
                    };
                    let r2 = Rect {
                        x: area.x,
                        y: area.y + h1 + between_v,
                        w: area.w,
                        h: h2,
                    };
                    first.resolve_into(r1, between_h, between_v, out);
                    second.resolve_into(r2, between_h, between_v, out);
                }
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanePlacement {
    pub components: Vec<ComponentId>,
    pub rect: Rect,
}

impl PanePlacement {
    #[must_use]
    pub fn primary_component(&self) -> ComponentId {
        self.components[0]
    }
}

/// Complete resolved layout decision shared by 5-window and `--single` launchers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LayoutPlan {
    pub canvas: UsableCanvas,
    pub topology: TopologyClass,
    pub font_size_pt: f32,
    pub compact_fastfetch: bool,
    pub tree: SplitNode,
    pub placements: Vec<PanePlacement>,
    pub omitted: Vec<ComponentId>,
    pub stacked_groups: Vec<Vec<ComponentId>>,
    pub warnings: Vec<String>,
}
