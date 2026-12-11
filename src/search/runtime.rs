use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use super::backfill::{EmbeddingBackfillIdleState, EmbeddingBackfillScheduler};
use crate::library::storage::Library;
#[cfg(test)]
use crate::search::semantic::SemanticSearchInstallProgress;
use crate::search::semantic::{
    DEFAULT_SEMANTIC_SEARCH_MODEL, IndexResult as SearchIndexResult, LocalModelStoreStatus,
    SearchQueryResult, SemanticSearchConfig, SemanticSearchInstallController,
    SemanticSearchInstallSnapshot, SemanticSearchService,
};
#[cfg(not(test))]
use crate::search::semantic::{
    default_semantic_search_asset_descriptor, remove_semantic_search_assets,
};

#[derive(Clone, Copy, Debug)]
pub(crate) enum SemanticPerfEvent {
    ModelLoadStarted,
    ModelLoadTiming {
        assets_resolved_ms: f64,
        tokenizer_loaded_ms: f64,
        text_session_loaded_ms: f64,
        vision_session_loaded_ms: f64,
        total_ms: f64,
    },
    ModelReady,
    ImportEmbeddingStarted {
        asset_id: i64,
    },
    ImportEmbeddingFinished {
        asset_id: i64,
    },
}

#[derive(Debug)]
pub(super) enum RuntimeIndexEvent {
    Progress(String),
    ModelReady,
    IndexUpdated,
    Failed {
        asset_id: Option<i64>,
        error: String,
    },
}

