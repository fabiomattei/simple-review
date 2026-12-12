//! Map → Request: pick a route and see the path its request takes, from the controller
//! method through the calls it makes. Steps the commit changed are highlighted.

use std::collections::HashMap;

use egui::{Align, Layout, Rect, RichText, ScrollArea, Ui, pos2, vec2};
use review_core::laravel::request_flow::FlowStep;
use review_core::laravel::routes::{RouteAction, RouteDef};
use review_core::symbols::{ChangedSymbol, SymbolChange};

use super::change_map::{Target, change_colour, change_label};
use super::graph_canvas::{self, Graph, GraphEdge, GraphNode};
use super::{Action, Palette, palette, theme};
use crate::state::{Pending, RequestData};

pub struct RequestInput<'a> {
    pub data: Option<&'a Pending<std::sync::Arc<RequestData>>>,
    /// Changed functions, once known, to highlight them.
    pub changes: Option<&'a [ChangedSymbol]>,
    /// The selected route, when it belongs to this diff.
    pub route: Option<usize>,
}

// Compact, so a typical chain (route, controller, two levels of calls) fits beside the list.
const NODE_W: f32 = 220.0;
const NODE_H: f32 = 46.0;
const GAP_X: f32 = 50.0;
const GAP_Y: f32 = 14.0;
const LIST_W: f32 = 260.0;

pub fn show(ui: &mut Ui, input: &RequestInput<'_>, filter: &mut String, scene: &mut Rect, actions: &mut Vec<Action>) {
    let data = match input.data {
        None | Some(Err(None)) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Reading routes and indexing symbols…");
            });
            return;
        }
        Some(Err(Some(e))) => {
            ui.colored_label(ui.visuals().error_fg_color, e);
            return;
        }
        Some(Ok(data)) => data,
    };
    if data.routes.is_empty() {
        ui.weak("No routes found in routes/*.php at this commit.");
        return;
    }
    let changed: HashMap<String, SymbolChange> =
        input.changes.unwrap_or_default().iter().map(|c| (c.symbol.fqn.to_ascii_lowercase(), c.change)).collect();
    let changed_steps: Vec<usize> = data
        .flows
        .iter()
        .map(|steps| steps.iter().filter(|s| changed.contains_key(&s.symbol.fqn.to_ascii_lowercase())).count())
        .collect();
    let height = ui.available_height();
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(vec2(LIST_W, height), Layout::top_down(Align::Min), |ui| {
            ui.set_width(LIST_W);
            route_list(ui, &data.routes, &changed_steps, input.route, filter, actions);
        });
        ui.separator();
        ui.allocate_ui_with_layout(ui.available_size(), Layout::top_down(Align::Min), |ui| {
            let route = input.route.and_then(|i| Some((data.routes.get(i)?, data.flows.get(i)?.as_slice())));
            diagram(ui, route, &changed, scene, actions);
        });
    });
}

/// Routes whose path the commit changed first, then the rest; filtered by text.
fn route_list(ui: &mut Ui, routes: &[RouteDef], changed_steps: &[usize], selected: Option<usize>, filter: &mut String, actions: &mut Vec<Action>) {
    theme::search_field(ui, filter, "Filter routes");
    let needle = filter.to_lowercase();
    let mut order: Vec<usize> = (0..routes.len())
        .filter(|&i| needle.is_empty() || format!("{} {}", routes[i].key(), routes[i].action.label()).to_lowercase().contains(&needle))
        .collect();
    order.sort_by_key(|&i| (changed_steps[i] == 0, i));
    let pal = palette(ui);
    ScrollArea::vertical().id_salt("map_routes").auto_shrink(false).show(ui, |ui| {
        for i in order {
            let r = &routes[i];
            let route = format!("{} /{}", r.methods.join("|"), r.uri.trim_start_matches('/'));
            let (text, hover) = match changed_steps[i] {
                0 => (RichText::new(format!("{route}\n{}", r.action.label())), "Show the path a request takes".to_string()),
                n => (
                    RichText::new(format!("● {route}\n{} · {n} changed step(s)", r.action.label())).color(pal.warn),
                    format!("This commit changed {n} function(s) on this request's path"),
                ),
            };
            if ui.selectable_label(selected == Some(i), text.small()).on_hover_text(hover).clicked() {
                actions.push(Action::MapRoute(i));
            }
        }
    });
}

