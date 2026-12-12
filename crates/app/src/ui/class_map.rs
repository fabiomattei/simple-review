//! Map → Class: a class in the middle, what it inherits from above, what extends it below and
//! the files that use it on the right. Anything in a file this commit changed is highlighted.

use std::collections::{HashMap, HashSet};

use egui::{Rect, RichText, Ui, pos2, vec2};
use review_core::symbols::Located;
use review_core::symbols::hierarchy::ClassNeighbourhood;

use super::change_map::Target;
use super::graph_canvas::{self, Graph, GraphEdge, GraphNode};
use super::{Action, Palette, palette, theme};
use crate::state::ClassMapState;

pub struct ClassInput<'a> {
    pub state: Option<&'a ClassMapState>,
    /// Paths changed by the selected commit.
    pub changed_paths: HashSet<&'a str>,
    /// The class was looked up in the parent's version.
    pub old: bool,
}

const NODE_W: f32 = 230.0;
const NODE_H: f32 = 46.0;
const GAP_X: f32 = 30.0;
const GAP_Y: f32 = 60.0;
/// More boxes than this in a row stop being readable; the rest is counted.
const MAX_ROW: usize = 12;

pub fn show(ui: &mut Ui, input: &ClassInput<'_>, scene: &mut Rect, actions: &mut Vec<Action>) {
    ui.horizontal(|ui| {
        if ui.button("Use cursor").on_hover_text("Show the class at the cursor in the diff").clicked() {
            actions.push(Action::ClassMapFromCursor);
        }
        if let Some(state) = input.state {
            ui.label(RichText::new(format!("in {}", state.version.label)).color(theme::chrome(ui).muted));
        }
    });
    let n = match input.state.map(|s| &s.result) {
        None => {
            ui.weak("Click a line in the diff (on a class name, or inside a class), then press Use cursor.");
            return;
        }
        Some(Err(None)) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Finding the class and its neighbours…");
            });
            return;
        }
        Some(Err(Some(e))) => {
            ui.colored_label(ui.visuals().error_fg_color, e);
            return;
        }
        Some(Ok(None)) => {
            ui.weak("There is no class at the cursor.");
            return;
        }
        Some(Ok(Some(n))) => n,
    };
    let (graph, targets, hidden) = build(n, input, &palette(ui));
    let note = if hidden > 0 { format!(" · {hidden} more not shown") } else { String::new() };
    let summary = format!("{} ancestor(s) · {} subclass(es) · used in {} file(s){note}", n.ancestors.len(), n.children.len(), n.users.len());
    ui.label(RichText::new(summary).small().color(theme::chrome(ui).muted));
    if let Some(Some(t)) = graph_canvas::show(ui, scene, &graph).map(|i| targets[i].clone()) {
        actions.push(Action::OpenMapTarget { old: t.old, path: t.path, line: t.line });
    }
}

/// Lay out a row of boxes centred under x = 0, at height `y`.
fn row_rects(count: usize, y: f32) -> impl Iterator<Item = Rect> {
    let width = count as f32 * (NODE_W + GAP_X) - GAP_X;
    (0..count).map(move |i| Rect::from_min_size(pos2(-width / 2.0 + i as f32 * (NODE_W + GAP_X), y), vec2(NODE_W, NODE_H)))
}

