use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui;

use super::backfill::EmbeddingBackfillIdleState;
use super::overlay::{OverlayPlaceRequest, SearchOverlay};
use super::palette::{ImageSearchPivot, InstallAction, SearchOverlayStatus};
use super::placement::{
    PlacementOutcome, SearchCanvasPlacement, SearchDropRequest, SearchPlacementCreationConfig,
    SearchPlacementItem,
};
use super::runtime::{
    OverlaySearchEnqueueError, QueueAssetIndexOutcome, RuntimeEvents, RuntimeIndexEvent,
    SemanticPerfEvent, SemanticSearchRuntime, SyncServiceOutcome,
};
use crate::canvas::CanvasState;
use crate::library::storage::Library;
#[cfg(test)]
use crate::search::semantic::SemanticSearchInstallProgress;
use crate::search::semantic::{LocalModelStoreStatus, SearchQueryResult, SearchResultAssetEntry};

/// Thin coordinator composing the headless semantic search runtime, the search
/// palette overlay, and search-to-canvas provisional placement.
#[derive(Default)]
pub(crate) struct SearchController {
    runtime: SemanticSearchRuntime,
    pub(crate) overlay: SearchOverlay,
    placement: SearchCanvasPlacement,
}

impl SearchController {
    pub(crate) fn is_open(&self) -> bool {
        self.overlay.open
    }

    pub(crate) fn local_model_assets_available(&self) -> bool {
        self.runtime.local_model_assets_available()
    }

    /// Known to be absent, whether never downloaded or after a failed download.
    pub(crate) fn local_model_needs_install(&self) -> bool {
        self.runtime.local_model_needs_install()
    }

    pub(crate) fn local_model_store_status(&self) -> LocalModelStoreStatus {
        self.runtime.local_model_store_status()
    }

    #[cfg(test)]
    pub(crate) fn set_local_model_store_status_for_test(&mut self, status: LocalModelStoreStatus) {
        self.runtime.set_local_model_store_status_for_test(status);
    }

    /// Services this controller starts from now on embed images with `launch`.
    #[cfg(test)]
    pub(crate) fn set_embedding_helper_for_test(
        &mut self,
        launch: crate::search::semantic::EmbeddingHelperLaunch,
    ) {
        self.runtime.set_embedding_helper_for_test(launch);
    }

    #[cfg(test)]
    pub(crate) fn set_semantic_install_for_test(
        &mut self,
        installer: impl FnMut(std::sync::mpsc::Sender<SemanticSearchInstallProgress>) + 'static,
    ) {
        self.runtime.set_semantic_install_for_test(installer);
    }

    pub(crate) fn remove_semantic_search_assets_from_settings(&mut self, status: &mut String) {
        match self.runtime.remove_semantic_search_assets(status) {
            Ok(()) => self.overlay.status = SearchOverlayStatus::Ready,
            Err(error) => self.overlay.status = SearchOverlayStatus::Error(error),
        }
    }

    #[cfg(test)]
    fn remove_semantic_search_assets_with(
        &mut self,
        status: &mut String,
        remove_files: impl FnOnce() -> Result<(), String>,
    ) {
        match self
            .runtime
            .remove_semantic_search_assets_with(status, remove_files)
        {
            Ok(()) => self.overlay.status = SearchOverlayStatus::Ready,
            Err(error) => self.overlay.status = SearchOverlayStatus::Error(error),
        }
    }

    pub(crate) fn set_recent_searches(&mut self, recent_searches: Vec<String>) {
        self.overlay.set_recent_searches(recent_searches);
    }

    pub(crate) fn recent_searches(&self) -> &[String] {
        self.overlay.recent_searches()
    }

    pub(crate) fn take_recent_searches_dirty(&mut self) -> bool {
        self.overlay.take_recent_searches_dirty()
    }

    pub(crate) fn drain_perf_events(&mut self) -> Vec<SemanticPerfEvent> {
        self.runtime.drain_perf_events()
    }

    pub(crate) fn shutdown_helper_processes(&mut self) {
        self.runtime.shutdown_helper_processes();
    }

