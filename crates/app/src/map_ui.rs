//! The Map mode of the main area: graphical views of the selected commit.

use std::sync::Arc;

use egui::Ui;
use review_core::file_view;
use review_core::settings::RepoSettings;
use review_core::symbols::{SymbolIndex, impact};

use super::ReviewApp;
use crate::state::{FilesState, HunkTarget, JobResult, LineCounts, MapPanel, MapView, SelectedCommit};
use crate::ui::{self, Action};

impl ReviewApp {
    /// Count added and removed lines per changed file, once per diff, while the Overview is shown.
    pub(super) fn ensure_line_counts(&mut self) {
        if !(self.map.open && self.map.view == MapView::Overview) {
            return;
        }
        let Some(rs) = self.rs.as_ref() else { return };
        let Some(sc) = rs.commit.as_ref() else { return };
        let FilesState::Ready(files) = &sc.files else { return };
        let key = (sc.parent(), sc.info.id);
        if self.map.counts.contains_key(&key) {
            return;
        }
        self.map.counts.insert(key, Err(None));
        let repo = rs.repo.clone();
        let files = files.clone();
        self.pool.spawn(format!("Counting changed lines at {}", sc.info.short_id()), move |_, send| {
            let mut counts = LineCounts::new();
            for f in &files {
                match file_view::line_counts(&repo, f) {
                    Ok(c) => counts.insert(f.path().to_string(), c),
                    Err(e) => {
                        send(JobResult::LineCounts { key, result: Err(format!("{}: {e:#}", f.path())) });
                        return;
                    }
                };
            }
            send(JobResult::LineCounts { key, result: Ok(counts) });
        });
    }

    /// Find changed functions and their callers, once per diff, while the Changes diagram is shown.
    /// Symbol indexes already built are reused; missing ones are built in the job itself
    /// (sharing the parse cache), so it never waits on other jobs.
    pub(super) fn ensure_impact(&mut self) {
        if !(self.map.open && self.map.view == MapView::Changes) {
            return;
        }
        let Some(rs) = self.rs.as_ref() else { return };
        let Some(sc) = rs.commit.as_ref() else { return };
        let FilesState::Ready(files) = &sc.files else { return };
        let key = (sc.parent(), sc.info.id);
        if self.map.impact.contains_key(&key) {
            return;
        }
        self.map.impact.insert(key, Err(None));
        let (old_id, new_id) = key;
        let cached_old = old_id.and_then(|id| self.indexes.get(&id));
        let cached_new = self.indexes.get(&new_id);
        let (repo, settings, cache, files) = (rs.repo.clone(), rs.settings.clone(), self.parse_cache.clone(), files.clone());
        self.pool.spawn(format!("Finding changed functions at {}", sc.info.short_id()), move |ctx, send| {
            let index = |id, cached: Option<Arc<SymbolIndex>>| -> anyhow::Result<Arc<SymbolIndex>> {
                if let Some(index) = cached {
                    return Ok(index);
                }
                let include = |path: &str| !settings.is_ignored(path);
                let built = SymbolIndex::build(&repo, id, &include, &cache, &|_| {}, &|| ctx.is_cancelled())?;
                built.map(Arc::new).ok_or_else(|| anyhow::anyhow!("cancelled"))
            };
            let result = (|| {
                let old = old_id.map(|id| index(id, cached_old)).transpose()?;
                let new = index(new_id, cached_new)?;
                impact::analyse_commit(&repo, &files, old.as_deref(), &new).map(Arc::new)
            })()
            .map_err(|e| format!("{e:#}"));
            send(JobResult::Impact { key, result });
        });
    }

    /// Leave the Map and show the diff of changed file `index`.
    pub(super) fn open_from_map(&mut self, index: usize) {
        self.map.open = false;
        self.select_file(index, HunkTarget::First, true);
    }

    /// Leave the Map and show `path` at `line`, in the parent's version (`old`) or the commit's.
    pub(super) fn open_map_target(&mut self, old: bool, path: &str, line: u32) {
        let Some(sc) = self.rs.as_ref().and_then(|rs| rs.commit.as_ref()) else { return };
        let commit = if old { sc.parent() } else { Some(sc.info.id) };
        let Some(commit) = commit else { return };
        self.map.open = false;
        self.open_location(commit, path, line);
    }
}

/// The Map in the main area: the view switch and the selected diagram.
pub(super) fn map_area(ui: &mut Ui, map: &mut MapPanel, sc: &SelectedCommit, settings: &RepoSettings, actions: &mut Vec<Action>) {
    let views = [
        (MapView::Overview, "Overview", "Changed files sized by lines changed"),
        (MapView::Changes, "Changes", "Changed functions and who calls them (PHP)"),
    ];
    if let Some(v) = ui::theme::segmented(ui, map.view, &views, false) {
        actions.push(Action::MapView(v));
    }
    ui.add_space(4.0);
    let key = (sc.parent(), sc.info.id);
    match map.view {
        MapView::Overview => {
            let input = ui::overview::OverviewInput {
                files: sc.files(),
                counts: map.counts.get(&key),
                reviewed: &sc.reviewed,
                settings,
                colour: map.colour,
            };
            ui::overview::show(ui, &input, actions);
        }
        MapView::Changes => {
            if map.scene.is_none_or(|(shown, _)| shown != key) {
                map.scene = Some((key, egui::Rect::ZERO));
            }
            let (_, scene) = map.scene.get_or_insert((key, egui::Rect::ZERO));
            ui::change_map::show(ui, map.impact.get(&key), scene, actions);
        }
    }
}
