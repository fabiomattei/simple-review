//! Map → Changes: the functions a commit changed, in reading-group columns, with arrows for
//! the calls between them and, faded, code the commit did not touch that calls them.

use std::collections::HashMap;

use egui::{Color32, Rect, RichText, Sense, Ui, pos2, vec2};
use review_core::laravel::reading_order::{ReadingGroup, group_of};
use review_core::symbols::{ChangedSymbol, SymbolChange};

use super::graph_canvas::{self, Graph, GraphEdge, GraphNode};
use super::{Action, Palette, palette, theme};
use crate::state::Pending;

/// Where clicking a box goes: the parent's version (`old`) or the commit's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub old: bool,
    pub path: String,
    pub line: u32,
}

/// A box before layout.
struct Spec {
    group: ReadingGroup,
    node: GraphNode,
    target: Target,
}

const NODE_W: f32 = 240.0;
const NODE_H: f32 = 46.0;
const GAP_X: f32 = 90.0;
const GAP_Y: f32 = 14.0;
/// Larger diagrams stop being readable; the rest is counted instead.
const MAX_NODES: usize = 40;

pub fn show(ui: &mut Ui, changes: Option<&Pending<std::sync::Arc<Vec<ChangedSymbol>>>>, scene: &mut Rect, actions: &mut Vec<Action>) {
    let changes = match changes {
        None | Some(Err(None)) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Finding changed functions and their callers…");
            });
            return;
        }
        Some(Err(Some(e))) => {
            ui.colored_label(ui.visuals().error_fg_color, e);
            return;
        }
        Some(Ok(changes)) => changes,
    };
    if changes.is_empty() {
        ui.weak("No PHP functions or methods changed in this commit.");
        return;
    }
    let pal = palette(ui);
    let (graph, targets, hidden) = build(changes, &pal);
    legend(ui, changes, hidden, &pal);
    ui.add_space(4.0);
    if let Some(i) = graph_canvas::show(ui, scene, &graph) {
        let t = targets[i].clone();
        actions.push(Action::OpenMapTarget { old: t.old, path: t.path, line: t.line });
    }
}

/// The diagram, where each box leads, and how many boxes did not fit.
fn build(changes: &[ChangedSymbol], pal: &Palette) -> (Graph, Vec<Target>, usize) {
    let mut specs: Vec<Spec> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    let mut edges = Vec::new();
    let mut hidden = 0;
    for c in changes {
        if specs.len() >= MAX_NODES {
            hidden += 1;
            continue;
        }
        by_key.insert(c.symbol.fqn.clone(), specs.len());
        specs.push(changed_spec(c, pal));
    }
    for c in changes {
        let Some(&callee) = by_key.get(&c.symbol.fqn) else { continue };
        let breaking = matches!(c.change, SymbolChange::SignatureChanged | SymbolChange::Removed);
        for caller in &c.callers {
            let key = caller.within.clone().unwrap_or_else(|| format!("{}:{}", caller.path, caller.line + 1));
            let from = match by_key.get(&key) {
                Some(&i) => i,
                None if !caller.touched && specs.len() < MAX_NODES => {
                    by_key.insert(key.clone(), specs.len());
                    specs.push(caller_spec(&key, caller, breaking, pal));
                    specs.len() - 1
                }
                None => {
                    hidden += usize::from(!caller.touched);
                    continue;
                }
            };
            if from != callee {
                let colour = if breaking && !caller.touched { pal.warn } else { pal.weak };
                edges.push(GraphEdge { from, to: callee, dashed: !caller.certain, colour });
            }
        }
    }
    let (graph, targets) = layout(specs, edges);
    (graph, targets, hidden)
}

fn changed_spec(c: &ChangedSymbol, pal: &Palette) -> Spec {
    let untouched = c.callers.iter().filter(|k| !k.touched).count();
    let mut subtitle = change_label(c.change).to_string();
    if untouched > 0 {
        subtitle.push_str(&format!(" · {untouched} untouched caller(s)"));
    }
    let tooltip = format!("{}\n{}:{}\n{}\nClick to open", c.symbol.fqn, c.path, c.symbol.first_line + 1, c.symbol.signature);
    Spec {
        group: group_of(&c.path, false),
        node: GraphNode { rect: Rect::NOTHING, title: short_name(&c.symbol.fqn), subtitle, colour: change_colour(c.change, pal), muted: false, tooltip },
        target: Target { old: c.change == SymbolChange::Removed, path: c.path.clone(), line: c.symbol.first_line },
    }
}

