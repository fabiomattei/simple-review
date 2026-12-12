//! A pannable, zoomable diagram of boxes and arrows. Shared by the Map's diagrams; it knows
//! nothing about code, only about rectangles in diagram coordinates.

use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};

use super::{palette, theme};

pub struct GraphNode {
    /// Position and size in diagram coordinates.
    pub rect: Rect,
    pub title: String,
    pub subtitle: String,
    /// Identity colour: a strip on the box's left edge.
    pub colour: Color32,
    /// Context rather than part of the change: drawn faded.
    pub muted: bool,
    pub tooltip: String,
}

pub struct GraphEdge {
    pub from: usize,
    pub to: usize,
    /// For uncertain links.
    pub dashed: bool,
    pub colour: Color32,
}

#[derive(Default)]
pub struct Graph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
    /// Column headings: top-left position and text.
    pub headers: Vec<(Pos2, String)>,
    /// The diagram reads top to bottom (rows of boxes) rather than left to right (columns).
    pub vertical: bool,
}

/// Draw `graph` with pan (drag) and zoom (Cmd/Ctrl+scroll or pinch). `scene_rect` is the part in
/// view, kept by the caller between frames; `Rect::ZERO` fits the whole diagram.
/// Returns the node clicked this frame.
pub fn show(ui: &mut Ui, scene_rect: &mut Rect, graph: &Graph) -> Option<usize> {
    let mut clicked = None;
    // Never above 100%: text scaled up by the scene transform turns blurry.
    egui::Scene::new().zoom_range(0.2..=1.0).show(ui, scene_rect, |ui| {
        let bounds = graph.nodes.iter().fold(Rect::NOTHING, |b, n| b.union(n.rect));
        if bounds.is_positive() {
            ui.expand_to_include_rect(bounds.expand(40.0));
        }
        let muted = theme::chrome(ui).muted;
        for (pos, text) in &graph.headers {
            ui.painter().text(*pos, Align2::LEFT_TOP, text.to_uppercase(), theme::bold(11.0), muted);
        }
        for edge in &graph.edges {
            if let (Some(from), Some(to)) = (graph.nodes.get(edge.from), graph.nodes.get(edge.to)) {
                draw_edge(ui, from.rect, to.rect, edge, graph.vertical);
            }
        }
        for (i, node) in graph.nodes.iter().enumerate() {
            if draw_node(ui, i, node) {
                clicked = Some(i);
            }
        }
    });
    clicked
}

/// Returns true when the node was clicked.
fn draw_node(ui: &mut Ui, i: usize, node: &GraphNode) -> bool {
    let pal = palette(ui);
    let chrome = theme::chrome(ui);
    let response = ui.interact(node.rect, ui.id().with(("graph_node", i)), Sense::click());
    let fade = |c: Color32| if node.muted { c.gamma_multiply(0.55) } else { c };
    let painter = ui.painter_at(node.rect);
    painter.rect_filled(node.rect, 6.0, chrome.well);
    let border = if response.hovered() { Stroke::new(1.5, pal.accent) } else { Stroke::new(1.0, fade(pal.weak).gamma_multiply(0.5)) };
    painter.rect_stroke(node.rect, 6.0, border, egui::StrokeKind::Inside);
    let strip = Rect::from_min_size(node.rect.min, vec2(4.0, node.rect.height()));
    painter.rect_filled(strip, egui::CornerRadius { nw: 6, sw: 6, ne: 0, se: 0 }, fade(node.colour));
    let x = node.rect.min.x + 12.0;
    painter.text(pos2(x, node.rect.min.y + 7.0), Align2::LEFT_TOP, &node.title, FontId::monospace(12.0), fade(pal.text));
    painter.text(pos2(x, node.rect.min.y + 25.0), Align2::LEFT_TOP, &node.subtitle, FontId::proportional(11.0), pal.weak);
    let clicked = response.clicked();
    response.on_hover_text(&node.tooltip);
    clicked
}

/// A curved arrow from `from` to `to`: bulging out within one column, top to bottom between
/// rows of a vertical diagram, side to side otherwise.
fn draw_edge(ui: &Ui, from: Rect, to: Rect, edge: &GraphEdge, vertical: bool) {
    let same_column = (from.center().x - to.center().x).abs() < 1.0;
    let gap_x = (to.left() - from.right()).max(from.left() - to.right()).max(0.0);
    let gap_y = (to.top() - from.bottom()).max(from.top() - to.bottom()).max(0.0);
    let (start, end, bend) = if same_column {
        (from.right_center(), to.right_center(), vec2(60.0, 0.0))
    } else if vertical && gap_y > gap_x {
        let (start, end) = if to.center().y < from.center().y { (from.center_top(), to.center_bottom()) } else { (from.center_bottom(), to.center_top()) };
        (start, end, vec2(0.0, (end.y - start.y) / 2.0))
    } else if to.center().x > from.center().x {
        (from.right_center(), to.left_center(), vec2((to.left() - from.right()) / 2.0, 0.0))
    } else {
        (from.left_center(), to.right_center(), vec2((to.right() - from.left()) / 2.0, 0.0))
    };
    let (c1, c2) = if same_column { (start + bend, end + bend) } else { (start + bend, end - bend) };
    let points: Vec<Pos2> = (0..=24).map(|k| bezier(start, c1, c2, end, k as f32 / 24.0)).collect();
    let stroke = Stroke::new(1.5, edge.colour);
    if edge.dashed {
        ui.painter().extend(Shape::dashed_line(&points, stroke, 6.0, 4.0));
    } else {
        ui.painter().add(Shape::line(points.clone(), stroke));
    }
    let tip = points[points.len() - 1];
    let dir = (tip - points[points.len() - 3]).normalized();
    let side = vec2(-dir.y, dir.x) * 4.5;
    ui.painter().add(Shape::convex_polygon(vec![tip, tip - dir * 9.0 + side, tip - dir * 9.0 - side], edge.colour, Stroke::NONE));
}

fn bezier(p0: Pos2, p1: Pos2, p2: Pos2, p3: Pos2, t: f32) -> Pos2 {
    let u = 1.0 - t;
    let v = p0.to_vec2() * (u * u * u) + p1.to_vec2() * (3.0 * u * u * t) + p2.to_vec2() * (3.0 * u * t * t) + p3.to_vec2() * (t * t * t);
    v.to_pos2()
}