    pub(crate) fn sync_service(
        &mut self,
        library: Option<&Library>,
        status: &mut String,
        canvas_image_max_side: u32,
    ) {
        match self
            .runtime
            .sync_service(library, status, canvas_image_max_side)
        {
            SyncServiceOutcome::AlreadyRunning => {}
            SyncServiceOutcome::ModelStoreNotInstalled(model_store_status) => {
                self.apply_model_store_status_to_overlay(&model_store_status);
            }
            SyncServiceOutcome::StorageUnavailable => {
                self.overlay.status = SearchOverlayStatus::Error("Storage unavailable".to_owned());
            }
            SyncServiceOutcome::ServiceStarted => {
                self.overlay.status =
                    SearchOverlayStatus::Loading("Preparing semantic search…".to_owned());
                // A search opened before the install finished runs now.
                if self.overlay.prepare_pending_query_on_service_start() {
                    self.submit_query();
                }
            }
            SyncServiceOutcome::ServiceStartFailed(error) => {
                self.overlay.status = SearchOverlayStatus::Error(error);
            }
        }
    }

    fn apply_model_store_status_to_overlay(&mut self, model_store_status: &LocalModelStoreStatus) {
        match model_store_status {
            LocalModelStoreStatus::Installed => return,
            LocalModelStoreStatus::Missing => self.overlay.clear_for_missing_model(),
            LocalModelStoreStatus::Downloading { .. } => {}
            LocalModelStoreStatus::Failed(_) => self.close_overlay(),
        }
        self.overlay.set_status_for_model_store(model_store_status);
    }

    pub(crate) fn drive_semantic_search_install(&mut self, status: &mut String) -> bool {
        let Some(model_store_status) = self.runtime.drive_install(status) else {
            return false;
        };
        self.overlay.set_status_for_model_store(&model_store_status);
        true
    }

    pub(crate) fn start_semantic_search_install(&mut self, status: &mut String) {
        if let Some(model_store_status) = self.runtime.start_install(status) {
            self.overlay.set_status_for_model_store(&model_store_status);
        }
    }

    pub(crate) fn cancel_semantic_search_install(&mut self, status: &mut String) {
        if let Some(model_store_status) = self.runtime.cancel_install(status) {
            self.overlay.set_status_for_model_store(&model_store_status);
        }
    }

    pub(crate) fn handle_results(&mut self) {
        let events = self.runtime.drain_events();
        self.apply_runtime_events(events);
    }

    fn apply_runtime_events(&mut self, events: RuntimeEvents) {
        let mut refresh_active_query = false;
        for event in events.index_events {
            refresh_active_query |= match event {
                RuntimeIndexEvent::Progress(message) => {
                    self.overlay.note_model_progress(message);
                    false
                }
                RuntimeIndexEvent::ModelReady => self.overlay.note_model_ready(),
                RuntimeIndexEvent::IndexUpdated => self.overlay.note_index_updated(),
                RuntimeIndexEvent::Failed { asset_id, error } => {
                    self.overlay.note_indexing_failed(asset_id, error)
                }
            };
        }

        for result in events.overlay_search_results {
            self.overlay.apply_search_result(result);
        }

        if refresh_active_query {
            // The index changed under any search in flight, so its answer may
            // be stale. A late answer to it is ignored.
            self.overlay.invalidate_active_search();
            self.submit_query();
        }
    }

    /// Starts a search outside the overlay. `take_direct_search_result`
    /// returns its result once the service answers.
    pub(crate) fn start_direct_search(
        &mut self,
        query: Option<&str>,
        similar_to: Option<i64>,
        limit: usize,
    ) -> Result<u64, String> {
        self.runtime.start_direct_search(query, similar_to, limit)
    }

    pub(crate) fn take_direct_search_result(
        &mut self,
        request_id: u64,
    ) -> Option<SearchQueryResult> {
        self.runtime.take_direct_search_result(request_id)
    }

    pub(crate) fn forget_direct_search(&mut self, request_id: u64) {
        self.runtime.forget_direct_search(request_id);
    }