fn build(n: &ClassNeighbourhood, input: &ClassInput<'_>, pal: &Palette) -> (Graph, Vec<Option<Target>>, usize) {
    let mut graph = Graph { vertical: true, ..Default::default() };
    let mut targets = Vec::new();
    let mut hidden = 0;
    let node = |l: &Located, rect: Rect, subtitle: String, emphasis: bool| {
        let changed = input.changed_paths.contains(l.path.as_str());
        let subtitle = if changed { format!("{subtitle} · changed in this commit") } else { subtitle };
        let colour = if emphasis { pal.accent } else if changed { pal.warn } else { pal.weak };
        let tooltip = format!("{}\n{}:{}\nClick to open", l.symbol.fqn, l.path, l.symbol.first_line + 1);
        let title = l.symbol.fqn.rsplit('\\').next().unwrap_or(&l.symbol.fqn).to_string();
        let target = Target { old: input.old, path: l.path.clone(), line: l.symbol.first_line };
        (GraphNode { rect, title, subtitle, colour, muted: !emphasis && !changed, tooltip }, Some(target))
    };
    let center = Rect::from_min_size(pos2(-NODE_W / 2.0, 0.0), vec2(NODE_W, NODE_H));
    let (class_node, class_target) = node(&n.class, center, n.class.symbol.kind.label().to_string(), true);
    graph.nodes.push(class_node);
    targets.push(class_target);

    // Ancestors: one row per depth above the class; an arrow from each box to each supertype it names.
    let mut names: Vec<(usize, Vec<String>)> = vec![(0, n.class.symbol.supertypes.clone())];
    let mut boxes: HashMap<String, usize> = HashMap::new();
    let max_depth = n.ancestors.iter().map(|a| a.depth).max().unwrap_or(0);
    for depth in 1..=max_depth {
        let row: Vec<_> = n.ancestors.iter().filter(|a| a.depth == depth).collect();
        hidden += row.len().saturating_sub(MAX_ROW);
        for (a, rect) in row.iter().take(MAX_ROW).zip(row_rects(row.len().min(MAX_ROW), -(depth as f32) * (NODE_H + GAP_Y))) {
            let (node, target) = match &a.location {
                Some(l) => node(l, rect, l.symbol.kind.label().to_string(), false),
                None => {
                    let title = a.fqn.rsplit('\\').next().unwrap_or(&a.fqn).to_string();
                    let tooltip = format!("{}\nNot in this repository (framework or vendor code)", a.fqn);
                    (GraphNode { rect, title, subtitle: "outside the repository".into(), colour: pal.weak, muted: true, tooltip }, None)
                }
            };
            boxes.insert(a.fqn.to_ascii_lowercase(), graph.nodes.len());
            names.push((graph.nodes.len(), a.location.as_ref().map(|l| l.symbol.supertypes.clone()).unwrap_or_default()));
            graph.nodes.push(node);
            targets.push(target);
        }
    }
    for (from, supertypes) in &names {
        for to in supertypes.iter().filter_map(|s| boxes.get(&s.to_ascii_lowercase())) {
            graph.edges.push(GraphEdge { from: *from, to: *to, dashed: false, colour: pal.weak });
        }
    }

    // Subclasses below, users to the right.
    hidden += n.children.len().saturating_sub(MAX_ROW);
    for (c, rect) in n.children.iter().take(MAX_ROW).zip(row_rects(n.children.len().min(MAX_ROW), NODE_H + GAP_Y)) {
        let (node, target) = node(c, rect, format!("extends {}", n.class.symbol.name), false);
        graph.nodes.push(node);
        targets.push(target);
        graph.edges.push(GraphEdge { from: graph.nodes.len() - 1, to: 0, dashed: false, colour: pal.weak });
    }
    // Right of the subclass row, the widest row that shares its height.
    let users_x = n.children.len().clamp(1, MAX_ROW) as f32 * (NODE_W + GAP_X) / 2.0 + GAP_Y;
    hidden += n.users.len().saturating_sub(MAX_ROW);
    for (i, (path, count)) in n.users.iter().take(MAX_ROW).enumerate() {
        let rect = Rect::from_min_size(pos2(users_x, i as f32 * (NODE_H + 10.0)), vec2(NODE_W, NODE_H));
        let changed = input.changed_paths.contains(path.as_str());
        let subtitle = format!("{count} reference(s){}", if changed { " · changed in this commit" } else { "" });
        let title = path.rsplit('/').next().unwrap_or(path).to_string();
        let colour = if changed { pal.warn } else { pal.weak };
        graph.nodes.push(GraphNode { rect, title, subtitle, colour, muted: !changed, tooltip: format!("{path}\nUses {}", n.class.symbol.fqn) });
        targets.push(Some(Target { old: input.old, path: path.clone(), line: 0 }));
        graph.edges.push(GraphEdge { from: graph.nodes.len() - 1, to: 0, dashed: false, colour: pal.weak });
    }
    graph.headers.push((pos2(users_x, -26.0), "Used in".into()));
    (graph, targets, hidden)
}
