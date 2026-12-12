//! The Impact tab: the functions a commit changed and the code that calls them, as a list.
//! Changes whose callers the commit did not update come first.

use std::sync::Arc;

use egui::{CollapsingHeader, RichText, ScrollArea, Ui};
use review_core::symbols::{ChangedSymbol, SymbolChange};

use super::change_map::{change_colour, change_label};
use super::{Action, palette};
use crate::state::Pending;

pub fn show(ui: &mut Ui, impact: Option<&Pending<Arc<Vec<ChangedSymbol>>>>, actions: &mut Vec<Action>) {
    let changes = match impact {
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
    let not_updated = |c: &ChangedSymbol| if breaking(c) { c.callers.iter().filter(|k| !k.touched).count() } else { 0 };
    let mut order: Vec<&ChangedSymbol> = changes.iter().collect();
    order.sort_by_key(|c| std::cmp::Reverse(not_updated(c)));
    let total: usize = changes.iter().map(not_updated).sum();
    let summary = match total {
        0 => format!("{} changed function(s); every caller of a changed signature was updated.", changes.len()),
        n => format!("{} changed function(s) · ⚠ {n} call(s) not updated to a changed signature or a removed function", changes.len()),
    };
    ui.label(summary);
    ui.weak("✓ caller updated by this commit · ⚠ not updated though the signature changed · ? matched by name only");
    ScrollArea::vertical().id_salt("impact_list").auto_shrink([false, true]).show(ui, |ui| {
        for c in order {
            symbol_row(ui, c, not_updated(c) > 0, actions);
        }
    });
}

/// A change that existing calls must follow: a new signature or a removed function.
fn breaking(c: &ChangedSymbol) -> bool {
    matches!(c.change, SymbolChange::SignatureChanged | SymbolChange::Removed)
}

fn symbol_row(ui: &mut Ui, c: &ChangedSymbol, open: bool, actions: &mut Vec<Action>) {
    let pal = palette(ui);
    let title = RichText::new(format!("{}  ({}, {} caller(s))", c.symbol.fqn, change_label(c.change), c.callers.len())).monospace();
    ui.horizontal(|ui| {
        ui.label(RichText::new("●").color(change_colour(c.change, &pal)));
        let header = CollapsingHeader::new(title).id_salt(("impact", &c.symbol.fqn, &c.path)).default_open(open);
        header.show(ui, |ui| {
            let place = format!("{}:{}", c.path, c.symbol.first_line + 1);
            let version = if c.change == SymbolChange::Removed { "in the parent" } else { "in this commit" };
            if ui.link(format!("Open the declaration ({place}, {version})")).clicked() {
                actions.push(Action::OpenMapTarget { old: c.change == SymbolChange::Removed, path: c.path.clone(), line: c.symbol.first_line });
            }
            if c.callers.is_empty() {
                ui.weak("No callers found in the repository.");
            }
            for k in &c.callers {
                let mark = match (k.touched, breaking(c)) {
                    (true, _) => "✓",
                    (false, true) => "⚠",
                    (false, false) => " ",
                };
                let certainty = if k.certain { " " } else { "?" };
                let within = k.within.as_deref().map(|w| w.rsplit('\\').next().unwrap_or(w)).unwrap_or("(top level)");
                let text = format!("{certainty} {}:{}  {within}  {}", k.path, k.line + 1, k.context);
                let colour = if mark == "⚠" { pal.warn } else if k.certain { pal.text } else { pal.weak };
                ui.horizontal(|ui| {
                    // The marker is in the proportional font: the code font has no ✓.
                    ui.add_sized([14.0, 14.0], egui::Label::new(RichText::new(mark).color(colour)));
                    if ui.selectable_label(false, RichText::new(text).monospace().color(colour)).clicked() {
                        actions.push(Action::OpenMapTarget { old: false, path: k.path.clone(), line: k.line });
                    }
                });
            }
        });
    });
}
