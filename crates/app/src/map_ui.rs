//! The Map mode of the main area: graphical views of the selected commit.

use review_core::file_view;

use super::ReviewApp;
use crate::state::{FilesState, HunkTarget, JobResult, LineCounts};

impl ReviewApp {
    /// Count added and removed lines per changed file, once per diff, while the Map is open.
    pub(super) fn ensure_line_counts(&mut self) {
        if !self.map.open {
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

    /// Leave the Map and show the diff of changed file `index`.
    pub(super) fn open_from_map(&mut self, index: usize) {
        self.map.open = false;
        self.select_file(index, HunkTarget::First, true);
    }
}
