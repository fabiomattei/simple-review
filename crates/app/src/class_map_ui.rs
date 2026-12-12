//! Map → Class: look up the class at the cursor and its neighbourhood, in the version of the
//! pane the cursor is in.

use std::sync::Arc;

use review_core::symbols::hierarchy::{self, ClassNeighbourhood};

use super::ReviewApp;
use super::map_ui::index_or_build;
use crate::state::{ClassMapState, JobResult};

impl ReviewApp {
    /// Start a lookup of the class at the cursor; without a cursor the view explains what to do.
    pub(super) fn class_map_from_cursor(&mut self) {
        let generation = self.map.class.as_ref().map_or(0, |c| c.generation + 1);
        let Some(rs) = self.rs.as_ref() else { return };
        let Some(cursor) = rs.commit.as_ref().and_then(|c| c.file.as_ref()).and_then(|f| f.cursor) else {
            self.map.class = None;
            return;
        };
        let Some((version, path)) = self.version_of(cursor.side) else { return };
        let cached = self.indexes.get(&version.commit);
        let (repo, settings, cache, commit) = (rs.repo.clone(), rs.settings.clone(), self.parse_cache.clone(), version.commit);
        self.map.class = Some(ClassMapState { version, generation, result: Err(None) });
        self.pool.spawn(format!("Finding the class at {path}:{}", cursor.line + 1), move |ctx, send| {
            let result = (|| -> anyhow::Result<Option<Arc<ClassNeighbourhood>>> {
                let index = index_or_build(&repo, commit, &settings, &cache, cached, &|| ctx.is_cancelled())?;
                let class = hierarchy::class_at(&index, &path, cursor.line, cursor.col);
                Ok(class.map(|c| Arc::new(hierarchy::neighbourhood(&index, c))))
            })()
            .map_err(|e| format!("{e:#}"));
            send(JobResult::ClassMap { generation, result });
        });
    }

    /// Install a lookup result unless a newer lookup has started since.
    pub(super) fn on_class_map(&mut self, generation: usize, result: Result<Option<Arc<ClassNeighbourhood>>, String>) {
        if let Some(state) = self.map.class.as_mut().filter(|c| c.generation == generation) {
            state.result = result.map_err(Some);
        }
    }
}