fn caller_spec(key: &str, caller: &review_core::symbols::Caller, breaking: bool, pal: &Palette) -> Spec {
    let subtitle = if breaking { "⚠ not updated by this commit" } else { "not changed by this commit" };
    let certainty = if caller.certain { "" } else { "\nMatched by name only: the receiver's type is unknown" };
    let tooltip = format!("{key}\n{}:{}\n{}{certainty}\nClick to open", caller.path, caller.line + 1, caller.context);
    Spec {
        group: group_of(&caller.path, false),
        node: GraphNode {
            rect: Rect::NOTHING,
            title: short_name(key),
            subtitle: subtitle.to_string(),
            colour: if breaking { pal.warn } else { pal.weak },
            muted: true,
            tooltip,
        },
        target: Target { old: false, path: caller.path.clone(), line: caller.line },
    }
}

/// Columns by reading group, boxes stacked in order inside each.
fn layout(specs: Vec<Spec>, edges: Vec<GraphEdge>) -> (Graph, Vec<Target>) {
    let mut groups: Vec<ReadingGroup> = specs.iter().map(|s| s.group).collect();
    groups.sort();
    groups.dedup();
    let mut rows = vec![0usize; groups.len()];
    let mut graph = Graph { edges, ..Default::default() };
    for (col, group) in groups.iter().enumerate() {
        graph.headers.push((pos2(col as f32 * (NODE_W + GAP_X), -26.0), group.label().to_string()));
    }
    let mut targets = Vec::with_capacity(specs.len());
    for mut spec in specs {
        let col = groups.iter().position(|g| *g == spec.group).unwrap_or(0);
        let min = pos2(col as f32 * (NODE_W + GAP_X), rows[col] as f32 * (NODE_H + GAP_Y));
        rows[col] += 1;
        spec.node.rect = Rect::from_min_size(min, vec2(NODE_W, NODE_H));
        graph.nodes.push(spec.node);
        targets.push(spec.target);
    }
    (graph, targets)
}

fn legend(ui: &mut Ui, changes: &[ChangedSymbol], hidden: usize, pal: &Palette) {
    let untouched: usize = changes.iter().map(|c| c.callers.iter().filter(|k| !k.touched).count()).sum();
    let muted = theme::chrome(ui).muted;
    ui.label(RichText::new(format!("{} changed function(s) · {untouched} call(s) from untouched code", changes.len())).color(muted));
    ui.horizontal_wrapped(|ui| {
        let kinds = [SymbolChange::Added, SymbolChange::SignatureChanged, SymbolChange::BodyChanged, SymbolChange::Removed];
        let mut items: Vec<(Color32, &str)> = kinds.iter().map(|&k| (change_colour(k, pal), change_label(k))).collect();
        items.push((pal.weak, "Untouched caller (faded)"));
        for (colour, label) in items {
            let (swatch, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().rect_filled(swatch, 2.0, colour);
            ui.label(RichText::new(label).small());
            ui.add_space(6.0);
        }
        ui.label(RichText::new("- - - matched by name only").small().color(muted));
        if hidden > 0 {
            ui.label(RichText::new(format!("· {hidden} more not shown")).small().color(pal.warn));
        }
    });
}

pub fn change_label(change: SymbolChange) -> &'static str {
    match change {
        SymbolChange::Added => "Added",
        SymbolChange::Removed => "Removed",
        SymbolChange::SignatureChanged => "Signature changed",
        SymbolChange::BodyChanged => "Body changed",
    }
}

pub fn change_colour(change: SymbolChange, pal: &Palette) -> Color32 {
    match change {
        SymbolChange::Added => pal.status(review_core::git::ChangeStatus::Added),
        SymbolChange::Removed => pal.status(review_core::git::ChangeStatus::Deleted),
        SymbolChange::SignatureChanged => pal.warn,
        SymbolChange::BodyChanged => pal.accent,
    }
}

/// `App\Services\InvoiceService::total` → `InvoiceService::total()`.
fn short_name(fqn: &str) -> String {
    let short = fqn.rsplit('\\').next().unwrap_or(fqn);
    if short.contains(':') && !short.contains("::") { short.to_string() } else { format!("{short}()") }
}
