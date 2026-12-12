//! The application: owns state, runs background jobs and applies user actions.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use egui::{Key, Modifiers, RichText, Ui};
use review_core::ObjectId;
use review_core::blame::{self, Blame};
use review_core::diff::DiffOptions;
use review_core::diff::content::is_generated;
use review_core::file_view::{self, FileView, Placeholder};
use review_core::git::{CommitInfo, Repo};
use review_core::highlight::{Highlighted, Highlighter, ThemeKind};
use review_core::settings::{GLOBAL, Store};
use review_core::symbols::{ParseCache, SymbolIndex};
use review_core::tasks::{CancelToken, CommitPager, LruCache, Notify, PagerEvent, TaskPool};
use std::time::{Duration, Instant};

use crate::nav::{History, Location};
use crate::state::{
    BlameKey, CommentEditor, CompareDialog, FilesState, SettingsDialog, HighlightKey, HunkTarget, JobResult, Peek, RepoState, SelectedCommit, SelectedFile, Side,
    ViewKey, ViewState,
};
use crate::ui::diff::{BlameInput, DiffInput, KeyScroll};
use crate::ui::{self, Action, human_size};

pub(crate) const FIRST_PAGE: usize = 300;
const NEXT_PAGE: usize = 1000;
const H_SCROLL_STEP: f32 = 60.0;

pub struct ReviewApp {
    ctx: egui::Context,
    store: Option<Store>,
    pool: crate::app::tabs::Jobs,
    notify: Notify,
    highlighter: Arc<Highlighter>,
    rs: Option<RepoState>,
    recent: Vec<PathBuf>,
    opts: DiffOptions,
    unified: bool,
    show_help: bool,
    error: Option<String>,
    view_cache: LruCache<ViewKey, Arc<FileView>>,
    hl_cache: LruCache<HighlightKey, Arc<Highlighted>>,
    hl_pending: HashSet<HighlightKey>,
    key_scroll: Option<KeyScroll>,
    h_delta: f32,
    parse_cache: ParseCache,
    indexes: LruCache<ObjectId, Arc<SymbolIndex>>,
    index_jobs: HashMap<ObjectId, CancelToken>,
    blames: LruCache<BlameKey, Arc<Result<Blame, String>>>,
    blame_pending: HashSet<BlameKey>,
    ignore_revs: Arc<Vec<ObjectId>>,
    blame_on: bool,
    blame_by_committer: bool,
    show_all_files: bool,
    /// Changed files grouped in reading order (entry points first) instead of by path.
    reading_order: bool,
    file_filter: String,
    peek: Peek,
    comment_editor: Option<CommentEditor>,
    compare: Option<CompareDialog>,
    settings_dialog: Option<SettingsDialog>,
    /// A short-lived message in the status bar.
    toast: Option<(String, Instant)>,
    analyses: HashMap<crate::state::AnalysisKey, crate::state::AnalysisState>,
    secret_scans: HashMap<crate::state::AnalysisKey, Vec<(String, review_core::analysis::secrets::SecretFinding)>>,
    secret_pending: HashSet<crate::state::AnalysisKey>,
    coverage: Option<Arc<review_core::analysis::coverage::Coverage>>,
    coverage_note: Option<String>,
    coverage_on: bool,
    lsp_servers: Arc<std::sync::Mutex<HashMap<ObjectId, review_core::lsp::LspClient>>>,
    lsp_counter: u64,
    risks: HashMap<ObjectId, Vec<review_core::laravel::risk::Risk>>,
    risk_pending: HashSet<ObjectId>,
    history_panel: crate::state::HistoryPanel,
    bisect: review_core::bisect::Bisect,
    bisect_verdict: Option<Result<review_core::bisect::Verdict, String>>,
    laravel: crate::state::LaravelPanel,
    map: crate::state::MapPanel,
    /// All tabs; the active one's slot is a placeholder, its state lives in the fields above.
    tabs: Vec<tabs::TabState>,
    tab_id: u64,
    next_tab_id: u64,
    prefs: crate::state::Prefs,
    prefs_dialog: Option<crate::state::PrefsDialog>,
    /// Editable copies of bookmark notes, for the Bookmarks tab.
    bookmark_notes: Vec<String>,
    check_updates: bool,
    update_available: Option<crate::updater::UpdateInfo>,
    /// The user is dragging the peek panel's edge.
    peek_resizing: bool,
    /// Where the peek panel was last shown.
    peek_rect: egui::Rect,
    /// Where the sidebar's file list was last shown.
    files_panel_rect: egui::Rect,
}

