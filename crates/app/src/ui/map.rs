//! The Map in the main area: the switch between diagrams and the selected diagram.

use egui::Ui;
use review_core::settings::RepoSettings;

use super::{Action, change_map, class_map, overview, request_flow, theme};
use crate::state::{MapPanel, MapView, SelectedCommit};

/// The Map in the main area: the view switch and the selected diagram.
pub fn show(ui: &mut Ui, map: &mut MapPanel, sc: &SelectedCommit, settings: &RepoSettings, actions: &mut Vec<Action>) {
    let views = [
        (MapView::Overview, "Overview", "Changed files sized by lines changed"),
        (MapView::Changes, "Changes", "Changed functions and who calls them (PHP)"),
        (MapView::Request, "Request", "The path a request takes from a route (Laravel)"),
        (MapView::Class, "Class", "The class at the cursor: what it extends, what extends it, who uses it (PHP)"),
    ];
    if let Some(v) = theme::segmented(ui, map.view, &views, false) {
        actions.push(Action::MapView(v));
    }
    ui.add_space(4.0);
    let key = (sc.parent(), sc.info.id);
    let route = map.route.filter(|(shown, _)| *shown == key).map(|(_, i)| i);
    let detail = match map.view {
        MapView::Request => route,
        MapView::Class => map.class.as_ref().map(|c| c.generation),
        _ => None,
    };
    let scene_key = (map.view, key, detail);
    if map.scene.is_none_or(|(shown, _)| shown != scene_key) {
        map.scene = Some((scene_key, egui::Rect::ZERO));
    }
    let (_, scene) = map.scene.get_or_insert((scene_key, egui::Rect::ZERO));
    match map.view {
        MapView::Overview => {
            let input = overview::OverviewInput {
                files: sc.files(),
                counts: map.counts.get(&key),
                reviewed: &sc.reviewed,
                settings,
                colour: map.colour,
            };
            overview::show(ui, &input, actions);
        }
        MapView::Changes => change_map::show(ui, map.impact.get(&key), scene, actions),
        MapView::Request => {
            let changes = match map.impact.get(&key) {
                Some(Ok(changes)) => Some(changes.as_slice()),
                _ => None,
            };
            let input = request_flow::RequestInput { data: map.requests.get(&key), changes, route };
            request_flow::show(ui, &input, &mut map.route_filter, scene, actions);
        }
        MapView::Class => {
            let changed_paths = sc.files().iter().map(|f| f.path()).collect();
            let old = map.class.as_ref().is_some_and(|c| c.version.commit != sc.info.id);
            let input = class_map::ClassInput { state: map.class.as_ref(), changed_paths, old };
            class_map::show(ui, &input, scene, actions);
        }
    }
}