    #[cfg(test)]
    pub(crate) fn can_start_embedding_backfill(
        &mut self,
        now: Instant,
        idle: EmbeddingBackfillIdleState,
    ) -> bool {
        let search_work_in_flight = self.overlay.work_in_flight(now);
        self.runtime
            .can_start_embedding_backfill(now, idle, search_work_in_flight)
    }

    pub(crate) fn drive_embedding_backfill(
        &mut self,
        now: Instant,
        idle: EmbeddingBackfillIdleState,
    ) -> Result<bool, String> {
        let search_work_in_flight = self.overlay.work_in_flight(now);
        self.runtime
            .drive_embedding_backfill(now, idle, search_work_in_flight)
    }

    pub(crate) fn embedding_backfill_repaint_after(&self, now: Instant) -> Option<Duration> {
        self.runtime.embedding_backfill_repaint_after(now)
    }

    pub(crate) fn reset_embedding_backfill(&mut self) {
        self.runtime.reset_embedding_backfill();
    }

    pub(crate) fn embedding_backfill_is_idle(&self) -> bool {
        self.runtime.embedding_backfill_is_idle()
    }

    pub(crate) fn blocks_canvas_input(&self, ctx: &egui::Context) -> bool {
        if !self.overlay.open {
            return false;
        }
        if self.placement.is_active() {
            return true;
        }
        self.overlay.pointer_inside_expanded_rect(ctx)
    }

    pub(crate) fn provisional_batch_active(&self) -> bool {
        self.placement.provisional_batch_active()
    }

    pub(crate) fn prepare_canvas_provisional_batch(
        &mut self,
        ctx: &egui::Context,
        canvas: &mut CanvasState,
        screen_rect: egui::Rect,
        placement_creation_config: SearchPlacementCreationConfig,
    ) {
        if !self.overlay.open {
            return;
        }
        self.placement.prepare_canvas_batch(
            ctx,
            canvas,
            self.overlay.last_expanded_overlay_rect,
            screen_rect,
            placement_creation_config,
        );
    }

    pub(crate) fn show_overlay(
        &mut self,
        ctx: &egui::Context,
        screen_rect: egui::Rect,
        canvas: &mut CanvasState,
        status: &mut String,
        placement_creation_config: SearchPlacementCreationConfig,
    ) -> Option<SearchDropRequest> {
        if !self.overlay.open {
            return None;
        }

        if ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            if !self.placement.handle_escape(canvas) {
                self.close_overlay();
            }
            return None;
        }

        let install_model = self
            .runtime
            .local_model_store_status_opt()
            .filter(|_| self.runtime.install_surface_visible())
            .cloned();
        let paint_output = self.overlay.paint(
            ctx,
            screen_rect,
            install_model.as_ref(),
            self.placement.is_active(),
        );

        match paint_output.install_action {
            Some(InstallAction::Install) => self.start_semantic_search_install(status),
            Some(InstallAction::Cancel) => self.cancel_semantic_search_install(status),
            Some(InstallAction::NotNow) => {
                self.close_overlay();
                return None;
            }
            None => {}
        }
        if let Some(index) = paint_output.drag_start_index {
            self.overlay.select_for_drag(index);
            let items = placement_items(self.overlay.selected_result_entries());
            self.placement.start_drag(items);
        }
        if let Some(recent_search) = paint_output.submitted_recent_search {
            self.submit_recent_search(&recent_search);
        }

        if self.placement.needs_initial_provisional_batch() {
            self.placement.prepare_canvas_batch(
                ctx,
                canvas,
                self.overlay.last_expanded_overlay_rect,
                screen_rect,
                placement_creation_config,
            );
        }

        let (drop_request, cancelled_provisional_batch) =
            match self.placement.handle_pointer_finish(ctx, canvas) {
                PlacementOutcome::None => (None, false),
                PlacementOutcome::Cancelled => (None, true),
                PlacementOutcome::Commit(request) => (Some(request), false),
            };