impl ReviewApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial: Option<PathBuf>) -> Self {
        Self::with_store(cc, Store::open_default(), initial)
    }

    pub fn with_store(cc: &eframe::CreationContext<'_>, store: anyhow::Result<Store>, initial: Option<PathBuf>) -> Self {
        let ctx = cc.egui_ctx.clone();
        ui::theme::install(&ctx);
        let repaint = ctx.clone();
        let notify: Notify = Arc::new(move || repaint.request_repaint());
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(2, 6));
        let (store, error) = match store {
            Ok(s) => (Some(s), None),
            Err(e) => (None, Some(format!("Settings unavailable: {e:#}"))),
        };
        let pref = |key: &str, default: bool| store.as_ref().map_or(default, |s| s.get_bool(GLOBAL, key, default));
        let opts = DiffOptions { ignore_whitespace: pref("ignore_whitespace", false), intra_line: pref("intra_line", true) };
        let unified = pref("unified", false);
        let blame_on = pref("blame", false);
        let blame_by_committer = pref("blame_by_committer", false);
        let coverage_on = pref("coverage", true);
        let reading_order = pref("reading_order", true);
        let check_updates = pref("check_updates", false);
        let recent = store.as_ref().and_then(|s| s.recent_repos(12).ok()).unwrap_or_default();
        let prefs = crate::state::Prefs::load(store.as_ref());

        // Load syntax definitions off the UI thread so the first diff doesn't pay for it.
        std::thread::spawn(Highlighter::global);

        let mut app = ReviewApp {
            ctx,
            store,
            pool: tabs::Jobs::new(TaskPool::new(workers, notify.clone())),
            notify,
            highlighter: Highlighter::global(),
            rs: None,
            recent,
            opts,
            unified,
            show_help: false,
            error,
            view_cache: LruCache::new(64),
            hl_cache: LruCache::new(128),
            hl_pending: HashSet::new(),
            key_scroll: None,
            h_delta: 0.0,
            parse_cache: ParseCache::default(),
            indexes: LruCache::new(8),
            index_jobs: HashMap::new(),
            blames: LruCache::new(64),
            blame_pending: HashSet::new(),
            ignore_revs: Arc::default(),
            blame_on,
            blame_by_committer,
            show_all_files: false,
            reading_order,
            file_filter: String::new(),
            peek: Peek::default(),
            comment_editor: None,
            compare: None,
            settings_dialog: None,
            toast: None,
            analyses: HashMap::new(),
            secret_scans: HashMap::new(),
            secret_pending: HashSet::new(),
            coverage: None,
            coverage_note: None,
            coverage_on,
            lsp_servers: Arc::default(),
            lsp_counter: 0,
            risks: HashMap::new(),
            risk_pending: HashSet::new(),
            history_panel: Default::default(),
            bisect: Default::default(),
            bisect_verdict: None,
            laravel: Default::default(),
            map: Default::default(),
            tabs: vec![tabs::TabState::new(0)],
            tab_id: 0,
            next_tab_id: 1,
            prefs,
            prefs_dialog: None,
            bookmark_notes: Vec::new(),
            check_updates,
            update_available: None,
            peek_resizing: false,
            peek_rect: egui::Rect::NOTHING,
            files_panel_rect: egui::Rect::NOTHING,
        };
        app.apply_prefs();
        if check_updates {
            app.check_for_updates(false);
        }
        app.restore_tabs();
        if let Some(path) = initial {
            app.open_repo_in_tab(&path);
        }
        app
    }

    fn theme(&self) -> ThemeKind {
        if self.ctx.global_style().visuals.dark_mode { ThemeKind::Dark } else { ThemeKind::Light }
    }

    fn save_pref(&self, key: &str, value: bool) {
        if let Some(store) = &self.store {
            let _ = store.set_bool(GLOBAL, key, value);
        }
    }

    // ---- repository and selection ----

    fn open_repo(&mut self, path: &Path) {
        let repo = match Repo::open(path) {
            Ok(r) => r,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                return;
            }
        };
        let root = repo.root().to_path_buf();
        let settings = self.store.as_ref().and_then(|s| s.repo_settings(&root).ok()).unwrap_or_default();
        if let Some(store) = &self.store {
            let _ = store.touch_recent(&root);
            self.recent = store.recent_repos(12).unwrap_or_default();
        }
        let head = match repo.head_id() {
            Ok(h) => h,
            Err(e) => {
                self.error = Some(format!("{e:#}"));
                None
            }
        };
        let pager = head.map(|tip| {
            let p = CommitPager::start(repo.clone(), tip, self.notify.clone());
            p.request(FIRST_PAGE);
            p
        });
        self.ignore_revs = Arc::new(head.map(|h| blame::ignore_revs(&repo, h)).unwrap_or_default());
        self.indexes = LruCache::new(8);
        for token in self.index_jobs.values() {
            token.cancel();
        }
        self.index_jobs.clear();
        self.blames = LruCache::new(64);
        self.blame_pending.clear();
        self.peek = Peek::default();
        let identity = repo.user_identity();
        self.rs = Some(RepoState {
            head,
            range: None,
            watcher: None,
            identity,
            threads: Vec::new(),
            threads_generation: 0,
            bookmarks: Vec::new(),
            repo,
            settings,
            commits: Vec::new(),
            pager_waiting: pager.is_some(),
            pager_done: pager.is_none(),
            pager,
            ai_only: false,
            visible: Vec::new(),
            commit: None,
            history: History::default(),
            reveal_commit: false,
        });
        self.error = None;
        self.comment_editor = None;
        self.compare = None;
        self.settings_dialog = None;
        self.load_threads();
        self.load_bookmarks();
        self.start_watcher();
        self.shutdown_language_servers();
        self.analyses.clear();
        self.secret_scans.clear();
        self.secret_pending.clear();
        self.load_coverage();
        self.risks.clear();
        self.risk_pending.clear();
        self.history_panel = Default::default();
        self.bisect = Default::default();
        self.bisect_verdict = None;
        self.laravel = Default::default();
        self.update_title();
    }

    fn select_commit(&mut self, info: CommitInfo, parent_idx: usize, path: Option<String>, push: bool) {
        self.select_commit_with(info, parent_idx, None, path, push);
    }

    /// Select a commit, diffed against `base` when given (a whole range) or else its parent.
    fn select_commit_with(
        &mut self,
        info: CommitInfo,
        parent_idx: usize,
        base: Option<ObjectId>,
        path: Option<String>,
        push: bool,
    ) {
        let Some(rs) = self.rs.as_mut() else { return };
        let parent_idx = parent_idx.min(info.parents.len().saturating_sub(1));
        if push {
            rs.history.push(Location { commit: info.id, parent_idx, path: None, browse: None, base });
        }
        let old_side = base.or_else(|| info.parents.get(parent_idx).copied());
        let base_time = old_side.and_then(|id| rs.repo.commit(id).ok()).map_or(0, |c| c.committer.time);
        let mut sc = SelectedCommit {
            info,
            base,
            base_time,
            parent_idx,
            files: FilesState::Loading,
            reviewed: Default::default(),
            file: None,
            pending_path: path,
            pending_target: HunkTarget::First,
            reveal_file: true,
            tree: None,
            pending_browse: None,
            pending_line: None,
        };
        sc.reviewed = self.store.as_ref().and_then(|s| s.reviewed_files(rs.repo.root(), &sc.review_key()).ok()).unwrap_or_default();
        let (commit, parent) = (sc.info.id, sc.parent());
        let repo = rs.repo.clone();
        self.pool.spawn(format!("Listing files of {}", sc.info.short_id()), move |ctx, send| {
            let result = repo.changed_files(parent, commit).map_err(|e| format!("{e:#}"));
            if !ctx.is_cancelled() {
                send(JobResult::Files { commit, parent, result });
            }
        });
        rs.commit = Some(sc);
        if self.show_all_files {
            self.request_tree();
        }
        self.prefetch_indexes();
    }

    fn select_commit_by_id(&mut self, id: ObjectId, parent_idx: usize, path: Option<String>, push: bool) {
        let Some(rs) = self.rs.as_mut() else { return };
        let info = match rs.commits.iter().find(|c| c.id == id) {
            Some(c) => c.clone(),
            None => match rs.repo.commit(id) {
                Ok(c) => c,
                Err(e) => {
                    self.error = Some(format!("{e:#}"));
                    return;
                }
            },
        };
        rs.reveal_commit = true;
        self.select_commit(info, parent_idx, path, push);
    }

    fn select_file(&mut self, index: usize, target: HunkTarget, push: bool) {
        let Some(rs) = self.rs.as_mut() else { return };
        let Some(sc) = rs.commit.as_mut() else { return };
        let Some(change) = sc.files().get(index).cloned() else { return };
        if let Some(old) = sc.file.as_ref().and_then(|f| f.token.as_ref()) {
            old.cancel();
        }
        let path = change.path().to_string();
        let mut sf = SelectedFile::new(index, change, target);
        sf.pending_line = sc.pending_line.take();
        if rs.settings.is_ignored(&path) {
            sf.view = ViewState::Collapsed("ignored path");
        } else if is_generated(&path) {
            sf.view = ViewState::Collapsed("generated file");
        } else {
            request_view(&self.pool, &rs.repo, &mut sf, self.opts, &mut self.view_cache);
        }
        if push {
            rs.history.push(Location { commit: sc.info.id, parent_idx: sc.parent_idx, path: Some(path), browse: None, base: sc.base });
        }
        sc.reveal_file = true;
        sc.file = Some(sf);
    }

    fn reload_view(&mut self) {
        let Some(rs) = self.rs.as_mut() else { return };
        let Some(sf) = rs.commit.as_mut().and_then(|c| c.file.as_mut()) else { return };
        if matches!(sf.view, ViewState::Collapsed(_)) {
            return;
        }
        sf.target = HunkTarget::First;
        request_view(&self.pool, &rs.repo, sf, self.opts, &mut self.view_cache);
    }

    fn navigate_to(&mut self, loc: Location) {
        let Some(rs) = self.rs.as_mut() else { return };
        let same_commit =
            rs.commit.as_ref().is_some_and(|c| c.info.id == loc.commit && c.parent_idx == loc.parent_idx && c.base == loc.base);
        if !same_commit && let Some(base) = loc.base {
            if let Ok(info) = rs.repo.commit(loc.commit) {
                self.select_commit_with(info, 0, Some(base), loc.path, false);
            }
            return;
        }
        if !same_commit {
            match (loc.browse, loc.path) {
                (Some(browse), Some(path)) => {
                    self.select_commit_by_id(loc.commit, loc.parent_idx, None, false);
                    if let Some(sc) = self.rs.as_mut().and_then(|rs| rs.commit.as_mut()) {
                        sc.pending_browse = Some((browse, path));
                    }
                }
                (_, path) => self.select_commit_by_id(loc.commit, loc.parent_idx, path, false),
            }
            return;
        }
        if let (Some(browse), Some(path)) = (loc.browse, &loc.path) {
            self.open_browse(browse, path, false);
            return;
        }
        let sc = rs.commit.as_mut().expect("checked above");
        match loc.path {
            None => sc.file = None,
            Some(path) => match &sc.files {
                FilesState::Ready(files) => {
                    if let Some(i) = files.iter().position(|f| f.path() == path) {
                        self.select_file(i, HunkTarget::First, false);
                    }
                }
                _ => sc.pending_path = Some(path),
            },
        }
    }

    // ---- background results ----

    fn poll(&mut self) {
        if let Some(rs) = self.rs.as_mut() {
            let mut first_batch = false;
            while let Some(ev) = rs.pager.as_ref().and_then(CommitPager::try_recv) {
                match ev {
                    PagerEvent::Batch(batch) => {
                        first_batch |= rs.commits.is_empty();
                        rs.commits.extend(batch);
                        rs.pager_waiting = false;
                    }
                    PagerEvent::Done => {
                        rs.pager_done = true;
                        rs.pager_waiting = false;
                    }
                    PagerEvent::Error(e) => {
                        rs.pager_done = true;
                        self.error = Some(e);
                    }
                }
                rs.refilter();
            }
            if first_batch
                && rs.commit.is_none()
                && let Some(first) = rs.commits.first().cloned()
            {
                self.select_commit(first, 0, None, true);
            }
        }

        while let Some((tab, result)) = self.pool.try_recv() {
            // Highlighting (cached by blob) and updates concern every tab, so they never wait.
            let global = matches!(result, JobResult::Highlight { .. } | JobResult::UpdateCheck { .. } | JobResult::UpdateFailed(_));
            if tab == self.tab_id || global {
                self.handle_result(result);
            } else if let Some(t) = self.tabs.iter_mut().find(|t| t.id == tab) {
                // Finished for a tab in the background: apply when it is shown again.
                t.deferred.push(result);
            }
        }
        self.ensure_highlighting();
        self.ensure_blame();
        self.poll_watcher();
        self.ensure_placed();
        self.ensure_file_quality();
        self.ensure_secret_scan();
        self.ensure_laravel();
        self.ensure_line_counts();
        self.ensure_impact();
        self.ensure_request_data();
        if self.toast.as_ref().is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(6)) {
            self.toast = None;
        }
    }

    /// Apply a finished background job to the active tab.
    pub(crate) fn handle_result(&mut self, result: JobResult) {
        match result {
            JobResult::Files { commit, parent, result } => self.on_files(commit, parent, result),
            JobResult::UpdateCheck { manual, result } => match result {
                Ok(Some(info)) => {
                    self.toast(format!("Version {} is available", info.version));
                    self.update_available = Some(info);
                }
                Ok(None) if manual => self.toast("Simple Review is up to date."),
                Ok(None) => {}
                Err(e) if manual => self.error = Some(format!("Update check failed: {e}")),
                Err(_) => {}
            },
            JobResult::UpdateFailed(e) => self.error = Some(format!("Update failed: {e}")),
            JobResult::View { key, result } => {
                if let Ok(view) = &result {
                    self.view_cache.insert(key.clone(), view.clone());
                }
                let sf = self.rs.as_mut().and_then(|rs| rs.commit.as_mut()).and_then(|c| c.file.as_mut());
                if let Some(sf) = sf
                    && sf.key.as_ref() == Some(&key)
                {
                    match result {
                        Ok(view) => {
                            sf.set_view(view);
                            if !sf.apply_pending_line(self.unified) {
                                sf.reveal_current_hunk(self.unified);
                            }
                        }
                        Err(e) => sf.view = ViewState::Error(e),
                    }
                }
            }
            JobResult::Highlight { key, result } => {
                self.hl_pending.remove(&key);
                if let Some(h) = result {
                    self.hl_cache.insert(key, h);
                }
            }
            JobResult::Index { commit, result } => self.on_index(commit, result),
            JobResult::Blame { key, result } => {
                self.blame_pending.remove(&key);
                self.blames.insert(key, result);
            }
            JobResult::Exported(result) => self.on_exported(result),
            JobResult::Analysis { key, result } => {
                let state = match result {
                    Ok(r) => {
                        self.toast(format!("Analysis done: {} new warning(s)", r.introduced.len()));
                        crate::state::AnalysisState::Done(r)
                    }
                    Err(e) => crate::state::AnalysisState::Failed(e),
                };
                self.analyses.insert(key, state);
            }
            JobResult::Secrets { key, findings } => {
                self.secret_pending.remove(&key);
                self.secret_scans.insert(key, findings);
            }
            JobResult::LspDefinition { request, result } => self.on_lsp_definition(request, result),
            JobResult::Risks(found) => {
                for (id, r) in found {
                    self.risk_pending.remove(&id);
                    self.risks.insert(id, r);
                }
            }
            JobResult::Pickaxe { query, result } => {
                if self.history_panel.pickaxe.as_ref().is_some_and(|(q, _)| *q == query) {
                    self.history_panel.pickaxe = Some((query, result.map_err(Some)));
                }
            }
            JobResult::LineHistory { label, result } => {
                if self.history_panel.lines.as_ref().is_some_and(|(l, _)| *l == label) {
                    self.history_panel.lines = Some((label, result.map_err(Some)));
                }
            }
            JobResult::Laravel { key, result } => {
                self.laravel.data.insert(key, result.map_err(Some));
            }
            JobResult::Advisories { key, result } => {
                self.laravel.advisories.insert(key, result.map_err(Some));
            }
            JobResult::ArtisanRoutes { key, result } => {
                self.laravel.artisan.insert(key, result.map_err(Some));
            }
            JobResult::LspReferences { request, result } => self.on_lsp_references(request, result),
            JobResult::LineCounts { key, result } => {
                self.map.counts.insert(key, result.map_err(Some));
            }
            JobResult::Impact { key, result } => {
                self.map.impact.insert(key, result.map_err(Some));
            }
            JobResult::Requests { key, result } => {
                self.map.requests.insert(key, result.map_err(Some));
            }
            JobResult::ClassMap { generation, result } => self.on_class_map(generation, result),
            JobResult::Tree { commit, result } => {
                if let Some(sc) = self.rs.as_mut().and_then(|rs| rs.commit.as_mut())
                    && sc.info.id == commit
                {
                    sc.tree = Some(result);
                }
            }
        }
    }

    fn on_files(&mut self, commit: ObjectId, parent: Option<ObjectId>, result: Result<Vec<review_core::git::FileChange>, String>) {
        let Some(rs) = self.rs.as_mut() else { return };
        let Some(sc) = rs.commit.as_mut() else { return };
        if sc.info.id != commit || sc.parent() != parent {
            return;
        }
        match result {
            Ok(mut files) => {
                order_files(&mut files, self.reading_order, &rs.settings);
                let pending = sc.pending_path.take();
                let browse = sc.pending_browse.take();
                let target = sc.pending_target;
                let index = pending.as_ref().and_then(|p| files.iter().position(|f| f.path() == p));
                let empty = files.is_empty();
                sc.files = FilesState::Ready(files);
                if let Some((commit, path)) = browse {
                    let line = self.rs.as_mut().and_then(|rs| rs.commit.as_mut()).and_then(|c| c.pending_line.take());
                    self.open_browse(commit, &path, false);
                    let unified = self.unified;
                    if let Some(sf) = self.current_file_mut() {
                        sf.pending_line = line;
                        sf.apply_pending_line(unified);
                    }
                    return;
                }
                match index {
                    Some(i) => self.select_file(i, target, false),
                    None if !empty => self.select_file(0, target, pending.is_none()),
                    None => {}
                }
            }
            Err(e) => sc.files = FilesState::Error(e),
        }
    }

    /// Queue syntax highlighting for both sides of the visible file, if not done yet.
    fn ensure_highlighting(&mut self) {
        let theme = self.theme();
        let Some(sf) = self.rs.as_ref().and_then(|rs| rs.commit.as_ref()).and_then(|c| c.file.as_ref()) else {
            return;
        };
        let ViewState::Ready(view) = &sf.view else { return };
        if !matches!(view.as_ref(), FileView::Text { .. }) {
            return;
        }
        for (old_side, side) in [(true, &sf.change.old), (false, &sf.change.new)] {
            let Some(side) = side else { continue };
            let key = (side.id, theme);
            if self.hl_pending.contains(&key) || self.hl_cache.get(&key).is_some() {
                continue;
            }
            self.hl_pending.insert(key);
            let view = view.clone();
            let path = side.path.clone();
            let highlighter = self.highlighter.clone();
            self.pool.spawn(format!("Highlighting {path}"), move |ctx, send| {
                let FileView::Text { diff, .. } = view.as_ref() else { return };
                let lines = if old_side { &diff.old.lines } else { &diff.new.lines };
                let result = highlighter.highlight(&path, lines, theme, &|| ctx.is_cancelled()).map(Arc::new);
                send(JobResult::Highlight { key, result });
            });
        }
    }

    // ---- actions ----

    fn apply(&mut self, action: Action) {
        match action {
            Action::OpenDialog => {
                if let Some(path) = rfd::FileDialog::new().set_title("Open repository").pick_folder() {
                    self.open_repo_in_tab(&path);
                }
            }
            Action::OpenRepo(path) => self.open_repo_in_tab(&path),
            Action::SwitchTab(i) => self.switch_tab(i),
            Action::ShareThreads => {
                if let Some(rs) = &self.rs {
                    match review_core::review::sharing::export(rs.repo.root(), &rs.threads) {
                        Ok(n) => self.toast(format!("Wrote {n} thread(s) to .reviews/")),
                        Err(e) => self.error = Some(format!("{e:#}")),
                    }
                }
            }
            Action::ImportThreads => {
                if let (Some(rs), Some(store)) = (&self.rs, &self.store) {
                    match review_core::review::sharing::import(store, rs.repo.root()) {
                        Ok(r) => {
                            let msg = format!("Imported {} thread(s), {} comment(s); {} file(s) skipped", r.threads_added, r.comments_added, r.files_skipped.len());
                            self.toast(msg);
                            self.load_threads();
                        }
                        Err(e) => self.error = Some(format!("{e:#}")),
                    }
                }
            }
            Action::CheckUpdates => self.check_for_updates(true),
            Action::InstallUpdate => self.install_update(),
            Action::AddBookmark => self.add_bookmark(),
            Action::OpenBookmark(id) => self.open_bookmark(id),
            Action::RenameBookmark(id, note) => self.rename_bookmark(id, &note),
            Action::DeleteBookmark(id) => self.delete_bookmark(id),
            Action::ShowBookmarks => self.show_bookmarks(),
            Action::OpenPrefs => self.open_prefs(),
            Action::SavePrefs => self.save_prefs(),
            Action::CloseTab(i) => self.close_tab(i),
            Action::NewTab => {
                if self.rs.is_some() {
                    self.new_tab();
                }
                if let Some(path) = rfd::FileDialog::new().set_title("Open repository").pick_folder() {
                    self.open_repo_in_tab(&path);
                }
            }
            Action::Reload => {
                let Some(rs) = self.rs.as_ref() else { return };
                let root = rs.repo.root().to_path_buf();
                let current = rs.commit.as_ref().map(|c| {
                    (c.info.id, c.parent_idx, c.file.as_ref().map(|f| f.change.path().to_string()))
                });
                self.open_repo(&root);
                if let Some((id, parent, path)) = current {
                    self.select_commit_by_id(id, parent, path, true);
                }
            }
            Action::SelectCommit(idx) => {
                if let Some(info) = self.rs.as_ref().and_then(|rs| rs.commits.get(idx).cloned()) {
                    self.select_commit(info, 0, None, true);
                }
            }
            Action::NextCommit | Action::PrevCommit => {
                let Some(rs) = self.rs.as_mut() else { return };
                let next = match (rs.selected_visible_index(), &action) {
                    (None, _) => 0,
                    (Some(i), Action::NextCommit) => i + 1,
                    (Some(i), _) => i.saturating_sub(1),
                };
                if next + 20 >= rs.visible.len() {
                    request_more(rs);
                }
                if let Some(&idx) = rs.visible.get(next) {
                    rs.reveal_commit = true;
                    let info = rs.commits[idx].clone();
                    self.select_commit(info, 0, None, true);
                }
            }
            Action::SelectFile(i) => self.select_file(i, HunkTarget::First, true),
            Action::NextFile | Action::PrevFile => {
                let target = HunkTarget::First;
                self.step_file(matches!(action, Action::NextFile), target);
            }
            Action::SetReviewed(i, reviewed) => self.set_reviewed(i, reviewed),
            Action::ToggleReviewed => {
                let Some(sc) = self.rs.as_ref().and_then(|rs| rs.commit.as_ref()) else { return };
                let Some(sf) = &sc.file else { return };
                let Some(index) = sf.index else { return };
                let now = sc.reviewed.contains(sf.change.path());
                self.set_reviewed(index, !now);
            }
            Action::SetParent(i) => self.set_parent(Some(i)),
            Action::CycleParent => self.set_parent(None),
            Action::NextChange => self.step_change(true),
            Action::PrevChange => self.step_change(false),
            Action::ClickRow(row) => {
                let unified = self.unified;
                if let Some(sf) = self.current_file_mut()
                    && let Some(h) = sf.layout(unified).and_then(|l| l.hunks.iter().position(|r| r.contains(&row)))
                {
                    sf.current_hunk = Some(h);
                }
            }
            Action::Back | Action::Forward => {
                let Some(rs) = self.rs.as_mut() else { return };
                let loc = if action == Action::Back { rs.history.back() } else { rs.history.forward() };
                if let Some(loc) = loc {
                    self.navigate_to(loc);
                }
            }
            Action::ToggleWhitespace => {
                self.opts.ignore_whitespace = !self.opts.ignore_whitespace;
                self.save_pref("ignore_whitespace", self.opts.ignore_whitespace);
                self.reload_view();
            }
            Action::ToggleIntraLine => {
                self.opts.intra_line = !self.opts.intra_line;
                self.save_pref("intra_line", self.opts.intra_line);
                self.reload_view();
            }
            Action::ToggleUnified => {
                self.unified = !self.unified;
                self.save_pref("unified", self.unified);
                let unified = self.unified;
                if let Some(sf) = self.current_file_mut() {
                    sf.reveal_current_hunk(unified);
                }
            }
            Action::ToggleAiOnly => {
                let Some(rs) = self.rs.as_mut() else { return };
                rs.ai_only = !rs.ai_only;
                rs.refilter();
                rs.reveal_commit = true;
                if rs.visible.len() < 50 {
                    request_more(rs);
                }
            }
            Action::ExpandFile => {
                let Some(rs) = self.rs.as_mut() else { return };
                let Some(sf) = rs.commit.as_mut().and_then(|c| c.file.as_mut()) else { return };
                let expand = match &sf.view {
                    ViewState::Collapsed(_) => true,
                    ViewState::Ready(v) => {
                        let large = matches!(v.as_ref(), FileView::Placeholder(Placeholder::TooLarge { .. }));
                        sf.force |= large;
                        large
                    }
                    _ => false,
                };
                if expand {
                    request_view(&self.pool, &rs.repo, sf, self.opts, &mut self.view_cache);
                }
            }
            Action::ToggleHelp => self.show_help = !self.show_help,
            Action::SetCursor(cursor) => {
                if let Some(sf) = self.current_file_mut() {
                    sf.cursor = Some(cursor);
                    sf.selection = None;
                }
            }
            Action::GoToDefinition => self.go_to_definition(),
            Action::FindReferences => self.find_references(),
            Action::OpenCommit { id, path } => self.select_commit_by_id(id, 0, path, true),
            Action::ToggleBlame => {
                self.blame_on = !self.blame_on;
                self.save_pref("blame", self.blame_on);
            }
            Action::ToggleBlameMode => {
                self.blame_by_committer = !self.blame_by_committer;
                self.save_pref("blame_by_committer", self.blame_by_committer);
                if !self.blame_on {
                    self.blame_on = true;
                    self.save_pref("blame", true);
                }
            }
            Action::ToggleReadingOrder => {
                self.reading_order = !self.reading_order;
                self.save_pref("reading_order", self.reading_order);
                self.reorder_files();
            }
            Action::ToggleMap => self.map.open = !self.map.open,
            Action::OpenFromMap(i) => self.open_from_map(i),
            Action::OverviewColour(c) => self.map.colour = c,
            Action::MapView(v) => {
                self.map.view = v;
                if v == crate::state::MapView::Class {
                    self.class_map_from_cursor();
                }
            }
            Action::ClassMapFromCursor => self.class_map_from_cursor(),
            Action::MapRoute(i) => self.select_route(i),
            Action::OpenMapTarget { old, path, line } => self.open_map_target(old, &path, line),
            Action::ToggleAllFiles => {
                self.show_all_files = !self.show_all_files;
                if self.show_all_files {
                    self.request_tree();
                }
            }
            Action::OpenTreeFile(path) => self.open_tree_file(&path),
            Action::PeekTab(tab) => {
                self.peek.open = true;
                self.peek.tab = tab;
            }
            Action::PeekSelect(i) => {
                if let Some(def) = self.peek.definition.as_mut() {
                    match &mut def.state {
                        crate::state::DefinitionState::Ready { selected, .. } | crate::state::DefinitionState::Lsp { selected, .. } => {
                            *selected = i
                        }
                        _ => {}
                    }
                }
                self.load_snippet();
            }
            Action::OpenDefinition => self.open_definition(),
            Action::OpenReference(i) => self.open_reference(i),
            Action::ClosePeek => self.peek.open = false,
            Action::GoToLine { path, line } => self.go_to_changed_line(&path, line),
            Action::ComputeRisks(ids) => self.compute_risks(ids),
            Action::PickaxeSearch => {
                self.peek.open = true;
                self.peek.tab = crate::state::PeekTab::History;
                self.pickaxe_search();
            }
            Action::LineHistory => self.line_history(),
            Action::OpenPickaxeHit { commit, path } => self.select_commit_by_id(commit, 0, Some(path), true),
            Action::OpenHistoryStep(i) => self.open_history_step(i),
            Action::BisectMark(m) => self.bisect_mark(m),
            Action::BisectReset => {
                self.bisect = Default::default();
                self.bisect_verdict = None;
            }
            Action::BisectGo => self.bisect_go(),
            Action::LaravelTab(t) => {
                self.peek.open = true;
                self.peek.tab = crate::state::PeekTab::Laravel;
                self.laravel.tab = t;
            }
            Action::CheckAdvisories => self.check_advisories(),
            Action::ArtisanRoutes => self.artisan_routes(),
            Action::OpenRoute(i) => self.open_route_action(i),
            Action::OpenTestsFor(class) => self.open_tests_for(&class),
            Action::RunAnalysis => self.run_analysis(),
            Action::ShowQuality => self.show_quality(),
            Action::ToggleCoverage => {
                self.coverage_on = !self.coverage_on;
                self.save_pref("coverage", self.coverage_on);
            }
            Action::SelectTo(to) => {
                if let Some(sf) = self.current_file_mut() {
                    match sf.cursor {
                        Some(from) if from.side == to.side => {
                            sf.selection = Some((to.side, from.line.min(to.line), from.line.max(to.line)));
                        }
                        _ => sf.cursor = Some(to),
                    }
                }
            }
            Action::StartComment => self.start_comment(),
            Action::SaveComment => self.save_comment(),
            Action::ReplyTo(id) => self.reply_to(id),
            Action::EditComment(id) => self.edit_comment(id),
            Action::DeleteComment(id) => self.delete_comment(id),
            Action::SetThreadStatus(id, status) => self.set_thread_status(id, status),
            Action::GoToThread(id) => self.go_to_thread(id),
            Action::NextThread => self.step_thread(true),
            Action::PrevThread => self.step_thread(false),
            Action::CommentScope(scope) => self.peek.comment_scope = scope,
            Action::CommentStatusFilter(f) => self.peek.status_filter = f,
            Action::WriteFeedback => self.export_feedback(false),
            Action::CopyFeedback => self.export_feedback(true),
            Action::SaveReport => self.save_report(),
            Action::OpenCompare => self.open_compare(),
            Action::CompareRange(spec) => self.compare_range(&spec),
            Action::ExitRange => self.exit_range(),
            Action::SelectWholeRange => self.select_whole_range(),
            Action::OpenSettings => self.open_settings(),
            Action::SaveSettings => self.save_settings(),
            Action::CloseDialogs => {
                self.prefs_dialog = None;
                self.comment_editor = None;
                self.compare = None;
                self.settings_dialog = None;
            }
            Action::LoadMoreCommits => {
                if let Some(rs) = self.rs.as_mut() {
                    request_more(rs);
                }
            }
        }
    }

    fn current_file_mut(&mut self) -> Option<&mut SelectedFile> {
        self.rs.as_mut()?.commit.as_mut()?.file.as_mut()
    }

    /// Re-sort the changed files in the current order, keeping the open file selected.
    fn reorder_files(&mut self) {
        let Some(rs) = self.rs.as_mut() else { return };
        let Some(sc) = rs.commit.as_mut() else { return };
        let FilesState::Ready(files) = &mut sc.files else { return };
        order_files(files, self.reading_order, &rs.settings);
        if let Some(sf) = sc.file.as_mut()
            && sf.index.is_some()
        {
            sf.index = files.iter().position(|f| f.path() == sf.change.path());
        }
        sc.reveal_file = true;
    }

    fn step_file(&mut self, forward: bool, target: HunkTarget) -> bool {
        let Some(sc) = self.rs.as_ref().and_then(|rs| rs.commit.as_ref()) else { return false };
        let count = sc.files().len();
        let next = match (sc.file.as_ref().and_then(|f| f.index), forward) {
            (None, _) if count > 0 => 0,
            (Some(i), true) if i + 1 < count => i + 1,
            (Some(i), false) if i > 0 => i - 1,
            _ => return false,
        };
        self.select_file(next, target, true);
        true
    }

    /// Move to the next/previous change, continuing into the neighbouring file at the ends.
    fn step_change(&mut self, forward: bool) {
        let unified = self.unified;
        if let Some(sf) = self.current_file_mut()
            && matches!(sf.view, ViewState::Ready(_))
        {
            let count = sf.hunk_count();
            let next = match (sf.current_hunk, forward) {
                (None, true) if count > 0 => Some(0),
                (None, false) if count > 0 => Some(count - 1),
                (Some(h), true) if h + 1 < count => Some(h + 1),
                (Some(h), false) if h > 0 => Some(h - 1),
                _ => None,
            };
            if let Some(h) = next {
                sf.current_hunk = Some(h);
                sf.reveal_current_hunk(unified);
                return;
            }
        }
        let target = if forward { HunkTarget::First } else { HunkTarget::Last };
        self.step_file(forward, target);
    }

    fn set_reviewed(&mut self, index: usize, reviewed: bool) {
        let Some(rs) = self.rs.as_mut() else { return };
        let Some(sc) = rs.commit.as_mut() else { return };
        let Some(path) = sc.files().get(index).map(|f| f.path().to_string()) else { return };
        if let Some(store) = &self.store
            && let Err(e) = store.set_reviewed(rs.repo.root(), &sc.review_key(), &path, reviewed)
        {
            self.error = Some(format!("{e:#}"));
        }
        if reviewed {
            sc.reviewed.insert(path);
        } else {
            sc.reviewed.remove(&path);
        }
    }

    /// Switch the parent a merge commit is compared against; `None` cycles to the next one.
    fn set_parent(&mut self, parent: Option<usize>) {
        let Some(sc) = self.rs.as_ref().and_then(|rs| rs.commit.as_ref()) else { return };
        let n = sc.info.parents.len();
        if n < 2 {
            return;
        }
        let idx = parent.unwrap_or((sc.parent_idx + 1) % n);
        if idx == sc.parent_idx {
            return;
        }
        let path = sc.file.as_ref().map(|f| f.change.path().to_string());
        let info = sc.info.clone();
        self.select_commit(info, idx, path, true);
    }

    // ---- input ----

    fn keyboard(&mut self, ctx: &egui::Context) -> Vec<Action> {
        let mut a = Vec::new();
        if ctx.text_edit_focused()
            || self.comment_editor.is_some()
            || self.compare.is_some()
            || self.settings_dialog.is_some()
            || self.prefs_dialog.is_some()
        {
            return a;
        }
        let mut scroll = None;
        let mut h_delta = 0.0;
        ctx.input_mut(|i| {
            let none = Modifiers::NONE;
            if i.consume_key(Modifiers::COMMAND, Key::O) {
                a.push(Action::OpenDialog);
            }
            if i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::D) {
                a.push(Action::ShowBookmarks);
            } else if i.consume_key(Modifiers::COMMAND, Key::D) {
                a.push(Action::AddBookmark);
            }
            if i.consume_key(Modifiers::COMMAND, Key::Comma) {
                a.push(Action::OpenPrefs);
            }
            if i.consume_key(Modifiers::COMMAND, Key::T) {
                a.push(Action::NewTab);
            }
            if i.consume_key(Modifiers::COMMAND, Key::W) {
                a.push(Action::CloseTab(self.active_tab_index()));
            }
            if i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::Tab) {
                let n = self.tabs.len();
                a.push(Action::SwitchTab((self.active_tab_index() + n - 1) % n));
            } else if i.consume_key(Modifiers::CTRL, Key::Tab) {
                a.push(Action::SwitchTab((self.active_tab_index() + 1) % self.tabs.len()));
            }
            if i.consume_key(Modifiers::ALT, Key::ArrowLeft) {
                a.push(Action::Back);
            }
            if i.consume_key(Modifiers::ALT, Key::ArrowRight) {
                a.push(Action::Forward);
            }
            if i.consume_key(Modifiers::ALT, Key::ArrowDown) {
                a.push(Action::NextFile);
            }
            if i.consume_key(Modifiers::ALT, Key::ArrowUp) {
                a.push(Action::PrevFile);
            }
            if i.consume_key(Modifiers::SHIFT, Key::F12) {
                a.push(Action::FindReferences);
            }
            if i.consume_key(Modifiers::NONE, Key::F12) {
                a.push(Action::GoToDefinition);
            }
            if i.consume_key(Modifiers::SHIFT, Key::B) {
                a.push(Action::ToggleBlameMode);
            }
            if i.consume_key(Modifiers::SHIFT, Key::F7) || i.consume_key(Modifiers::SHIFT, Key::N) {
                a.push(Action::PrevChange);
            }
            if i.consume_key(none, Key::F7) || i.consume_key(none, Key::N) {
                a.push(Action::NextChange);
            }
            let simple = [
                (Key::P, Action::PrevChange),
                (Key::CloseBracket, Action::NextFile),
                (Key::OpenBracket, Action::PrevFile),
                (Key::J, Action::NextCommit),
                (Key::K, Action::PrevCommit),
                (Key::U, Action::ToggleUnified),
                (Key::W, Action::ToggleWhitespace),
                (Key::I, Action::ToggleIntraLine),
                (Key::R, Action::ToggleReviewed),
                (Key::M, Action::CycleParent),
                (Key::A, Action::ToggleAiOnly),
                (Key::Enter, Action::ExpandFile),
                (Key::B, Action::ToggleBlame),
                (Key::T, Action::ToggleAllFiles),
                (Key::G, Action::ToggleReadingOrder),
                (Key::D, Action::ToggleMap),
                (Key::O, Action::OpenDefinition),
                (Key::C, Action::StartComment),
                (Key::V, Action::ToggleCoverage),
                (Key::Q, Action::ShowQuality),
                (Key::H, Action::LineHistory),
                (Key::L, Action::LaravelTab(self.laravel.tab)),
                (Key::Period, Action::NextThread),
                (Key::Comma, Action::PrevThread),
                (Key::F5, Action::Reload),
                (Key::F1, Action::ToggleHelp),
                (Key::Questionmark, Action::ToggleHelp),
            ];
            for (key, action) in simple {
                if i.consume_key(none, key) {
                    a.push(action);
                }
            }
            if i.consume_key(none, Key::Escape) {
                if self.show_help {
                    a.push(Action::ToggleHelp);
                } else if self.peek.open {
                    a.push(Action::ClosePeek);
                }
            }
            for (key, s) in [
                (Key::ArrowDown, KeyScroll::Lines(1.0)),
                (Key::ArrowUp, KeyScroll::Lines(-1.0)),
                (Key::PageDown, KeyScroll::Pages(1.0)),
                (Key::Space, KeyScroll::Pages(1.0)),
                (Key::PageUp, KeyScroll::Pages(-1.0)),
                (Key::Home, KeyScroll::Top),
                (Key::End, KeyScroll::Bottom),
            ] {
                if i.consume_key(none, key) {
                    scroll = Some(s);
                }
            }
            if i.consume_key(none, Key::ArrowRight) {
                h_delta += H_SCROLL_STEP;
            }
            if i.consume_key(none, Key::ArrowLeft) {
                h_delta -= H_SCROLL_STEP;
            }
        });
        self.key_scroll = scroll;
        self.h_delta = h_delta;
        a
    }

    // ---- drawing ----

    fn status_bar(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            let running = self.pool.running();
            let loading_commits = self.rs.as_ref().is_some_and(|rs| rs.pager_waiting);
            if running.is_empty() && !loading_commits {
                ui.weak("Ready");
            } else {
                ui.spinner();
                let mut labels: Vec<String> = running
                    .iter()
                    .map(|t| match t.progress {
                        Some(p) => format!("{} {:.0}%", t.label, p * 100.0),
                        None => t.label.clone(),
                    })
                    .collect();
                if loading_commits {
                    labels.insert(0, "Loading commits".into());
                }
                ui.weak(labels.join(" · "));
            }
            if let Some((msg, _)) = &self.toast {
                ui.separator();
                ui.label(RichText::new(msg).color(ui::palette(ui).accent));
            }
            if let Some(err) = self.error.clone() {
                ui.separator();
                if ui
                    .label(RichText::new(format!("⚠ {err}")).color(ui.visuals().error_fg_color))
                    .on_hover_text("Click to dismiss")
                    .clicked()
                {
                    self.error = None;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(rs) = &self.rs {
                    ui.weak(rs.repo.root().display().to_string());
                    if rs.watcher.is_some() {
                        let resp = ui.weak("live").on_hover_text("New commits appear automatically (live refresh)");
                        let dot = egui::pos2(resp.rect.left() - 7.0, resp.rect.center().y);
                        ui.painter().circle_filled(dot, 3.5, ui::palette(ui).status(review_core::git::ChangeStatus::Added));
                        ui.add_space(8.0);
                    }
                }
            });
        });
    }

    fn welcome(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let chrome = ui::theme::chrome(ui);
        let width = ui.available_width().min(440.0);
        ui.vertical_centered(|ui| {
            ui.add_space((ui.available_height() / 5.0).max(16.0));
            if let Some(logo) = logo(ui.ctx()) {
                ui.add(egui::Image::new(&logo).fit_to_exact_size(egui::vec2(72.0, 72.0)));
            }
            ui.add_space(8.0);
            ui.label(RichText::new("Simple Review").font(ui::theme::bold(24.0)));
            ui.label(RichText::new("Review code changes commit by commit.").color(chrome.muted));
            ui.add_space(20.0);
            ui.allocate_ui_with_layout(egui::vec2(width, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(width);
                let open_tint = chrome.accent;
                if ui::theme::card(ui, ui::theme::Glyph::Folder, open_tint, "Open repository…", "Pick a folder with a Git repository (Cmd/Ctrl+O)").clicked() {
                    actions.push(Action::OpenDialog);
                }
                if !self.recent.is_empty() {
                    ui.add_space(12.0);
                    ui::theme::section(ui, "Recent");
                    ui.add_space(2.0);
                    let tint = egui::Color32::from_rgb(0x8e, 0x8e, 0x93);
                    for path in &self.recent {
                        let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
                        let parent = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
                        if ui::theme::card(ui, ui::theme::Glyph::Branch, tint, &name, &parent).clicked() {
                            actions.push(Action::OpenRepo(path.clone()));
                        }
                    }
                }
            });
        });
    }

    fn central(&mut self, ui: &mut Ui, actions: &mut Vec<Action>) {
        let theme = self.theme();
        let unified = self.unified;
        let key_scroll = self.key_scroll.take();
        let h_delta = std::mem::take(&mut self.h_delta);
        let (old_key, new_key) = self.blame_keys();
        let blame_old = self.blame_for(&old_key);
        let blame_new = self.blame_for(&new_key);
        let blame_on = self.blame_on;
        let by_committer = self.blame_by_committer;
        let marks = self.thread_marks();
        let warnings = self.file_warnings();
        let quality = (self.peek.open && self.peek.tab == crate::state::PeekTab::Quality).then(|| self.quality_view());
        let secret_count = self
            .rs
            .as_ref()
            .and_then(|rs| rs.commit.as_ref())
            .and_then(|sc| self.secret_scans.get(&(sc.parent(), sc.info.id)))
            .map_or(0, Vec::len);
        let coverage_on = self.coverage_on;
        let laravel_key = self.rs.as_ref().and_then(|rs| rs.commit.as_ref()).map(|sc| (sc.parent(), sc.info.id));
        let trusted = self.trusted();
        let bisect_verdict = self.bisect_verdict.clone();
        let comments = (self.peek.open && self.peek.tab == crate::state::PeekTab::Comments).then(|| self.comments_view());
        if comments.is_some() {
            self.peek.reveal_thread = false;
        }
        let range_label = self.rs.as_ref().and_then(|rs| rs.range.as_ref()).map(|r| r.label.clone());
        let Some(rs) = self.rs.as_mut() else {
            self.welcome(ui, actions);
            return;
        };
        let Some(sc) = rs.commit.as_mut() else {
            ui.centered_and_justified(|ui| {
                if rs.pager_done && rs.commits.is_empty() {
                    ui.label("This repository has no commits.");
                } else {
                    ui.spinner();
                }
            });
            return;
        };
        ui::header::commit_details(ui, sc, range_label.as_deref(), actions);
        if let Some(verdict) = &bisect_verdict {
            ui::header::bisect_bar(ui, verdict, actions);
        }
        if secret_count > 0
            && ui
                .button(RichText::new(format!("⚠ This commit adds {secret_count} possible secret(s): show")).color(ui::palette(ui).warn))
                .clicked()
        {
            actions.push(Action::ShowQuality);
        }
        let views = [(false, "Diff", "The selected file's changes (d)"), (true, "Map", "The commit as a diagram (d)")];
        if ui::theme::segmented(ui, self.map.open, &views, false).is_some_and(|v| v != self.map.open) {
            actions.push(Action::ToggleMap);
        }
        ui.separator();
        if self.map.open {
            ui::map::show(ui, &mut self.map, sc, &rs.settings, actions);
            return;
        }
        let reviewed = sc.file.as_ref().is_some_and(|f| sc.reviewed.contains(f.change.path()));
        let Some(sf) = sc.file.as_mut() else {
            ui.centered_and_justified(|ui| match &sc.files {
                FilesState::Loading => {
                    ui.spinner();
                }
                FilesState::Ready(f) if f.is_empty() => {
                    ui.label("No files changed against this parent.");
                }
                _ => {
                    ui.label("Select a file.");
                }
            });
            return;
        };
        ui::header::file_header(ui, sf, reviewed, unified, actions);
        ui.separator();

        let side_blame = |side: Side| -> Option<&Blame> {
            let b = if side == Side::Old { &blame_old } else { &blame_new };
            b.as_deref().and_then(|r| r.as_ref().ok())
        };
        if self.peek.open {
            let cursor = sf.cursor;
            let cursor_blame = cursor.and_then(|c| side_blame(c.side).map(|b| (c, b)));
            let shown = side_blame(cursor.map_or(Side::New, |c| c.side)).or_else(|| side_blame(Side::New));
            let error = [&blame_old, &blame_new].into_iter().flatten().find_map(|r| r.as_ref().as_ref().err().map(String::as_str));
            let info = ui::peek::BlameInfo {
                enabled: blame_on,
                loading: blame_on && (blame_new.is_none() && new_key.is_some() || blame_old.is_none() && old_key.is_some()),
                line: cursor.map(|c| (c.line + 1, cursor_blame.and_then(|(_, b)| b.commit_for_line(c.line as usize)))),
                by_author: shown.map(|b| b.share(false)).unwrap_or_default(),
                by_committer: shown.map(|b| b.share(true)).unwrap_or_default(),
                error,
            };
            let peek = egui::Panel::bottom("peek")
                .resizable(true)
                .default_size(self.prefs.peek_height)
                .min_size(120.0)
                .show(ui, |ui| {
                    // Fill the panel so short tabs don't shrink it (egui keeps the laid-out size).
                    ui.set_min_height(ui.available_height());
                    let has_file = true;
                    let laravel_view = laravel_key.map(|k| ui::laravel::LaravelView {
                        data: self.laravel.data.get(&k),
                        advisories: self.laravel.advisories.get(&k),
                        artisan: self.laravel.artisan.get(&k),
                        trusted,
                    });
                    let laravel = laravel_view.map(|v| (self.laravel.tab, &mut self.laravel.route_filter, v));
                    let bookmarks = Some((rs.bookmarks.as_slice(), &mut self.bookmark_notes));
                    let impact = laravel_key.and_then(|k| self.map.impact.get(&k));
                    ui::peek::show(ui, &self.peek, &info, comments.as_ref(), quality.as_ref(), Some((&mut self.history_panel, has_file)), laravel, bookmarks, impact, actions)
                });
            // Remember the height the user drags the panel's top edge to (not heights egui
            // imposes to make it fit), and save it when the drag ends.
            let rect = peek.response.rect;
            self.peek_rect = rect;
            let (down, origin) = ui.input(|i| (i.pointer.any_down(), i.pointer.press_origin()));
            let on_edge = origin.is_some_and(|p| (p.y - rect.top()).abs() <= 8.0 && rect.x_range().contains(p.x));
            if down && (on_edge || self.peek_resizing) {
                self.peek_resizing = true;
                self.prefs.peek_height = rect.height();
            } else if !down && std::mem::take(&mut self.peek_resizing)
                && let Some(store) = &self.store
            {
                self.prefs.save(store);
            }
        }

        let message = |ui: &mut Ui, text: String, button: Option<&str>, actions: &mut Vec<Action>| {
            ui.vertical_centered(|ui| {
                ui.add_space(ui.available_height() / 3.0);
                ui.label(text);
                if let Some(label) = button
                    && ui.button(label).clicked()
                {
                    actions.push(Action::ExpandFile);
                }
            });
        };
        match &sf.view {
            ViewState::Collapsed(reason) => {
                message(ui, format!("Diff hidden: {reason}."), Some("Show diff (Enter)"), actions);
            }
            ViewState::Loading => {
                ui.centered_and_justified(|ui| ui.spinner());
            }
            ViewState::Error(e) => {
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            ViewState::Ready(view) => match view.as_ref() {
                FileView::Placeholder(p) => {
                    let (text, button) = placeholder_text(p);
                    message(ui, text, button, actions);
                }
                FileView::Text { .. } => {
                    let Some(layout) = sf.layout(unified) else { return };
                    if layout.rows.is_empty() {
                        message(ui, "Empty file.".into(), None, actions);
                        return;
                    }
                    if layout.hunks.is_empty() && !sf.single_pane() {
                        let why = if self.opts.ignore_whitespace { " (whitespace only)" } else { "" };
                        ui.weak(format!("No content changes{why}."));
                    }
                    let rows = layout.rows.clone();
                    let hunks = layout.hunks.clone();
                    let hl = |side: &Option<review_core::git::FileSide>, cache: &mut LruCache<HighlightKey, Arc<Highlighted>>| {
                        side.as_ref().and_then(|s| cache.get(&(s.id, theme)))
                    };
                    let hl_old = hl(&sf.change.old, &mut self.hl_cache);
                    let hl_new = hl(&sf.change.new, &mut self.hl_cache);
                    let view = view.clone();
                    let FileView::Text { diff, .. } = view.as_ref() else { unreachable!() };
                    let input = DiffInput {
                        rows: &rows,
                        hunks: &hunks,
                        old: &diff.old.lines,
                        new: &diff.new.lines,
                        hl_old: hl_old.as_deref(),
                        hl_new: hl_new.as_deref(),
                        unified: unified || sf.single_pane(),
                        single: sf.single_pane(),
                        current_hunk: sf.current_hunk,
                        max_line_chars: sf.max_line_chars,
                        blame: blame_on.then(|| BlameInput { old: side_blame(Side::Old), new: side_blame(Side::New), by_committer }),
                        selection: sf.selection,
                        threads: &marks,
                        warnings: &warnings,
                        uncovered: if coverage_on { sf.quality.as_ref().and_then(|q| q.uncovered.as_deref()).unwrap_or(&[]) } else { &[] },
                        cursor: sf.cursor,
                    };
                    sf.h_scroll += h_delta;
                    ui::diff::show(ui, &input, &mut sf.scroll_to_row, &mut sf.h_scroll, key_scroll, actions);
                }
            },
        }
    }
}

