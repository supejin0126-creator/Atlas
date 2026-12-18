//! Pure-Rust 2D force-directed graph layout and progressive viewport culling
//! (spec.md Sections 10.6 & 18.3).
//!
//! Designed to run independently of the UI renderer:
//! - Deterministic initial placement (golden-angle spiral with configurable seed).
//! - Bounded iterations with spatial-grid repulsion for large graphs (500+ nodes stay fast).
//! - Strict finite-coordinate validation (zero `NaN`/`Inf`).
//! - Offscreen viewport culling and progressive node cap (`select_visible_subgraph`).

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use atlas_core::{AtlasError, AtlasResult, NodeId};

use crate::{GraphEdge, GraphLayoutSnapshot, GraphNode, NodePosition2D};

/// Upper bound on layout iterations to guarantee bounded CPU time.
pub const MAX_LAYOUT_ITERATIONS: usize = 1_000;

/// Configuration parameters for 2D force-directed graph layout calculation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForceLayoutConfig {
    /// Number of simulation iterations (`0..=MAX_LAYOUT_ITERATIONS`).
    pub iterations: usize,
    /// Target layout width in logical coordinates.
    pub width: f64,
    /// Target layout height in logical coordinates.
    pub height: f64,
    /// Preferred spring length between connected nodes.
    pub ideal_edge_length: f64,
    /// Pairwise repulsive force constant.
    pub repulsion_strength: f64,
    /// Spring attraction constant along edges.
    pub attraction_strength: f64,
    /// Gentle pull toward origin keeping disconnected components centered.
    pub gravity: f64,
    /// Velocity/step damping factor in `(0.0, 1.0]`.
    pub damping: f64,
    /// Maximum coordinate displacement per iteration.
    pub max_displacement: f64,
    /// Deterministic seed used when placing nodes without initial coordinates.
    pub seed: u64,
}

impl Default for ForceLayoutConfig {
    fn default() -> Self {
        Self {
            iterations: 80,
            width: 1200.0,
            height: 800.0,
            ideal_edge_length: 120.0,
            repulsion_strength: 12_000.0,
            attraction_strength: 0.06,
            gravity: 0.02,
            damping: 0.85,
            max_displacement: 60.0,
            seed: 0xA71A_5000_0000_0001,
        }
    }
}

impl ForceLayoutConfig {
    /// Validates layout configuration bounds and finiteness.
    pub fn validate(&self) -> AtlasResult<()> {
        if self.iterations > MAX_LAYOUT_ITERATIONS {
            return Err(AtlasError::Validation(format!(
                "layout iterations ({}) exceed maximum ({MAX_LAYOUT_ITERATIONS})",
                self.iterations
            )));
        }
        if !self.width.is_finite() || self.width <= 0.0 {
            return Err(AtlasError::Validation(
                "layout width must be finite and > 0".to_owned(),
            ));
        }
        if !self.height.is_finite() || self.height <= 0.0 {
            return Err(AtlasError::Validation(
                "layout height must be finite and > 0".to_owned(),
            ));
        }
        if !self.ideal_edge_length.is_finite() || self.ideal_edge_length <= 0.0 {
            return Err(AtlasError::Validation(
                "ideal_edge_length must be finite and > 0".to_owned(),
            ));
        }
        if !self.repulsion_strength.is_finite() || self.repulsion_strength < 0.0 {
            return Err(AtlasError::Validation(
                "repulsion_strength must be finite and >= 0".to_owned(),
            ));
        }
        if !self.attraction_strength.is_finite() || self.attraction_strength < 0.0 {
            return Err(AtlasError::Validation(
                "attraction_strength must be finite and >= 0".to_owned(),
            ));
        }
        if !self.gravity.is_finite() || self.gravity < 0.0 {
            return Err(AtlasError::Validation(
                "gravity must be finite and >= 0".to_owned(),
            ));
        }
        if !self.damping.is_finite() || self.damping <= 0.0 || self.damping > 1.0 {
            return Err(AtlasError::Validation(
                "damping must be finite and within (0.0, 1.0]".to_owned(),
            ));
        }
        if !self.max_displacement.is_finite() || self.max_displacement <= 0.0 {
            return Err(AtlasError::Validation(
                "max_displacement must be finite and > 0".to_owned(),
            ));
        }
        Ok(())
    }
}

