//! The Map mode of the main area: graphical views of the selected commit.

use std::sync::Arc;

use review_core::file_view;
use review_core::laravel::request_flow;
use review_core::laravel::routes::{self, RouteAction};
use review_core::settings::RepoSettings;
use review_core::ObjectId;
use review_core::git::Repo;
use review_core::symbols::{ParseCache, SymbolIndex, impact};

use super::ReviewApp;
use crate::state::{FilesState, HunkTarget, JobResult, LineCounts, MapView, RequestData};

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

    /// Find changed functions and their callers, once per diff, while a function-level diagram
    /// or the Impact tab is shown.
    /// Symbol indexes already built are reused; missing ones are built in the job itself
    /// (sharing the parse cache), so it never waits on other jobs.
    pub(super) fn ensure_impact(&mut self) {
        let in_map = self.map.open && matches!(self.map.view, MapView::Changes | MapView::Request);
        let in_peek = self.peek.open && self.peek.tab == crate::state::PeekTab::Impact;
        if !(in_map || in_peek) {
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
            let cancelled = || ctx.is_cancelled();
            let result = (|| {
                let old = old_id.map(|id| index_or_build(&repo, id, &settings, &cache, cached_old, &cancelled)).transpose()?;
                let new = index_or_build(&repo, new_id, &settings, &cache, cached_new, &cancelled)?;
                impact::analyse_commit(&repo, &files, old.as_deref(), &new).map(Arc::new)
            })()
            .map_err(|e| format!("{e:#}"));
            send(JobResult::Impact { key, result });
        });
    }

    /// Read the commit's routes and follow each request through its code, once per diff, while
    /// the Request diagram is shown. Following is cheap (index lookups), so every route is done
    /// up front: the list can then mark routes whose path the commit changed.
    pub(super) fn ensure_request_data(&mut self) {
        if !(self.map.open && self.map.view == MapView::Request) {
            return;
        }
        let Some(rs) = self.rs.as_ref() else { return };
        let Some(sc) = rs.commit.as_ref() else { return };
        let key = (sc.parent(), sc.info.id);
        if self.map.requests.contains_key(&key) {
            return;
        }
        self.map.requests.insert(key, Err(None));
        let cached = self.indexes.get(&key.1);
        let (repo, settings, cache) = (rs.repo.clone(), rs.settings.clone(), self.parse_cache.clone());
        self.pool.spawn(format!("Reading routes at {}", sc.info.short_id()), move |ctx, send| {
            let result = (|| -> anyhow::Result<Arc<RequestData>> {
                let routes = routes::routes_at(&repo, key.1)?;
                let index = index_or_build(&repo, key.1, &settings, &cache, cached, &|| ctx.is_cancelled())?;
                let flows = routes
                    .iter()
                    .map(|r| match &r.action {
                        RouteAction::Controller { class, method } => request_flow::follow(&index, class, method),
                        _ => Vec::new(),
                    })
                    .collect();
                Ok(Arc::new(RequestData { routes, flows }))
            })()
            .map_err(|e| format!("{e:#}"));
            send(JobResult::Requests { key, result });
        });
    }

    /// Show the path of route `index` in the Request diagram.
    pub(super) fn select_route(&mut self, index: usize) {
        let Some(sc) = self.rs.as_ref().and_then(|rs| rs.commit.as_ref()) else { return };
        self.map.route = Some(((sc.parent(), sc.info.id), index));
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

/// The symbol index of `commit`: `cached` when given, else built here (sharing the parse cache).
/// For Map jobs, so they never wait on other jobs. Shared because three jobs need exactly this.
pub(super) fn index_or_build(
    repo: &Repo,
    commit: ObjectId,
    settings: &RepoSettings,
    cache: &ParseCache,
    cached: Option<Arc<SymbolIndex>>,
    cancelled: &(dyn Fn() -> bool + Sync),
) -> anyhow::Result<Arc<SymbolIndex>> {
    if let Some(index) = cached {
        return Ok(index);
    }
    let include = |path: &str| !settings.is_ignored(path);
    let built = SymbolIndex::build(repo, commit, &include, cache, &|_| {}, cancelled)?;
    built.map(Arc::new).ok_or_else(|| anyhow::anyhow!("cancelled"))
}
