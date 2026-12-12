//! Map → Overview: the commit's changed files as a treemap, sized by lines changed and
//! grouped in reading order. Click a file to open its diff.

use std::collections::HashSet;

use egui::{Align2, Color32, FontId, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};
use review_core::diff::content::is_generated;
use review_core::git::{ChangeStatus, FileChange};
use review_core::laravel::reading_order::{ReadingGroup, group_of};
use review_core::laravel::risk::risk_of;
use review_core::settings::RepoSettings;

use super::treemap::squarify;
use super::{Action, Palette, palette, theme};
use crate::state::{LineCounts, OverviewColour, Pending};

pub struct OverviewInput<'a> {
    pub files: &'a [FileChange],
    /// `None` until counting starts.
    pub counts: Option<&'a Pending<LineCounts>>,
    pub reviewed: &'a HashSet<String>,
    pub settings: &'a RepoSettings,
    pub colour: OverviewColour,
}

/// A changed file placed in the map: its index in the commit's files and its line counts.
struct Tile {
    index: usize,
    counts: Option<(usize, usize)>,
}

const GROUP_LABEL_H: f32 = 18.0;

pub fn show(ui: &mut Ui, input: &OverviewInput<'_>, actions: &mut Vec<Action>) {
    let counts = match input.counts {
        None | Some(Err(None)) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Counting changed lines…");
            });
            return;
        }
        Some(Err(Some(e))) => {
            ui.colored_label(ui.visuals().error_fg_color, e);
            return;
        }
        Some(Ok(counts)) => counts,
    };
    let groups = grouped(input, counts);
    controls(ui, input, &groups, actions);
    ui.add_space(6.0);
    let (area, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    let weights: Vec<f32> = groups.iter().map(|(_, tiles)| tiles.iter().map(weight).sum()).collect();
    for ((group, tiles), rect) in groups.iter().zip(squarify(&weights, area)) {
        draw_group(ui, input, *group, tiles, rect.shrink(2.0), actions);
    }
}

/// Files by reading group, in reading order; largest first inside a group.
fn grouped(input: &OverviewInput<'_>, counts: &LineCounts) -> Vec<(ReadingGroup, Vec<Tile>)> {
    let mut groups: Vec<(ReadingGroup, Vec<Tile>)> = Vec::new();
    for (index, f) in input.files.iter().enumerate() {
        let path = f.path();
        let group = group_of(path, input.settings.is_ignored(path) || is_generated(path));
        let tile = Tile { index, counts: counts.get(path).copied().flatten() };
        match groups.iter_mut().find(|(g, _)| *g == group) {
            Some((_, tiles)) => tiles.push(tile),
            None => groups.push((group, vec![tile])),
        }
    }
    groups.sort_by_key(|(g, _)| *g);
    for (_, tiles) in &mut groups {
        tiles.sort_by(|a, b| weight(b).total_cmp(&weight(a)));
    }
    groups
}

/// Area of a tile: lines changed, at least 1 so binary and empty changes stay visible.
fn weight(tile: &Tile) -> f32 {
    tile.counts.map_or(1, |(added, removed)| (added + removed).max(1)) as f32
}