fn diagram(
    ui: &mut Ui,
    route: Option<(&RouteDef, &[FlowStep])>,
    changed: &HashMap<String, SymbolChange>,
    scene: &mut Rect,
    actions: &mut Vec<Action>,
) {
    let Some((route, steps)) = route else {
        ui.weak("Pick a route to see the path a request takes. ● marks routes whose path this commit changed.");
        return;
    };
    if steps.is_empty() {
        let why = match &route.action {
            RouteAction::Controller { .. } => format!("{} is not in this commit's code.", route.action.label()),
            _ => "This route has no controller method (closure, view or redirect).".to_string(),
        };
        ui.weak(why);
        return;
    }
    ui.label(RichText::new("Faded steps are unchanged; coloured ones changed in this commit. Dashed: matched by name only.").small().color(theme::chrome(ui).muted));
    let (graph, targets) = build(route, steps, changed, &palette(ui));
    if let Some(Some(t)) = graph_canvas::show(ui, scene, &graph).map(|i| targets[i].clone()) {
        actions.push(Action::OpenMapTarget { old: t.old, path: t.path, line: t.line });
    }
}

/// The route as the first box, then each step in the column of its call depth.
fn build(route: &RouteDef, steps: &[FlowStep], changed: &HashMap<String, SymbolChange>, pal: &Palette) -> (Graph, Vec<Option<Target>>) {
    let mut graph = Graph::default();
    let mut targets = Vec::with_capacity(steps.len() + 1);
    let mut rows: Vec<usize> = Vec::new();
    let mut place = |column: usize| {
        if rows.len() <= column {
            rows.resize(column + 1, 0);
        }
        let min = pos2(column as f32 * (NODE_W + GAP_X), rows[column] as f32 * (NODE_H + GAP_Y));
        rows[column] += 1;
        Rect::from_min_size(min, vec2(NODE_W, NODE_H))
    };
    let title = format!("{} /{}", route.methods.join("|"), route.uri.trim_start_matches('/'));
    let tooltip = format!("{title}\n{}:{}\nmiddleware: {}", route.file, route.line + 1, route.middleware.join(", "));
    let subtitle = route.name.clone().unwrap_or_else(|| route.file.clone());
    graph.nodes.push(GraphNode { rect: place(0), title, subtitle, colour: pal.accent, muted: false, tooltip });
    targets.push((!route.file.is_empty()).then(|| Target { old: false, path: route.file.clone(), line: route.line }));
    for step in steps {
        let change = changed.get(&step.symbol.fqn.to_ascii_lowercase()).copied();
        let short = step.symbol.fqn.rsplit('\\').next().unwrap_or(&step.symbol.fqn);
        let subtitle = change.map_or("unchanged", change_label).to_string();
        let tooltip = format!("{}\n{}:{}\n{}\nClick to open", step.symbol.fqn, step.path, step.symbol.first_line + 1, step.symbol.signature);
        let colour = change.map_or(pal.weak, |c| change_colour(c, pal));
        let rect = place(step.depth as usize + 1);
        graph.nodes.push(GraphNode { rect, title: format!("{short}()"), subtitle, colour, muted: change.is_none(), tooltip });
        targets.push(Some(Target { old: false, path: step.path.clone(), line: step.symbol.first_line }));
        let from = step.caller.map_or(0, |c| c + 1);
        graph.edges.push(GraphEdge { from, to: graph.nodes.len() - 1, dashed: !step.certain, colour: pal.weak });
    }
    let labels = ["Route", "Controller", "Calls", "Calls (2)", "Calls (3)"];
    for (column, label) in labels.iter().enumerate().take(rows.len()) {
        graph.headers.push((pos2(column as f32 * (NODE_W + GAP_X), -26.0), label.to_string()));
    }
    (graph, targets)
}