/// Rectangular 2D camera viewport used for offscreen culling.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ViewportRect {
    /// Left bound in graph world coordinates.
    pub min_x: f64,
    /// Top bound in graph world coordinates.
    pub min_y: f64,
    /// Right bound in graph world coordinates.
    pub max_x: f64,
    /// Bottom bound in graph world coordinates.
    pub max_y: f64,
    /// Active zoom factor (`> 0.0`).
    pub zoom: f64,
}

impl ViewportRect {
    /// Validates finite bounds, non-inverted rectangle, and positive zoom.
    pub fn validate(&self) -> AtlasResult<()> {
        if !self.min_x.is_finite()
            || !self.min_y.is_finite()
            || !self.max_x.is_finite()
            || !self.max_y.is_finite()
        {
            return Err(AtlasError::Validation(
                "viewport bounds must be finite".to_owned(),
            ));
        }
        if self.min_x > self.max_x || self.min_y > self.max_y {
            return Err(AtlasError::Validation(
                "viewport min bounds must not exceed max bounds".to_owned(),
            ));
        }
        if !self.zoom.is_finite() || self.zoom <= 0.0 {
            return Err(AtlasError::Validation(
                "viewport zoom must be finite and > 0".to_owned(),
            ));
        }
        Ok(())
    }

    /// Returns `true` if `(x, y)` lies inside the inclusive viewport rectangle.
    #[must_use]
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x.is_finite()
            && y.is_finite()
            && x >= self.min_x
            && x <= self.max_x
            && y >= self.min_y
            && y <= self.max_y
    }

    #[must_use]
    fn center(&self) -> (f64, f64) {
        (
            (self.min_x + self.max_x) * 0.5,
            (self.min_y + self.max_y) * 0.5,
        )
    }
}

/// Culled, progressively capped subgraph ready for 2D UI rendering.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VisibleSubgraph {
    /// Visible node positions (at most `max_nodes`).
    pub nodes: Vec<NodePosition2D>,
    /// Edges whose endpoints are both present in `nodes`.
    pub edges: Vec<GraphEdge>,
    /// Total number of nodes inside the viewport prior to progressive truncation.
    pub total_nodes: usize,
    /// `true` if `total_nodes > max_nodes`.
    pub truncated: bool,
}