#[derive(Default)]
pub(super) struct RuntimeEvents {
    pub(super) index_events: Vec<RuntimeIndexEvent>,
    pub(super) overlay_search_results: Vec<SearchQueryResult>,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum SyncServiceOutcome {
    AlreadyRunning,
    ModelStoreNotInstalled(LocalModelStoreStatus),
    StorageUnavailable,
    ServiceStarted,
    ServiceStartFailed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QueueAssetIndexOutcome {
    Queued,
    SkippedModelUnavailable,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum OverlaySearchEnqueueError {
    Unavailable,
    Failed(String),
}

/// Headless semantic search runtime: owns the worker service, model store and
/// install lifecycle, idle embedding backfill scheduling, MCP direct searches,
/// and perf telemetry, with zero UI or canvas dependencies.
#[derive(Default)]
pub(super) struct SemanticSearchRuntime {
    service: Option<SemanticSearchService>,
    local_model_store_status: Option<LocalModelStoreStatus>,
    semantic_install: SemanticSearchInstallController,
    embedding_backfill: EmbeddingBackfillScheduler,
    pending_demand_embeddings: HashSet<i64>,
    /// Searches app control waits on, apart from the overlay's query.
    direct_searches: HashMap<u64, Option<SearchQueryResult>>,
    next_search_request_id: u64,
    perf_events: Vec<SemanticPerfEvent>,
    #[cfg(test)]
    embedding_helper_for_test: crate::search::semantic::EmbeddingHelperLaunch,
}

impl SemanticSearchRuntime {
    pub(super) fn install_surface_visible(&self) -> bool {
        matches!(
            self.local_model_store_status,
            Some(
                LocalModelStoreStatus::Missing
                    | LocalModelStoreStatus::Downloading { .. }
                    | LocalModelStoreStatus::Failed(_)
            )
        )
    }

    pub(super) fn local_model_assets_available(&self) -> bool {
        self.local_model_store_status
            .as_ref()
            .is_some_and(LocalModelStoreStatus::assets_available)
    }

    /// Known to be absent, whether never downloaded or after a failed download.
    pub(super) fn local_model_needs_install(&self) -> bool {
        matches!(
            self.local_model_store_status,
            Some(LocalModelStoreStatus::Missing | LocalModelStoreStatus::Failed(_))
        )
    }

    pub(super) fn local_model_store_status(&self) -> LocalModelStoreStatus {
        self.local_model_store_status
            .clone()
            .unwrap_or(LocalModelStoreStatus::Missing)
    }

    pub(super) fn local_model_store_status_opt(&self) -> Option<&LocalModelStoreStatus> {
        self.local_model_store_status.as_ref()
    }

    pub(super) fn service_is_ready(&self) -> bool {
        self.service
            .as_ref()
            .is_some_and(SemanticSearchService::is_ready)
    }

    #[cfg(test)]
    pub(super) fn set_local_model_store_status_for_test(&mut self, status: LocalModelStoreStatus) {
        self.local_model_store_status = Some(status);
    }

    /// Services this runtime starts from now on embed images with `launch`.
    #[cfg(test)]
    pub(super) fn set_embedding_helper_for_test(
        &mut self,
        launch: crate::search::semantic::EmbeddingHelperLaunch,
    ) {
        self.embedding_helper_for_test = launch;
    }

    #[cfg(test)]
    pub(super) fn set_semantic_install_for_test(
        &mut self,
        installer: impl FnMut(std::sync::mpsc::Sender<SemanticSearchInstallProgress>) + 'static,
    ) {
        self.semantic_install.set_test_installer(installer);
    }

    #[cfg(test)]
    pub(super) fn set_service_for_test(&mut self, service: SemanticSearchService) {
        self.service = Some(service);
    }

    #[cfg(test)]
    pub(super) fn service_for_test(&self) -> Option<&SemanticSearchService> {
        self.service.as_ref()
    }

    #[cfg(test)]
    pub(super) fn set_backfill_exhausted_for_test(&mut self, exhausted: bool) {
        self.embedding_backfill.set_exhausted_for_test(exhausted);
    }

    #[cfg(test)]
    pub(super) fn backfill_exhausted_for_test(&self) -> bool {
        self.embedding_backfill.is_exhausted_for_test()
    }

    pub(super) fn remove_semantic_search_assets(
        &mut self,
        status: &mut String,
    ) -> Result<(), String> {
        self.remove_semantic_search_assets_with(status, || {
            #[cfg(not(test))]
            {
                let data_root = crate::local_data_location::resolve_data_root()?;
                remove_semantic_search_assets(
                    &data_root,
                    &default_semantic_search_asset_descriptor(),
                )
            }
            #[cfg(test)]
            Ok(())
        })
    }

    pub(super) fn remove_semantic_search_assets_with(
        &mut self,
        status: &mut String,
        remove_files: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        self.semantic_install.force_stop();
        match remove_files() {
            Ok(()) => {
                self.service = None;
                self.local_model_store_status = Some(LocalModelStoreStatus::Missing);
                self.embedding_backfill.reset();
                *status = "Semantic Search removed".to_owned();
                Ok(())
            }
            Err(error) => {
                self.local_model_store_status = Some(LocalModelStoreStatus::Failed(error.clone()));
                *status = format!("Semantic Search remove failed: {error}");
                Err(error)
            }
        }
    }

    pub(super) fn drain_perf_events(&mut self) -> Vec<SemanticPerfEvent> {
        std::mem::take(&mut self.perf_events)
    }

    /// Drop the semantic-search service so its worker thread closes the
    /// channel to the embedding helper child process. The child's
    /// `EmbeddingHelperClient::drop` impl kills the child as the worker
    /// thread unwinds. Called from the auto-update restart path before
    /// the app exits and the updater helper swaps the bundle.
    pub(super) fn shutdown_helper_processes(&mut self) {
        self.service = None;
    }

    pub(super) fn sync_service(
        &mut self,
        library: Option<&Library>,
        status: &mut String,
        canvas_image_max_side: u32,
    ) -> SyncServiceOutcome {
        if self.service.is_some() {
            return SyncServiceOutcome::AlreadyRunning;
        }

        // Tests never read this machine's model store; they opt in with a set status.
        #[cfg(test)]
        let model_store_status = self
            .local_model_store_status
            .clone()
            .unwrap_or(LocalModelStoreStatus::Missing);
        #[cfg(not(test))]
        let model_store_status = if self.local_model_store_status.is_none() {
            crate::search::semantic::initialize_default_local_model_store_status()
        } else {
            crate::search::semantic::default_local_model_store_status()
        };
        self.sync_model_store_status(model_store_status.clone(), status);
        if !self
            .local_model_store_status
            .as_ref()
            .is_some_and(LocalModelStoreStatus::assets_available)
        {
            return SyncServiceOutcome::ModelStoreNotInstalled(model_store_status);
        }

        let Some(library) = library else {
            return SyncServiceOutcome::StorageUnavailable;
        };

        let config = SemanticSearchConfig {
            model: DEFAULT_SEMANTIC_SEARCH_MODEL,
            canvas_image_max_side,
        };
        #[cfg(test)]
        let service = SemanticSearchService::with_embedding_helper(
            library.clone(),
            config,
            self.embedding_helper_for_test,
        );
        #[cfg(not(test))]
        let service = SemanticSearchService::new(library.clone(), config);
        match service {
            Ok(service) => {
                self.service = Some(service);
                SyncServiceOutcome::ServiceStarted
            }
            Err(error) => {
                *status = format!("Semantic search unavailable: {error}");
                SyncServiceOutcome::ServiceStartFailed(error)
            }
        }
    }

    pub(super) fn sync_model_store_status(
        &mut self,
        model_store_status: LocalModelStoreStatus,
        status: &mut String,
    ) {
        self.local_model_store_status = Some(model_store_status.clone());
        match &model_store_status {
            LocalModelStoreStatus::Installed => {}
            LocalModelStoreStatus::Missing | LocalModelStoreStatus::Downloading { .. } => {
                self.service = None;
            }
            LocalModelStoreStatus::Failed(error) => {
                self.service = None;
                *status = format!("Semantic Search install failed: {error}");
            }
        }
    }

    pub(super) fn drive_install(&mut self, status: &mut String) -> Option<LocalModelStoreStatus> {
        let snapshot = self.semantic_install.drain()?;
        Some(self.apply_install_snapshot(snapshot, status))
    }

    pub(super) fn start_install(&mut self, status: &mut String) -> Option<LocalModelStoreStatus> {
        let snapshot = self.semantic_install.start()?;
        Some(self.apply_install_snapshot(snapshot, status))
    }

    pub(super) fn cancel_install(&mut self, status: &mut String) -> Option<LocalModelStoreStatus> {
        let snapshot = self.semantic_install.request_cancel()?;
        Some(self.apply_install_snapshot(snapshot, status))
    }

    fn apply_install_snapshot(
        &mut self,
        snapshot: SemanticSearchInstallSnapshot,
        status: &mut String,
    ) -> LocalModelStoreStatus {
        let model_store_status = snapshot.model_store_status;
        self.local_model_store_status = Some(model_store_status.clone());
        *status = snapshot.status_message;
        model_store_status
    }

    pub(super) fn drain_events(&mut self) -> RuntimeEvents {
        let Some(service) = &self.service else {
            return RuntimeEvents::default();
        };
        let index_results = service.try_recv_all();
        let search_results = service.try_recv_search_all();
        self.process_service_results(index_results, search_results)
    }

    /// Processes one frame's service answers, updating runtime state (backfill,
    /// perf telemetry, demand tracking, direct searches) and returning events
    /// for the overlay coordinator.
    pub(super) fn process_service_results(
        &mut self,
        index_results: Vec<SearchIndexResult>,
        search_results: Vec<SearchQueryResult>,
    ) -> RuntimeEvents {
        let mut events = RuntimeEvents::default();
        let now = Instant::now();
        for result in index_results {
            self.embedding_backfill.note_index_result(&result, now);
            if let Some(event) = self.process_index_result(result, now) {
                events.index_events.push(event);
            }
        }

        for result in search_results {
            match self.direct_searches.get_mut(&result.request_id()) {
                Some(waiting) => *waiting = Some(result),
                None => events.overlay_search_results.push(result),
            }
        }

        events
    }

    fn process_index_result(
        &mut self,
        result: SearchIndexResult,
        now: Instant,
    ) -> Option<RuntimeIndexEvent> {
        match result {
            SearchIndexResult::ModelLoadStarted => {
                self.perf_events.push(SemanticPerfEvent::ModelLoadStarted);
                None
            }
            SearchIndexResult::ModelLoadTiming { timing } => {
                self.perf_events.push(SemanticPerfEvent::ModelLoadTiming {
                    assets_resolved_ms: timing.assets_resolved.as_secs_f64() * 1000.0,
                    tokenizer_loaded_ms: timing.tokenizer_loaded.as_secs_f64() * 1000.0,
                    text_session_loaded_ms: timing.text_session_loaded.as_secs_f64() * 1000.0,
                    vision_session_loaded_ms: timing.vision_session_loaded.as_secs_f64() * 1000.0,
                    total_ms: timing.total.as_secs_f64() * 1000.0,
                });
                None
            }
            SearchIndexResult::Progress { message } => Some(RuntimeIndexEvent::Progress(message)),
            SearchIndexResult::ModelReady => {
                self.perf_events.push(SemanticPerfEvent::ModelReady);
                Some(RuntimeIndexEvent::ModelReady)
            }
            SearchIndexResult::ImportEmbeddingStarted { asset_id } => {
                self.perf_events
                    .push(SemanticPerfEvent::ImportEmbeddingStarted { asset_id });
                None
            }
            SearchIndexResult::Indexed { asset_id } => {
                if self.pending_demand_embeddings.remove(&asset_id) {
                    self.perf_events
                        .push(SemanticPerfEvent::ImportEmbeddingFinished { asset_id });
                    if self.pending_demand_embeddings.is_empty() {
                        self.embedding_backfill.note_demand_drained_at(now);
                    }
                }
                Some(RuntimeIndexEvent::IndexUpdated)
            }
            SearchIndexResult::BackfillIndexed => Some(RuntimeIndexEvent::IndexUpdated),
            SearchIndexResult::BackfillIdle { .. } => None,
            SearchIndexResult::BackfillFailed { error } => {
                let _ = error;
                None
            }
            SearchIndexResult::Failed { asset_id, error } => {
                if let Some(asset_id) = asset_id
                    && self.pending_demand_embeddings.remove(&asset_id)
                {
                    self.perf_events
                        .push(SemanticPerfEvent::ImportEmbeddingFinished { asset_id });
                    if self.pending_demand_embeddings.is_empty() {
                        self.embedding_backfill.note_demand_drained_at(now);
                    }
                }
                Some(RuntimeIndexEvent::Failed { asset_id, error })
            }
        }
    }

    /// Starts a search outside the overlay. `take_direct_search_result`
    /// returns its result once the service answers.
    pub(super) fn start_direct_search(
        &mut self,
        query: Option<&str>,
        similar_to: Option<i64>,
        limit: usize,
    ) -> Result<u64, String> {
        let request_id = self.next_request_id();
        let service = self.service.as_ref().ok_or("Search is unavailable")?;
        match similar_to {
            Some(asset_id) => service
                .enqueue_search_with_image_pivot_with_limit(request_id, asset_id, query, limit)?,
            None => {
                service.enqueue_search_with_limit(request_id, query.unwrap_or_default(), limit)?
            }
        }
        self.direct_searches.insert(request_id, None);
        Ok(request_id)
    }

    pub(super) fn take_direct_search_result(
        &mut self,
        request_id: u64,
    ) -> Option<SearchQueryResult> {
        let result = self.direct_searches.get_mut(&request_id)?.take()?;
        self.direct_searches.remove(&request_id);
        Some(result)
    }

    pub(super) fn forget_direct_search(&mut self, request_id: u64) {
        self.direct_searches.remove(&request_id);
    }

    pub(super) fn enqueue_overlay_search(
        &mut self,
        query: &str,
        pivot_asset_id: Option<i64>,
        limit: usize,
    ) -> Result<u64, OverlaySearchEnqueueError> {
        let request_id = self.next_request_id();
        let Some(service) = &self.service else {
            return Err(OverlaySearchEnqueueError::Unavailable);
        };
        let enqueue_result = match pivot_asset_id {
            Some(asset_id) => {
                let text = if query.is_empty() { None } else { Some(query) };
                service
                    .enqueue_search_with_image_pivot_with_limit(request_id, asset_id, text, limit)
            }
            None => service.enqueue_search_with_limit(request_id, query, limit),
        };
        enqueue_result
            .map(|()| request_id)
            .map_err(OverlaySearchEnqueueError::Failed)
    }

    pub(super) fn queue_asset_index(
        &mut self,
        asset_id: i64,
        original_path: PathBuf,
    ) -> Result<QueueAssetIndexOutcome, String> {
        let Some(service) = &self.service else {
            if self
                .local_model_store_status
                .as_ref()
                .is_some_and(|status| !status.assets_available())
            {
                return Ok(QueueAssetIndexOutcome::SkippedModelUnavailable);
            }
            return Err(
                "Semantic search service unavailable; cropped image was not queued for indexing"
                    .to_owned(),
            );
        };
        service.enqueue_asset_index(asset_id, original_path)?;
        self.pending_demand_embeddings.insert(asset_id);
        self.embedding_backfill.mark_work_available();
        Ok(QueueAssetIndexOutcome::Queued)
    }

    pub(super) fn demand_embedding_pending_count(&self) -> usize {
        self.pending_demand_embeddings.len()
    }

    pub(super) fn invalidate_library_search_cache(&mut self) {
        if let Some(service) = &self.service {
            service.invalidate_search_embedding_cache();
        }
        self.embedding_backfill.mark_work_available();
    }

    pub(super) fn can_start_embedding_backfill(
        &mut self,
        now: Instant,
        idle: EmbeddingBackfillIdleState,
        search_work_in_flight: bool,
    ) -> bool {
        self.embedding_backfill
            .can_start(now, idle, self.service.is_some(), search_work_in_flight)
    }

    pub(super) fn drive_embedding_backfill(
        &mut self,
        now: Instant,
        idle: EmbeddingBackfillIdleState,
        search_work_in_flight: bool,
    ) -> Result<bool, String> {
        if !self.can_start_embedding_backfill(now, idle, search_work_in_flight) {
            return Ok(false);
        }
        let Some(service) = &self.service else {
            return Ok(false);
        };
        service.enqueue_idle_backfill_step()?;
        self.embedding_backfill.mark_dispatched();
        Ok(true)
    }

    pub(super) fn embedding_backfill_repaint_after(&self, now: Instant) -> Option<Duration> {
        self.embedding_backfill
            .repaint_after(now, self.service.is_some())
    }

    pub(super) fn reset_embedding_backfill(&mut self) {
        self.embedding_backfill.reset();
    }

    pub(super) fn embedding_backfill_is_idle(&self) -> bool {
        self.service.is_none()
            || (self.embedding_backfill.is_idle()
                && !self
                    .service
                    .as_ref()
                    .is_some_and(SemanticSearchService::search_embedding_cache_warming))
    }

    fn next_request_id(&mut self) -> u64 {
        let request_id = self.next_search_request_id;
        self.next_search_request_id = self.next_search_request_id.wrapping_add(1).max(1);
        request_id
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use super::{QueueAssetIndexOutcome, SemanticSearchRuntime};
    use crate::library::storage::Library;
    use crate::search::backfill::EmbeddingBackfillIdleState;
    use crate::search::semantic::{
        DEFAULT_SEMANTIC_SEARCH_MODEL, LocalModelStoreStatus, SemanticSearchConfig,
        SemanticSearchService,
    };
    use crate::test_support::TempRoot;

    fn runtime_for_library(library: Library) -> SemanticSearchRuntime {
        let mut runtime = SemanticSearchRuntime::default();
        runtime.set_service_for_test(
            SemanticSearchService::new(
                library,
                SemanticSearchConfig {
                    model: DEFAULT_SEMANTIC_SEARCH_MODEL,
                    canvas_image_max_side: crate::data::DEFAULT_CANVAS_IMAGE_MAX_SIDE,
                },
            )
            .unwrap(),
        );
        runtime
    }

    fn runtime_with_semantic_service(prefix: &str) -> (SemanticSearchRuntime, TempRoot) {
        let root = TempRoot::new(prefix);
        let library = Library::initialize(root.join("library")).unwrap();
        (runtime_for_library(library), root)
    }

    fn backfill_starts_after_quiet(runtime: &mut SemanticSearchRuntime, now: Instant) -> bool {
        let idle = EmbeddingBackfillIdleState { app_idle: true };
        runtime.can_start_embedding_backfill(now, idle, false);
        runtime.can_start_embedding_backfill(now + Duration::from_millis(750), idle, false)
    }

    #[test]
    fn queue_asset_index_reports_missing_service() {
        let mut runtime = SemanticSearchRuntime::default();

        let error = runtime
            .queue_asset_index(7, PathBuf::from("/tmp/cropped.png"))
            .unwrap_err();

        assert_eq!(
            error,
            "Semantic search service unavailable; cropped image was not queued for indexing"
        );
    }

    #[test]
    fn missing_local_model_store_makes_import_embedding_queue_a_noop() {
        let mut runtime = SemanticSearchRuntime::default();
        let mut status = "Ready".to_owned();
        runtime.sync_model_store_status(LocalModelStoreStatus::Missing, &mut status);

        let outcome = runtime
            .queue_asset_index(7, PathBuf::from("/tmp/imported.png"))
            .unwrap();

        assert_eq!(outcome, QueueAssetIndexOutcome::SkippedModelUnavailable);
        assert_eq!(runtime.demand_embedding_pending_count(), 0);
        assert_eq!(status, "Ready");
    }

    #[test]
    fn failed_local_model_store_status_is_inline_install_failure() {
        let mut runtime = SemanticSearchRuntime::default();
        let mut status = "Ready".to_owned();

        runtime.sync_model_store_status(
            LocalModelStoreStatus::Failed("data root is not writable".to_owned()),
            &mut status,
        );

        assert_eq!(
            status,
            "Semantic Search install failed: data root is not writable"
        );
    }

    #[test]
    fn uninstalled_local_model_store_status_stops_running_service() {
        for model_store_status in [
            LocalModelStoreStatus::Missing,
            LocalModelStoreStatus::Downloading { percent: 25 },
            LocalModelStoreStatus::Failed("data root is not writable".to_owned()),
        ] {
            let (mut runtime, _root) =
                runtime_with_semantic_service("snappyref-uninstalled-stops-service");
            let mut status = "Ready".to_owned();

            runtime.sync_model_store_status(model_store_status.clone(), &mut status);

            assert!(runtime.service.is_none(), "{model_store_status:?}");
        }
    }

    #[test]
    fn semantic_search_install_start_is_coalesced_while_download_runs() {
        let starts = std::rc::Rc::new(std::cell::Cell::new(0));
        let observed = starts.clone();
        let mut runtime = SemanticSearchRuntime::default();
        runtime.set_semantic_install_for_test(move |_| {
            observed.set(observed.get() + 1);
        });
        let mut status = "Ready".to_owned();

        runtime.start_install(&mut status);
        runtime.start_install(&mut status);

        assert_eq!(starts.get(), 1);
        assert_eq!(
            runtime.local_model_store_status,
            Some(LocalModelStoreStatus::Downloading { percent: 0 })
        );
        assert_eq!(status, "Installing Semantic Search");
    }

    #[test]
    fn semantic_search_install_cancel_returns_to_missing_state() {
        let mut runtime = SemanticSearchRuntime::default();
        runtime.set_semantic_install_for_test(|_| {});
        let mut status = "Ready".to_owned();

        runtime.start_install(&mut status);
        runtime.cancel_install(&mut status);

        assert_eq!(
            runtime.local_model_store_status,
            Some(LocalModelStoreStatus::Missing)
        );
        assert!(!runtime.semantic_install.is_running());
        assert_eq!(status, "Semantic Search install canceled");
    }

    #[test]
    fn cached_import_does_not_reset_backfill_failure_streak() {
        let root = TempRoot::new("snappyref-cached-import-backfill-test");
        let library = Library::initialize(root.join("library")).unwrap();
        let mut model = DEFAULT_SEMANTIC_SEARCH_MODEL;
        model.model_key = "cached-import-backfill-test";
        model.dimension = 2;
        let cached_path = library
            .store_rgba_image("cached", &[255, 255, 255, 255], 1, 1)
            .unwrap();
        let cached = library
            .register_original(&cached_path, "image/png", 1, 1, 4, None)
            .unwrap();
        library
            .upsert_asset_embedding_blob(cached.id, model.model_key, &[1.0, 0.0])
            .unwrap();
        let mut runtime = SemanticSearchRuntime::default();
        runtime.set_service_for_test(
            SemanticSearchService::new(
                library.clone(),
                SemanticSearchConfig {
                    model,
                    canvas_image_max_side: crate::data::DEFAULT_CANVAS_IMAGE_MAX_SIDE,
                },
            )
            .unwrap(),
        );
        // Fail at the persisted boundary before the worker launches an embed helper.
        rusqlite::Connection::open(root.join("library/library.db"))
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER reject_pending_embedding BEFORE INSERT ON asset_embeddings
                WHEN NEW.status = 'pending' BEGIN SELECT RAISE(ABORT, 'fixture write failure'); END;",
            )
            .unwrap();
        let idle = EmbeddingBackfillIdleState { app_idle: true };
        for color in [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255]] {
            // A fresh Asset guarantees another eligible step even after stored retries defer.
            let path = library.store_rgba_image("failure", &color, 1, 1).unwrap();
            library
                .register_original(&path, "image/png", 1, 1, 4, None)
                .unwrap();
            let now = Instant::now();
            runtime.can_start_embedding_backfill(now, idle, false);
            assert_eq!(
                runtime.drive_embedding_backfill(now + Duration::from_millis(750), idle, false),
                Ok(true)
            );
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                let _ = runtime.drain_events();
                if runtime
                    .embedding_backfill_repaint_after(Instant::now())
                    .is_some()
                    || runtime.embedding_backfill_is_idle()
                {
                    break;
                }
                assert!(Instant::now() < deadline, "backfill response never arrived");
                std::thread::sleep(Duration::from_millis(10));
            }
            if color == [0, 255, 0, 255] {
                assert_eq!(
                    runtime.queue_asset_index(cached.id, cached_path.clone()),
                    Ok(QueueAssetIndexOutcome::Queued)
                );
                assert_eq!(runtime.demand_embedding_pending_count(), 1);
                let _ = runtime.drain_events();
                assert_eq!(runtime.demand_embedding_pending_count(), 0);
                assert!(backfill_starts_after_quiet(&mut runtime, Instant::now()));
            }
        }
        let now = Instant::now();
        assert_eq!(runtime.embedding_backfill_repaint_after(now), None);
        assert!(!backfill_starts_after_quiet(
            &mut runtime,
            now + Duration::from_secs(3600)
        ));
        assert!(runtime.embedding_backfill_is_idle());
    }

    /// The whole path: a dispatched step, the worker's answer from storage, and
    /// `drain_events`.
    #[test]
    fn dispatched_backfill_step_reports_the_stored_retry_and_frees_the_scheduler() {
        let root = TempRoot::new("snappyref-backfill-dispatch-search-test");
        let library = Library::initialize(root.join("library")).unwrap();
        let path = library
            .store_rgba_image("retry", &[255, 0, 0, 255], 1, 1)
            .unwrap();
        let asset = library
            .register_original(&path, "image/png", 1, 1, 4, None)
            .unwrap();
        let model = DEFAULT_SEMANTIC_SEARCH_MODEL;
        let unix_now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        // The second failure holds the retry for five minutes.
        for _ in 0..2 {
            library
                .record_retryable_asset_embedding_failure(
                    asset.id,
                    model.model_key,
                    model.dimension,
                    "temporary failure",
                    unix_now,
                )
                .unwrap();
        }
        let mut runtime = runtime_for_library(library);
        let idle = EmbeddingBackfillIdleState { app_idle: true };
        let start = Instant::now();

        runtime.can_start_embedding_backfill(start, idle, false);
        assert_eq!(
            runtime.drive_embedding_backfill(start + Duration::from_millis(750), idle, false),
            Ok(true)
        );
        assert_eq!(runtime.embedding_backfill_repaint_after(start), None);

        let deadline = Instant::now() + Duration::from_secs(5);
        let wake_in = loop {
            let _ = runtime.drain_events();
            if let Some(wake_in) = runtime.embedding_backfill_repaint_after(Instant::now()) {
                break wake_in;
            }
            assert!(Instant::now() < deadline, "backfill step never finished");
            std::thread::sleep(Duration::from_millis(10));
        };

        assert!(
            (Duration::from_secs(290)..=Duration::from_secs(300)).contains(&wake_in),
            "{wake_in:?}"
        );
        let now = Instant::now();
        assert!(!backfill_starts_after_quiet(&mut runtime, now));
        assert!(backfill_starts_after_quiet(
            &mut runtime,
            now + Duration::from_secs(301)
        ));
    }

    #[test]
    fn embedding_backfill_does_not_start_before_semantic_search_service_exists() {
        let mut runtime = SemanticSearchRuntime::default();
        let now = Instant::now();
        let idle = EmbeddingBackfillIdleState { app_idle: true };

        assert!(!runtime.can_start_embedding_backfill(now, idle, false));
        assert!(!runtime.can_start_embedding_backfill(now + Duration::from_secs(5), idle, false));
        assert!(runtime.embedding_backfill_is_idle());
    }
}