/// The app icon as a texture, decoded once.
fn logo(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let id = egui::Id::new("app_logo");
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return Some(t);
    }
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../icons/128x128.png")).ok()?;
    let image = egui::ColorImage::from_rgba_unmultiplied([icon.width as usize, icon.height as usize], &icon.rgba);
    let texture = ctx.load_texture("app_logo", image, egui::TextureOptions::LINEAR);
    ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
    Some(texture)
}

fn placeholder_text(p: &Placeholder) -> (String, Option<&'static str>) {
    let sizes = |old: &Option<u64>, new: &Option<u64>| match (old, new) {
        (Some(o), Some(n)) => format!("{} -> {}", human_size(*o), human_size(*n)),
        (None, Some(n)) => format!("added, {}", human_size(*n)),
        (Some(o), None) => format!("deleted, was {}", human_size(*o)),
        (None, None) => String::new(),
    };
    match p {
        Placeholder::Binary { old_size, new_size } => (format!("Binary file ({})", sizes(old_size, new_size)), None),
        Placeholder::Image { old_size, new_size } => (format!("Image ({})", sizes(old_size, new_size)), None),
        Placeholder::LfsPointer { oid, size } => (format!("Git LFS object {oid} ({})", human_size(*size)), None),
        Placeholder::TooLarge { bytes, lines } => (
            format!("Large file: {} in {lines} lines.", human_size(*bytes as u64)),
            Some("Render anyway (Enter)"),
        ),
        Placeholder::Submodule { old, new } => (
            format!(
                "Submodule {} -> {}",
                old.as_deref().unwrap_or("(none)"),
                new.as_deref().unwrap_or("(removed)")
            ),
            None,
        ),
    }
}