/// Computes deterministic 2D node positions using a bounded force-directed simulation.
///
/// Reuses any finite initial coordinates from `initial` for incremental stability and
/// places new nodes along a deterministic seeded golden-angle spiral.
pub fn compute_layout_2d(
    nodes: &[GraphNode],
    edges: &[GraphEdge],
    initial: Option<&GraphLayoutSnapshot>,
    config: &ForceLayoutConfig,
) -> AtlasResult<Vec<NodePosition2D>> {
    config.validate()?;

    if nodes.is_empty() {
        return Ok(Vec::new());
    }

    let mut initial_map: HashMap<NodeId, (f64, f64)> = HashMap::new();
    if let Some(snap) = initial {
        if !snap.pan_x.is_finite()
            || !snap.pan_y.is_finite()
            || !snap.zoom.is_finite()
            || snap.zoom <= 0.0
        {
            return Err(AtlasError::Validation(
                "initial layout snapshot contains non-finite pan or invalid zoom".to_owned(),
            ));
        }
        for pos in &snap.positions {
            if !pos.x.is_finite() || !pos.y.is_finite() {
                return Err(AtlasError::Validation(
                    "initial layout snapshot contains non-finite node coordinates".to_owned(),
                ));
            }
            initial_map.insert(pos.node_id, (pos.x, pos.y));
        }
    }

    let n = nodes.len();
    let mut index_by_id: HashMap<NodeId, usize> = HashMap::with_capacity(n);
    let mut pos_x = vec![0.0_f64; n];
    let mut pos_y = vec![0.0_f64; n];

    let max_radius = (config.width.min(config.height) * 0.42).max(1.0);
    let golden_angle = std::f64::consts::PI * (3.0 - 5.0_f64.sqrt());
    let seed_angle = ((config.seed % 3600) as f64) * (std::f64::consts::TAU / 3600.0);

    for (i, node) in nodes.iter().enumerate() {
        index_by_id.insert(node.id, i);
        if let Some(&(x, y)) = initial_map.get(&node.id) {
            pos_x[i] = x;
            pos_y[i] = y;
        } else if n == 1 {
            pos_x[i] = 0.0;
            pos_y[i] = 0.0;
        } else {
            let frac = ((i + 1) as f64 / (n as f64)).sqrt();
            let radius = max_radius * frac;
            let theta = seed_angle + (i as f64) * golden_angle;
            pos_x[i] = radius * theta.cos();
            pos_y[i] = radius * theta.sin();
        }
    }

    if n == 1 || config.iterations == 0 {
        return Ok(nodes
            .iter()
            .enumerate()
            .map(|(i, node)| NodePosition2D {
                node_id: node.id,
                x: pos_x[i],
                y: pos_y[i],
            })
            .collect());
    }

    // Resolve edge pairs to indices once up front
    let edge_pairs: Vec<(usize, usize)> = edges
        .iter()
        .filter_map(|e| {
            let s = *index_by_id.get(&e.source)?;
            let t = *index_by_id.get(&e.target)?;
            if s == t {
                None
            } else {
                Some((s, t))
            }
        })
        .collect();

    let mut disp_x = vec![0.0_f64; n];
    let mut disp_y = vec![0.0_f64; n];
    let use_spatial_grid = n > 200;
    let cell_size = (config.ideal_edge_length * 2.5).max(1.0);

    for iter in 0..config.iterations {
        disp_x.fill(0.0);
        disp_y.fill(0.0);

        // 1. Repulsive forces (exact for small/medium graphs, spatial-grid neighborhood for large graphs)
        if !use_spatial_grid {
            for i in 0..n {
                for j in (i + 1)..n {
                    apply_repulsion(
                        i,
                        j,
                        &pos_x,
                        &pos_y,
                        &mut disp_x,
                        &mut disp_y,
                        config.repulsion_strength,
                    );
                }
            }
        } else {
            let mut grid: HashMap<(i64, i64), Vec<usize>> = HashMap::with_capacity(n);
            for i in 0..n {
                let cx = (pos_x[i] / cell_size).floor() as i64;
                let cy = (pos_y[i] / cell_size).floor() as i64;
                grid.entry((cx, cy)).or_default().push(i);
            }
            for (&(cx, cy), bucket) in &grid {
                for idx_a in 0..bucket.len() {
                    let i = bucket[idx_a];
                    // Same cell pairs
                    for &j in &bucket[(idx_a + 1)..] {
                        apply_repulsion(
                            i,
                            j,
                            &pos_x,
                            &pos_y,
                            &mut disp_x,
                            &mut disp_y,
                            config.repulsion_strength,
                        );
                    }
                    // Neighbor cells (only half-neighborhood to avoid double counting)
                    for (dx, dy) in [(1, 0), (-1, 1), (0, 1), (1, 1)] {
                        if let Some(other) = grid.get(&(cx + dx, cy + dy)) {
                            for &j in other {
                                apply_repulsion(
                                    i,
                                    j,
                                    &pos_x,
                                    &pos_y,
                                    &mut disp_x,
                                    &mut disp_y,
                                    config.repulsion_strength,
                                );
                            }
                        }
                    }
                }
            }
        }

        // 2. Attractive spring forces along edges
        for &(s, t) in &edge_pairs {
            let dx = pos_x[t] - pos_x[s];
            let dy = pos_y[t] - pos_y[s];
            let dist = (dx * dx + dy * dy).sqrt().max(1e-4);
            let delta = dist - config.ideal_edge_length;
            let force = config.attraction_strength * delta;
            let fx = (dx / dist) * force;
            let fy = (dy / dist) * force;
            disp_x[s] += fx;
            disp_y[s] += fy;
            disp_x[t] -= fx;
            disp_y[t] -= fy;
        }

        // 3. Mild gravity toward origin & cooled displacement integration
        let progress = (iter as f64) / (config.iterations as f64);
        let cooling = (1.0 - progress * 0.75).max(0.15);
        let step_cap = config.max_displacement * cooling;

        for i in 0..n {
            disp_x[i] -= pos_x[i] * config.gravity;
            disp_y[i] -= pos_y[i] * config.gravity;

            let mag = (disp_x[i] * disp_x[i] + disp_y[i] * disp_y[i]).sqrt();
            if mag > 1e-9 && mag.is_finite() {
                let step = (mag * config.damping).min(step_cap);
                pos_x[i] += (disp_x[i] / mag) * step;
                pos_y[i] += (disp_y[i] / mag) * step;
            }
        }
    }

    let mut out = Vec::with_capacity(n);
    for (i, node) in nodes.iter().enumerate() {
        let x = pos_x[i];
        let y = pos_y[i];
        if !x.is_finite() || !y.is_finite() {
            return Err(AtlasError::Internal(
                "layout solver produced non-finite coordinates".to_owned(),
            ));
        }
        out.push(NodePosition2D {
            node_id: node.id,
            x,
            y,
        });
    }

    Ok(out)
}