/// The colour switch, the totals and the legend.
fn controls(ui: &mut Ui, input: &OverviewInput<'_>, groups: &[(ReadingGroup, Vec<Tile>)], actions: &mut Vec<Action>) {
    let pal = palette(ui);
    let tiles = groups.iter().flat_map(|(_, t)| t);
    let (added, removed) = tiles.filter_map(|t| t.counts).fold((0, 0), |(a, r), (x, y)| (a + x, r + y));
    ui.horizontal(|ui| {
        let modes = [
            (OverviewColour::Group, "Reading group", "Colour by reading group"),
            (OverviewColour::Risk, "Risk", "Highlight migrations, routes, config and dependencies"),
            (OverviewColour::Reviewed, "Reviewed", "Highlight files marked as reviewed"),
        ];
        if let Some(c) = theme::segmented(ui, input.colour, &modes, false) {
            actions.push(Action::OverviewColour(c));
        }
        ui.label(RichText::new(format!("{} files · +{added} −{removed} lines", input.files.len())).color(theme::chrome(ui).muted));
    });
    ui.horizontal_wrapped(|ui| {
        let legend: Vec<(Color32, &str)> = match input.colour {
            OverviewColour::Group => groups.iter().map(|(g, _)| (group_colour(*g, &pal), g.label())).collect(),
            OverviewColour::Risk => vec![(pal.warn, "Migrations, routes, config, dependencies"), (pal.weak, "Other files")],
            OverviewColour::Reviewed => vec![(pal.status(ChangeStatus::Added), "Reviewed"), (pal.weak, "Not reviewed yet")],
        };
        for (colour, label) in legend {
            let (swatch, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
            ui.painter().rect_filled(swatch, 2.0, colour);
            ui.label(RichText::new(label).small());
            ui.add_space(6.0);
        }
    });
}

fn draw_group(ui: &mut Ui, input: &OverviewInput<'_>, group: ReadingGroup, tiles: &[Tile], rect: Rect, actions: &mut Vec<Action>) {
    let mut body = rect;
    if rect.height() > GROUP_LABEL_H * 2.5 && rect.width() > 60.0 {
        let painter = ui.painter_at(rect);
        let label = group.label().to_uppercase();
        painter.text(rect.min + vec2(2.0, 2.0), Align2::LEFT_TOP, label, theme::bold(10.0), theme::chrome(ui).muted);
        body.min.y += GROUP_LABEL_H;
    }
    let weights: Vec<f32> = tiles.iter().map(weight).collect();
    for (tile, cell) in tiles.iter().zip(squarify(&weights, body)) {
        draw_tile(ui, input, group, tile, cell.shrink(1.0), actions);
    }
}

fn draw_tile(ui: &mut Ui, input: &OverviewInput<'_>, group: ReadingGroup, tile: &Tile, rect: Rect, actions: &mut Vec<Action>) {
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    let pal = palette(ui);
    let file = &input.files[tile.index];
    let path = file.path();
    let reviewed = input.reviewed.contains(path);
    let colour = match input.colour {
        OverviewColour::Group => group_colour(group, &pal),
        OverviewColour::Risk if risk_of(path).is_some() => pal.warn,
        OverviewColour::Reviewed if reviewed => pal.status(ChangeStatus::Added),
        _ => pal.weak,
    };
    let response = ui.interact(rect, ui.id().with(("overview_tile", tile.index)), Sense::click());
    let painter = ui.painter_at(rect);
    // A tint for the area and a solid strip for identity; text stays in the text colour.
    painter.rect_filled(rect, 3.0, colour.gamma_multiply(0.28));
    painter.rect_filled(Rect::from_min_size(rect.min, vec2(rect.width(), 3.0_f32.min(rect.height()))), 0.0, colour);
    if response.hovered() {
        painter.rect_stroke(rect, 3.0, Stroke::new(1.5, pal.accent), egui::StrokeKind::Inside);
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let size = 11.0;
    if rect.width() > 40.0 && rect.height() > 20.0 {
        painter.text(rect.min + vec2(5.0, 6.0), Align2::LEFT_TOP, name, FontId::proportional(size), pal.text);
    }
    if let Some((added, removed)) = tile.counts.filter(|_| rect.width() > 40.0 && rect.height() > 36.0) {
        let pos = pos2(rect.min.x + 5.0, rect.min.y + 8.0 + size + 2.0);
        painter.text(pos, Align2::LEFT_TOP, format!("+{added} −{removed}"), FontId::monospace(size - 1.0), pal.weak);
    }
    if response.clicked() {
        actions.push(Action::OpenFromMap(tile.index));
    }
    response.on_hover_ui(|ui| tooltip(ui, path, group, tile.counts, reviewed));
}

fn tooltip(ui: &mut Ui, path: &str, group: ReadingGroup, counts: Option<(usize, usize)>, reviewed: bool) {
    ui.monospace(path);
    match counts {
        Some((added, removed)) => ui.label(format!("+{added} −{removed} lines")),
        None => ui.weak("Not shown as text"),
    };
    ui.weak(format!("{}{}", group.label(), if reviewed { " · reviewed" } else { "" }));
    ui.weak("Click to open the diff");
}

/// Categorical colours for the reading groups, in a fixed order validated for colour-blind
/// separation; generated files are neutral so they recede.
fn group_colour(group: ReadingGroup, pal: &Palette) -> Color32 {
    const LIGHT: [u32; 7] = [0x257de0, 0xf47230, 0x00b894, 0xf2a600, 0xee7fac, 0x008a17, 0x6a4ce2];
    const DARK: [u32; 7] = [0x338ced, 0xe76624, 0x00a888, 0xd28e05, 0xe24d8b, 0x0aac23, 0x9887ef];
    let slot = match group {
        ReadingGroup::EntryPoints => 0,
        ReadingGroup::Logic => 1,
        ReadingGroup::Data => 2,
        ReadingGroup::Views => 3,
        ReadingGroup::Tests => 4,
        ReadingGroup::Config => 5,
        ReadingGroup::Other => 6,
        ReadingGroup::Generated => return pal.weak,
    };
    let hex = if pal.dark { DARK[slot] } else { LIGHT[slot] };
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}