/// Sort changed files in reading order (see `reading_order`) or by path.
fn order_files(files: &mut [review_core::git::FileChange], reading_order: bool, settings: &review_core::settings::RepoSettings) {
    if reading_order {
        review_core::laravel::reading_order::sort_for_reading(files, |p| settings.is_ignored(p) || is_generated(p));
    } else {
        files.sort_by(|a, b| a.path().cmp(b.path()));
    }
}

fn request_more(rs: &mut RepoState) {
    if rs.pager_done || rs.pager_waiting {
        return;
    }
    if let Some(p) = &rs.pager {
        p.request(NEXT_PAGE);
        rs.pager_waiting = true;
    }
}

/// Start computing the view for `sf`, or take it from the cache.
fn request_view(
    pool: &tabs::Jobs,
    repo: &Repo,
    sf: &mut SelectedFile,
    opts: DiffOptions,
    cache: &mut LruCache<ViewKey, Arc<FileView>>,
) {
    if let Some(token) = sf.token.take() {
        token.cancel();
    }
    let key = ViewKey::for_change(&sf.change, opts, sf.force);
    sf.key = Some(key.clone());
    if let Some(view) = cache.get(&key) {
        sf.set_view(view);
        if !sf.apply_pending_line(false) {
            sf.reveal_current_hunk(false);
        }
        return;
    }
    sf.view = ViewState::Loading;
    let repo = repo.clone();
    let change = sf.change.clone();
    let force = sf.force;
    sf.token = Some(pool.spawn(format!("Diffing {}", change.path()), move |ctx, send| {
        let result = file_view::load(&repo, &change, opts, force).map(Arc::new).map_err(|e| format!("{e:#}"));
        if !ctx.is_cancelled() {
            send(JobResult::View { key, result });
        }
    }));
}