fn apply_repulsion(
    i: usize,
    j: usize,
    pos_x: &[f64],
    pos_y: &[f64],
    disp_x: &mut [f64],
    disp_y: &mut [f64],
    strength: f64,
) {
    let mut dx = pos_x[i] - pos_x[j];
    let mut dy = pos_y[i] - pos_y[j];
    let mut dist_sq = dx * dx + dy * dy;
    if dist_sq < 1e-6 {
        // Deterministic micro-separation when two nodes coincide
        dx = if i < j { 1e-3 } else { -1e-3 };
        dy = 1e-3;
        dist_sq = dx * dx + dy * dy;
    }
    let dist = dist_sq.sqrt();
    let force = (strength / dist_sq).min(strength);
    let fx = (dx / dist) * force;
    let fy = (dy / dist) * force;
    disp_x[i] += fx;
    disp_y[i] += fy;
    disp_x[j] -= fx;
    disp_y[j] -= fy;
}

/// Filters node positions and edges to the active 2D viewport with a progressive node cap.
pub fn select_visible_subgraph(
    positions: &[NodePosition2D],
    edges: &[GraphEdge],
    viewport: &ViewportRect,
    max_nodes: usize,
) -> AtlasResult<VisibleSubgraph> {
    viewport.validate()?;
    if max_nodes == 0 {
        return Err(AtlasError::Validation(
            "max_nodes for progressive viewport rendering must be >= 1".to_owned(),
        ));
    }

    let mut visible: Vec<NodePosition2D> = positions
        .iter()
        .copied()
        .filter(|pos| viewport.contains(pos.x, pos.y))
        .collect();

    let total_nodes = visible.len();
    let truncated = total_nodes > max_nodes;

    if truncated {
        let (cx, cy) = viewport.center();
        visible.sort_by(|a, b| {
            let da = (a.x - cx).powi(2) + (a.y - cy).powi(2);
            let db = (b.x - cx).powi(2) + (b.y - cy).powi(2);
            da.total_cmp(&db).then_with(|| a.node_id.cmp(&b.node_id))
        });
        visible.truncate(max_nodes);
    }

    let visible_ids: HashSet<NodeId> = visible.iter().map(|p| p.node_id).collect();
    let visible_edges: Vec<GraphEdge> = edges
        .iter()
        .filter(|e| visible_ids.contains(&e.source) && visible_ids.contains(&e.target))
        .cloned()
        .collect();

    Ok(VisibleSubgraph {
        nodes: visible,
        edges: visible_edges,
        total_nodes,
        truncated,
    })
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use atlas_core::EdgeId;

    use crate::{EdgeKind, EdgeOrigin, NodeKind};

    use super::*;

    fn make_node(idx: usize) -> GraphNode {
        GraphNode {
            id: NodeId::new(),
            kind: NodeKind::Note,
            title: format!("Node {idx}"),
            file_id: None,
            created_at: Utc::now(),
        }
    }

    fn make_edge(source: NodeId, target: NodeId) -> GraphEdge {
        GraphEdge {
            id: EdgeId::new(),
            source,
            target,
            kind: EdgeKind::Related,
            origin: EdgeOrigin::Manual,
            created_at: Utc::now(),
        }
    }

    #[test]
    fn compute_layout_is_deterministic_finite_and_handles_empty_and_single_node() {
        let cfg = ForceLayoutConfig::default();
        assert!(compute_layout_2d(&[], &[], None, &cfg)
            .expect("empty")
            .is_empty());

        let one = vec![make_node(0)];
        let pos1 = compute_layout_2d(&one, &[], None, &cfg).expect("single");
        assert_eq!(pos1.len(), 1);
        assert!(pos1[0].x.is_finite() && pos1[0].y.is_finite());

        let nodes: Vec<GraphNode> = (0..12).map(make_node).collect();
        let edges: Vec<GraphEdge> = (0..11)
            .map(|i| make_edge(nodes[i].id, nodes[i + 1].id))
            .collect();

        let run_a = compute_layout_2d(&nodes, &edges, None, &cfg).expect("run a");
        let run_b = compute_layout_2d(&nodes, &edges, None, &cfg).expect("run b");
        assert_eq!(run_a, run_b);
        assert!(run_a.iter().all(|p| p.x.is_finite() && p.y.is_finite()));
    }

    #[test]
    fn large_500_node_layout_and_progressive_viewport_culling() {
        let nodes: Vec<GraphNode> = (0..500).map(make_node).collect();
        let edges: Vec<GraphEdge> = (0..499)
            .map(|i| make_edge(nodes[i].id, nodes[i + 1].id))
            .collect();

        let cfg = ForceLayoutConfig {
            iterations: 30,
            ..ForceLayoutConfig::default()
        };
        let positions = compute_layout_2d(&nodes, &edges, None, &cfg).expect("500-node layout");
        assert_eq!(positions.len(), 500);
        assert!(positions.iter().all(|p| p.x.is_finite() && p.y.is_finite()));

        // Wide viewport containing all nodes with progressive cap of 100
        let wide = ViewportRect {
            min_x: -100_000.0,
            min_y: -100_000.0,
            max_x: 100_000.0,
            max_y: 100_000.0,
            zoom: 1.0,
        };
        let sub = select_visible_subgraph(&positions, &edges, &wide, 100).expect("cull");
        assert_eq!(sub.total_nodes, 500);
        assert_eq!(sub.nodes.len(), 100);
        assert!(sub.truncated);

        let retained: HashSet<NodeId> = sub.nodes.iter().map(|n| n.node_id).collect();
        assert!(sub
            .edges
            .iter()
            .all(|e| retained.contains(&e.source) && retained.contains(&e.target)));
    }

    #[test]
    fn rejects_invalid_config_viewport_and_nan_initial_snapshot() {
        let bad_cfg = ForceLayoutConfig {
            damping: 0.0,
            ..ForceLayoutConfig::default()
        };
        assert!(matches!(
            compute_layout_2d(&[], &[], None, &bad_cfg),
            Err(AtlasError::Validation(_))
        ));

        let node = make_node(0);
        let nan_snap = GraphLayoutSnapshot {
            pan_x: 0.0,
            pan_y: 0.0,
            zoom: 1.0,
            positions: vec![NodePosition2D {
                node_id: node.id,
                x: f64::NAN,
                y: 0.0,
            }],
        };
        assert!(matches!(
            compute_layout_2d(&[node], &[], Some(&nan_snap), &ForceLayoutConfig::default()),
            Err(AtlasError::Validation(_))
        ));

        let bad_vp = ViewportRect {
            min_x: 10.0,
            min_y: 0.0,
            max_x: 5.0,
            max_y: 10.0,
            zoom: 1.0,
        };
        assert!(matches!(
            select_visible_subgraph(&[], &[], &bad_vp, 10),
            Err(AtlasError::Validation(_))
        ));

        let zero_zoom = ViewportRect {
            min_x: 0.0,
            min_y: 0.0,
            max_x: 10.0,
            max_y: 10.0,
            zoom: 0.0,
        };
        assert!(matches!(
            select_visible_subgraph(&[], &[], &zero_zoom, 10),
            Err(AtlasError::Validation(_))
        ));
    }
}