        if self.overlay.should_dismiss_on_outside_click(
            ctx,
            paint_output.overlay_rect,
            self.placement.is_active(),
            drop_request.is_some(),
            cancelled_provisional_batch,
        ) {
            self.close_overlay();
            return drop_request;
        }

        if self.runtime.install_surface_visible() {
            return drop_request;
        }

        if self.overlay.debounce_ready_for_submit(ctx) {
            self.submit_query();
        }

        if self.placement.provisional_batch_active() {
            return drop_request;
        }

        let keyboard = self.overlay.handle_keyboard(ctx, paint_output.grid_columns);
        if keyboard.load_more {
            self.submit_query();
            self.overlay.note_load_more_submitted();
        }
        if let Some(place) = keyboard.place {
            let pointer_pos = ctx.input(|input| input.pointer.latest_pos());
            let items = match place {
                OverlayPlaceRequest::Selected => {
                    placement_items(self.overlay.selected_result_entries())
                }
                OverlayPlaceRequest::All => placement_items(self.overlay.all_result_entries()),
            };
            self.placement.start_keyboard(
                items,
                canvas,
                pointer_pos,
                screen_rect,
                placement_creation_config,
            );
        }
        if let Some(recent_search) = keyboard.submit_recent {
            self.submit_recent_search(&recent_search);
        }

        drop_request
    }

    pub(crate) fn queue_asset_index(
        &mut self,
        asset_id: i64,
        original_path: PathBuf,
    ) -> Result<(), String> {
        if matches!(
            self.runtime.queue_asset_index(asset_id, original_path)?,
            QueueAssetIndexOutcome::Queued
        ) {
            self.overlay.note_asset_indexing();
        }
        Ok(())
    }

    pub(crate) fn demand_embedding_pending_count(&self) -> usize {
        self.runtime.demand_embedding_pending_count()
    }

    pub(crate) fn invalidate_library_search_cache(&mut self) {
        self.overlay.invalidate_cache();
        self.runtime.invalidate_library_search_cache();
    }

    pub(crate) fn search_using_selected_image(
        &mut self,
        library: Option<&Library>,
        canvas: &mut CanvasState,
        status: &mut String,
        canvas_image_max_side: u32,
    ) -> bool {
        let Some(pivot) = selected_image_pivot(library, canvas) else {
            return false;
        };

        self.sync_service(library, status, canvas_image_max_side);
        self.open_image_pivot_search(pivot);
        self.overlay.open = true;
        self.overlay.focus_requested = true;
        self.overlay.suppress_next_outside_click = true;
        true
    }

    pub(crate) fn handle_shortcut(
        &mut self,
        ctx: &egui::Context,
        library: Option<&Library>,
        canvas: &mut CanvasState,
        status: &mut String,
        canvas_image_max_side: u32,
    ) {
        let triggered =
            ctx.input(|input| input.modifiers.command && input.key_pressed(egui::Key::F));
        if !triggered {
            return;
        }

        self.sync_service(library, status, canvas_image_max_side);

        let pivot = selected_image_pivot(library, canvas);
        if self.overlay.image_pivot != pivot
            && let Some(pivot) = pivot
        {
            self.open_image_pivot_search(pivot);
        }

        self.open_overlay_from_command();
    }

    pub(crate) fn close_overlay(&mut self) {
        self.overlay.close();
        self.placement.reset();
    }

    pub(crate) fn submit_query(&mut self) {
        let Some(prepared) = self.overlay.prepare_query_submission() else {
            return;
        };
        match self.runtime.enqueue_overlay_search(
            &prepared.query,
            prepared.pivot_asset_id,
            prepared.limit,
        ) {
            Ok(request_id) => {
                self.overlay
                    .mark_search_enqueued(request_id, prepared.cache_key);
            }
            Err(OverlaySearchEnqueueError::Unavailable) => {
                self.overlay.mark_service_unavailable();
            }
            Err(OverlaySearchEnqueueError::Failed(error)) => {
                self.overlay.mark_search_failed(error);
            }
        }
    }

    fn submit_recent_search(&mut self, query: &str) {
        self.overlay.prepare_recent_search(query);
        self.submit_query();
    }

    fn open_image_pivot_search(&mut self, pivot: ImageSearchPivot) {
        self.overlay.prepare_image_pivot_search(pivot);
        self.submit_query();
    }

    fn open_overlay_from_command(&mut self) {
        self.overlay.open_from_command(
            self.runtime.install_surface_visible(),
            matches!(
                self.runtime.local_model_store_status_opt(),
                Some(LocalModelStoreStatus::Missing)
            ),
            self.runtime.service_is_ready(),
        );
    }
}