impl eframe::App for ReviewApp {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.poll();
        let ctx = ui.ctx().clone();
        let mut actions = self.keyboard(&ctx);

        let toolbar = ui::header::ToolbarState {
            repo_name: self.rs.as_ref().map(|rs| {
                rs.repo.root().file_name().map_or_else(|| rs.repo.root().display().to_string(), |n| n.to_string_lossy().into_owned())
            }),
            recent: &self.recent,
            can_back: self.rs.as_ref().is_some_and(|rs| rs.history.can_back()),
            can_forward: self.rs.as_ref().is_some_and(|rs| rs.history.can_forward()),
            opts: self.opts,
            unified: self.unified,
            blame_on: self.blame_on,
            blame_by_committer: self.blame_by_committer,
            range: self.rs.as_ref().and_then(|rs| rs.range.as_ref()).map(|r| r.label.clone()),
            update: self.update_available.as_ref().map(|u| (u.version.clone(), u.notes.clone().unwrap_or_default())),
            open_comments: self.rs.as_ref().map_or(0, |rs| {
                rs.threads.iter().filter(|t| t.status == review_core::review::ThreadStatus::Open).count()
            }),
        };
        let (tab_labels, active_tab) = self.tab_labels();
        let chrome = ui::theme::chrome(ui);
        if self.rs.is_some() || tab_labels.len() > 1 {
            egui::Panel::top("tab_strip")
                .frame(egui::Frame::new().fill(chrome.sidebar).inner_margin(egui::Margin { left: 8, right: 8, top: 3, bottom: 3 }))
                .show(ui, |ui| ui::header::tab_strip(ui, &tab_labels, active_tab, &mut actions));
        }
        egui::Panel::top("toolbar")
            .frame(egui::Frame::new().fill(chrome.content).inner_margin(egui::Margin { left: 10, right: 10, top: 5, bottom: 5 }))
            .show(ui, |ui| ui::header::toolbar(ui, &toolbar, &mut actions));
        egui::Panel::bottom("status")
            .frame(egui::Frame::new().fill(chrome.sidebar).inner_margin(egui::Margin::symmetric(12, 4)))
            .show(ui, |ui| self.status_bar(ui));

        let show_all = self.show_all_files;
        let reading_order = self.reading_order;
        let bisect = self.bisect_marks();
        if let Some(rs) = self.rs.as_mut() {
            egui::Panel::left("sidebar")
                .default_size(400.0)
                .min_size(260.0)
                .frame(egui::Frame::new().fill(chrome.sidebar).inner_margin(egui::Margin { left: 8, right: 8, top: 6, bottom: 0 }))
                .show(ui, |ui| {
                if let Some(sc) = rs.commit.as_mut() {
                    let settings = &rs.settings;
                    let files = egui::Panel::bottom("files_panel")
                        .frame(egui::Frame::new().inner_margin(egui::Margin { left: 0, right: 0, top: 8, bottom: 6 }))
                        .resizable(true)
                        .default_size(ui.available_height() * 0.4)
                        .min_size(120.0)
                        .show(ui, |ui| {
                            // Fill the panel: egui keeps the laid-out size, so a short list (or the
                            // loading spinner) would otherwise shrink it for good.
                            ui.set_min_height(ui.available_height());
                            ui::files::show(ui, sc, settings, show_all, reading_order, &mut self.file_filter, &mut actions)
                        });
                    self.files_panel_rect = files.response.rect;
                }
                let (good, bad, skip) = (bisect.0.clone(), bisect.1, bisect.2.clone());
                let marks = ui::commits::Marks { risks: &self.risks, good, bad, skip };
                ui::commits::show(ui, rs, &marks, &mut actions);
            });
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(chrome.content).inner_margin(egui::Margin { left: 14, right: 8, top: 10, bottom: 4 }))
            .show(ui, |ui| self.central(ui, &mut actions));
        ui::help::show(&ctx, &mut self.show_help);
        if let Some(editor) = self.comment_editor.as_mut() {
            ui::dialogs::comment_editor(&ctx, editor, &mut actions);
        }
        if let Some(d) = self.compare.as_mut() {
            ui::dialogs::compare(&ctx, d, &mut actions);
        }
        if let Some(d) = self.settings_dialog.as_mut() {
            ui::dialogs::settings(&ctx, d, &mut actions);
        }
        if let Some(d) = self.prefs_dialog.as_mut() {
            ui::dialogs::prefs(&ctx, d, &mut actions);
        }
        self.track_zoom();

        for action in actions {
            self.apply(action);
        }
    }
}

#[path = "code_nav.rs"]
mod code_nav;

#[path = "review_ui.rs"]
mod review_ui;

#[path = "quality_ui.rs"]
mod quality_ui;

#[path = "history_ui.rs"]
mod history_ui;

#[path = "tabs.rs"]
pub(crate) mod tabs;

#[path = "prefs_ui.rs"]
mod prefs_ui;

#[path = "map_ui.rs"]
mod map_ui;

#[path = "class_map_ui.rs"]
mod class_map_ui;

#[cfg(test)]
#[path = "smoke_test.rs"]
mod smoke_test;