fn selected_image_pivot(
    library: Option<&Library>,
    canvas: &CanvasState,
) -> Option<ImageSearchPivot> {
    let selected = canvas.selected_placement_ids();
    if selected.len() != 1 {
        return None;
    }
    let asset_id = canvas.placement_for_id(selected[0])?.loaded_asset()?.id;
    let asset_preview_path = library
        .map(|library| library.asset_search_preview_paths_for_assets(&[asset_id]))
        .and_then(|mut paths| paths.remove(&asset_id));
    Some(ImageSearchPivot {
        asset_id,
        asset_preview_path,
    })
}

fn placement_items<'a>(
    entries: impl IntoIterator<Item = &'a SearchResultAssetEntry>,
) -> Vec<SearchPlacementItem> {
    entries
        .into_iter()
        .map(|group| SearchPlacementItem {
            asset_id: group.asset_id,
            dimensions: (group.asset_width.max(1), group.asset_height.max(1)),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use eframe::egui;

    use super::{SearchController, SearchPlacementCreationConfig, placement_items};
    use crate::canvas::CanvasState;
    use crate::library::storage::Library;
    use crate::search::backfill::EmbeddingBackfillIdleState;
    use crate::search::palette::{ImageSearchPivot, PALETTE_WIDTH, SearchOverlayStatus};
    use crate::search::semantic::{
        DEFAULT_SEMANTIC_SEARCH_MODEL, EmbeddingHelperLaunch, IndexResult as SearchIndexResult,
        LocalModelStoreStatus, SearchQueryResult, SearchResultAssetEntry, SemanticSearchConfig,
        SemanticSearchInstallProgress, SemanticSearchService,
    };
    use crate::test_support::TempRoot;

    fn search_controller_for_library(library: Library) -> SearchController {
        let mut search = SearchController::default();
        search.runtime.set_service_for_test(
            SemanticSearchService::new(
                library,
                SemanticSearchConfig {
                    model: DEFAULT_SEMANTIC_SEARCH_MODEL,
                    canvas_image_max_side: crate::data::DEFAULT_CANVAS_IMAGE_MAX_SIDE,
                },
            )
            .unwrap(),
        );
        search
    }

    fn search_controller_with_semantic_service(prefix: &str) -> (SearchController, TempRoot) {
        let root = TempRoot::new(prefix);
        let library = Library::initialize(root.join("library")).unwrap();
        (search_controller_for_library(library), root)
    }

    #[test]
    fn model_removal_failure_and_retry_share_settings_result_handling() {
        let mut search = SearchController::default();
        search.set_local_model_store_status_for_test(LocalModelStoreStatus::Installed);
        search.runtime.set_backfill_exhausted_for_test(true);
        let mut status = String::new();
        search.remove_semantic_search_assets_with(&mut status, || Err("read only".to_owned()));
        assert!(matches!(
            search.overlay.status,
            SearchOverlayStatus::Error(ref error) if error == "read only"
        ));
        assert_eq!(
            search.local_model_store_status(),
            LocalModelStoreStatus::Failed("read only".to_owned())
        );
        assert_eq!(status, "Semantic Search remove failed: read only");
        assert!(search.runtime.backfill_exhausted_for_test());

        search.remove_semantic_search_assets_with(&mut status, || Ok(()));
        assert!(search.local_model_needs_install());
        assert!(matches!(search.overlay.status, SearchOverlayStatus::Ready));
        assert!(!search.runtime.backfill_exhausted_for_test());
        assert_eq!(status, "Semantic Search removed");
    }

    #[test]
    fn missing_local_model_store_keeps_open_palette_on_install_call_to_action() {
        let mut search = SearchController::default();
        let mut status = "Ready".to_owned();
        search.overlay.open = true;
        search.overlay.focus_requested = true;

        search
            .runtime
            .sync_model_store_status(LocalModelStoreStatus::Missing, &mut status);
        search.apply_model_store_status_to_overlay(&LocalModelStoreStatus::Missing);

        assert!(search.overlay.open);
        assert!(!search.overlay.focus_requested);
    }

    #[test]
    fn semantic_search_install_progress_and_failure_are_shared_status() {
        let mut search = SearchController::default();
        search.set_semantic_install_for_test(|tx| {
            tx.send(SemanticSearchInstallProgress::Progress { percent: 42 })
                .unwrap();
            tx.send(SemanticSearchInstallProgress::Failed {
                error: "network: timeout".to_owned(),
            })
            .unwrap();
        });
        let mut status = "Ready".to_owned();

        search.start_semantic_search_install(&mut status);
        assert!(search.drive_semantic_search_install(&mut status));

        assert_eq!(
            search.local_model_store_status(),
            LocalModelStoreStatus::Failed("network: timeout".to_owned())
        );
        assert!(matches!(
            search.overlay.status,
            SearchOverlayStatus::Error(ref message) if message == "network: timeout"
        ));
        assert_eq!(status, "Semantic Search install failed: network: timeout");
    }

    #[test]
    fn embedding_backfill_waits_for_quiet_idle_search_window() {
        let (mut search, _root) =
            search_controller_with_semantic_service("snappyref-quiet-backfill-search-test");
        let now = Instant::now();
        let idle = EmbeddingBackfillIdleState { app_idle: true };

        assert!(!search.can_start_embedding_backfill(now, idle));
        assert!(!search.can_start_embedding_backfill(now + Duration::from_millis(749), idle));
        assert!(search.can_start_embedding_backfill(now + Duration::from_millis(750), idle));

        search.overlay.query = "boat".to_owned();
        search.overlay.last_submitted_query.clear();
        search.overlay.last_query_edit_at = Some(now + Duration::from_millis(760));

        assert!(!search.can_start_embedding_backfill(now + Duration::from_millis(800), idle));
        assert!(!search.can_start_embedding_backfill(now + Duration::from_millis(880), idle));
        assert!(!search.can_start_embedding_backfill(now + Duration::from_millis(1000), idle));
        assert!(search.can_start_embedding_backfill(now + Duration::from_millis(1630), idle));
    }

    #[test]
    fn palette_polls_only_while_its_search_waits() {
        let repaint_delay = |search: &mut SearchController| {
            let ctx = egui::Context::default();
            let mut canvas = CanvasState::default();
            let screen_rect =
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));
            let mut delay = Duration::ZERO;
            // Later frames are past the palette's entrance animation.
            for frame in 0..30 {
                let output = crate::ui::test_frame::run_ui(
                    &ctx,
                    egui::RawInput {
                        time: Some(frame as f64 * 0.5),
                        ..Default::default()
                    },
                    |ui| {
                        let _ = search.show_overlay(
                            ui.ctx(),
                            screen_rect,
                            &mut canvas,
                            &mut String::new(),
                            SearchPlacementCreationConfig {
                                placement_target_area: 20_000.0,
                                placement_gap: 24.0,
                                visible_canvas_rect: screen_rect,
                            },
                        );
                    },
                );
                delay = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            }
            delay
        };
        let root = TempRoot::new("snappyref-palette-polling");
        let library = Library::initialize(root.to_path_buf()).unwrap();

        // An image search waits while its source image is embedded, whatever
        // else writes the palette's status meanwhile.
        let mut search = search_controller_for_library(library.clone());
        search.overlay.open = true;
        search.open_image_pivot_search(ImageSearchPivot {
            asset_id: 7,
            asset_preview_path: None,
        });
        let first = search.overlay.active_search_request_id().unwrap();
        let events = search.runtime.process_service_results(
            Vec::new(),
            vec![SearchQueryResult::SourcePending { request_id: first }],
        );
        search.apply_runtime_events(events);
        // Other writers of the status: an import queues its embedding and
        // fails, and the user presses Mod+F again.
        search
            .queue_asset_index(10, PathBuf::from("/tmp/imported.png"))
            .unwrap();
        let events = search.runtime.process_service_results(
            vec![SearchIndexResult::Failed {
                asset_id: Some(10),
                error: "other image".to_owned(),
            }],
            Vec::new(),
        );
        search.apply_runtime_events(events);
        search.open_overlay_from_command();
        assert_eq!(
            crate::search::palette::palette_status_line(&search.overlay.status).1,
            "Indexing…"
        );
        // egui subtracts the frame time from a 16 ms request, leaving zero.
        assert_eq!(repaint_delay(&mut search), Duration::ZERO);

        // An import finished while the palette was open. Nothing waits.
        let mut search = search_controller_for_library(library);
        search.overlay.open = true;
        search
            .queue_asset_index(8, PathBuf::from("/tmp/imported.png"))
            .unwrap();
        let events = search
            .runtime
            .process_service_results(vec![SearchIndexResult::Indexed { asset_id: 8 }], Vec::new());
        search.apply_runtime_events(events);
        assert_eq!(repaint_delay(&mut search), Duration::MAX);
    }

    #[test]
    fn source_indexed_a_frame_before_its_pending_answer_still_shows_results() {
        let root = TempRoot::new("snappyref-pivot-indexed-before-pending");
        let library = Library::initialize(root.to_path_buf()).unwrap();
        let register = |name: &str| {
            let path = library
                .store_rgba_image(name, &[0, 0, 255, 255], 1, 1)
                .unwrap();
            library
                .register_original(&path, "image/png", 1, 1, 4, None)
                .unwrap()
                .id
        };
        let source = register("source");
        let near = register("near");
        let model = DEFAULT_SEMANTIC_SEARCH_MODEL;
        let mut first_axis = vec![0.0; model.dimension];
        first_axis[0] = 1.0;
        library
            .upsert_asset_embedding_blob(near, model.model_key, &first_axis)
            .unwrap();
        let mut search = SearchController::default();
        search.set_local_model_store_status_for_test(LocalModelStoreStatus::Installed);
        search.set_embedding_helper_for_test(EmbeddingHelperLaunch::Fixture);
        search.sync_service(
            Some(&library),
            &mut String::new(),
            crate::data::DEFAULT_CANVAS_IMAGE_MAX_SIDE,
        );
        search.overlay.open = true;
        search.open_image_pivot_search(ImageSearchPivot {
            asset_id: source,
            asset_preview_path: None,
        });
        // Collect the search's real pending answer and the source's real
        // Indexed result, then deliver the Indexed result a frame earlier.
        let service = search.runtime.service_for_test().unwrap();
        let mut index_results = Vec::new();
        let mut search_results = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        while search_results.is_empty()
            || !index_results.iter().any(|result| {
                matches!(result, SearchIndexResult::Indexed { asset_id } if *asset_id == source)
            })
        {
            assert!(Instant::now() < deadline, "source did not finish indexing");
            index_results.extend(service.try_recv_all());
            search_results.extend(service.try_recv_search_all());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(matches!(
            search_results[..],
            [SearchQueryResult::SourcePending { .. }]
        ));

        let events = search
            .runtime
            .process_service_results(index_results, Vec::new());
        search.apply_runtime_events(events);
        let events = search
            .runtime
            .process_service_results(Vec::new(), search_results);
        search.apply_runtime_events(events);
        let deadline = Instant::now() + Duration::from_secs(5);
        while search.overlay.results.is_empty() && Instant::now() < deadline {
            search.handle_results();
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(
            search
                .overlay
                .results
                .iter()
                .map(|result| result.asset_id)
                .collect::<Vec<_>>(),
            vec![near]
        );
    }

    #[test]
    fn image_search_shows_its_source_embedding_failure_when_events_arrive_together() {
        let root = TempRoot::new("snappyref-pivot-source-failure-controller-test");
        let library = Library::initialize(root.to_path_buf()).unwrap();
        let path = library
            .store_rgba_image("unembeddable", &[0, 0, 255, 255], 1, 1)
            .unwrap();
        let source = library
            .register_original(&path, "image/png", 1, 1, 4, None)
            .unwrap()
            .id;
        let mut search = SearchController::default();
        search.set_local_model_store_status_for_test(LocalModelStoreStatus::Installed);
        search.set_embedding_helper_for_test(EmbeddingHelperLaunch::Fixture);
        search.sync_service(
            Some(&library),
            &mut String::new(),
            crate::data::DEFAULT_CANVAS_IMAGE_MAX_SIDE,
        );
        // Start the helper first, so no helper-ready event re-runs the search.
        let warm_path = library
            .store_rgba_image("warm", &[0, 0, 255, 255], 1, 1)
            .unwrap();
        let warm = library
            .register_original(&warm_path, "image/png", 1, 1, 4, None)
            .unwrap()
            .id;
        search.queue_asset_index(warm, warm_path).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while search.demand_embedding_pending_count() > 0 {
            assert!(
                Instant::now() < deadline,
                "warm-up embedding did not finish"
            );
            search.handle_results();
            std::thread::sleep(Duration::from_millis(5));
        }
        search.overlay.open = true;
        search.open_image_pivot_search(ImageSearchPivot {
            asset_id: source,
            asset_preview_path: None,
        });
        // Hold the UI back until storage has the failure, so SourcePending
        // and the embedding failure reach one handle_results call together.
        let deadline = Instant::now() + Duration::from_secs(10);
        while library
            .next_embedding_retry_at_for_model(DEFAULT_SEMANTIC_SEARCH_MODEL.model_key)
            .unwrap()
            .is_none()
        {
            assert!(Instant::now() < deadline, "embedding did not fail");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(200));
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            search.handle_results();
            if !matches!(
                search.overlay.status,
                SearchOverlayStatus::Loading(_) | SearchOverlayStatus::Indexing
            ) || Instant::now() >= deadline
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            matches!(
                &search.overlay.status,
                SearchOverlayStatus::Error(error) if error == "image could not be decoded"
            ),
            "palette must show the embedding failure"
        );
    }

    #[test]
    fn show_overlay_does_not_move_active_provisional_batch_after_canvas_paint() {
        let ctx = egui::Context::default();
        let mut search = SearchController::default();
        let mut canvas = CanvasState::default();
        let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0));
        let placement_creation_config = SearchPlacementCreationConfig {
            placement_target_area: 20_000.0,
            placement_gap: 24.0,
            visible_canvas_rect: screen_rect,
        };
        search.overlay.open = true;
        search.overlay.query = "inspect drag".to_owned();
        search.overlay.status = SearchOverlayStatus::Ready;
        search.overlay.last_expanded_overlay_rect = Some(egui::Rect::from_min_size(
            egui::pos2(380.0, 72.0),
            egui::vec2(PALETTE_WIDTH, 420.0),
        ));
        search.overlay.results = vec![SearchResultAssetEntry {
            asset_id: 10,
            asset_preview_path: None,
            asset_width: 200,
            asset_height: 100,
        }];

        let items = placement_items(search.overlay.selected_result_entries());
        search.placement.start_keyboard(
            items,
            &mut canvas,
            Some(egui::pos2(200.0, 200.0)),
            screen_rect,
            placement_creation_config,
        );
        let center_before = canvas
            .selected_bounds_world()
            .expect("expected active provisional placement")
            .center();

        let _ = crate::ui::test_frame::run_ui(
            &ctx,
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(egui::pos2(900.0, 500.0))],
                ..Default::default()
            },
            |ui| {
                let _ = search.show_overlay(
                    ui.ctx(),
                    screen_rect,
                    &mut canvas,
                    &mut String::new(),
                    placement_creation_config,
                );
            },
        );

        let center_after = canvas
            .selected_bounds_world()
            .expect("expected active provisional placement")
            .center();
        assert_eq!(center_after, center_before);
    }
}
