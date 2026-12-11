use std::collections::HashMap;
use std::time::{Duration, Instant};

use eframe::egui;

use super::palette::{
    ImageSearchPivot, InstallAction, PALETTE_GRID_MAX_HEIGHT, PALETTE_WIDTH, SEARCH_DEBOUNCE_MS,
    SEARCH_OVERLAY_TOP_MARGIN, SEARCH_RESULT_PAGE_SIZE, SearchAssetPreviewEntry,
    SearchOverlayStatus, paint_palette_divider, paint_palette_empty_state, paint_palette_footer,
    paint_palette_input_row, paint_palette_install_state, paint_palette_no_results_state,
    search_result_grid_content_height, search_result_grid_layout, search_result_tile,
};
use super::selection::{PendingResultSelection, SearchSelection, SearchSelectionMode};
use crate::search::semantic::{LocalModelStoreStatus, SearchQueryResult, SearchResultAssetEntry};

const MAX_RECENT_SEARCHES: usize = 8;
const SEARCH_RESULT_SCROLL_ANIMATION: egui::style::ScrollAnimation = egui::style::ScrollAnimation {
    points_per_second: 3200.0,
    duration: egui::Rangef {
        min: 0.04,
        max: 0.16,
    },
};
const SEARCH_RESULT_SCROLL_MARGIN: f32 = 12.0;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct SearchCacheKey {
    pub(super) query: String,
    pub(super) pivot_asset_id: Option<i64>,
    pub(super) result_limit: usize,
}

#[derive(Clone, Debug)]
struct SearchCacheEntry {
    results: Vec<SearchResultAssetEntry>,
    has_more_results: bool,
}

#[derive(Clone, Debug)]
struct ActiveSearchRequest {
    request_id: u64,
    cache_key: SearchCacheKey,
}

pub(super) struct PreparedOverlayQuery {
    pub(super) query: String,
    pub(super) pivot_asset_id: Option<i64>,
    pub(super) limit: usize,
    pub(super) cache_key: SearchCacheKey,
}

pub(super) struct OverlayPaintOutput {
    pub(super) overlay_rect: egui::Rect,
    pub(super) grid_columns: usize,
    pub(super) install_action: Option<InstallAction>,
    pub(super) submitted_recent_search: Option<String>,
    pub(super) drag_start_index: Option<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum OverlayPlaceRequest {
    Selected,
    All,
}

#[derive(Default)]
pub(super) struct OverlayKeyboardOutcome {
    pub(super) load_more: bool,
    pub(super) place: Option<OverlayPlaceRequest>,
    pub(super) submit_recent: Option<String>,
}

/// Owns the search palette's UI state, result selection, result cache, active
/// query tracking, recent searches, and palette rendering/keyboard handling,
/// independently of canvas placement and the semantic search runtime.
pub(crate) struct SearchOverlay {
    pub open: bool,
    pub query: String,
    pub last_submitted_query: String,
    pub last_query_edit_at: Option<Instant>,
    pub result_selection: SearchSelection,
    pub scroll_lead_result_into_view: bool,
    pub active_recent_search_index: usize,
    pub last_expanded_overlay_rect: Option<egui::Rect>,
    pub results: Vec<SearchResultAssetEntry>,
    pub asset_preview_cache: HashMap<i64, SearchAssetPreviewEntry>,
    pub result_limit: usize,
    pub has_more_results: bool,
    pub status: SearchOverlayStatus,
    pub focus_requested: bool,
    pub suppress_next_outside_click: bool,
    pub image_pivot: Option<ImageSearchPivot>,
    result_cache: HashMap<SearchCacheKey, SearchCacheEntry>,
    active_search: Option<ActiveSearchRequest>,
    pending_result_selection: Option<PendingResultSelection>,
    recent_searches: Vec<String>,
    recent_searches_dirty: bool,
}

impl Default for SearchOverlay {
    fn default() -> Self {
        Self {
            open: false,
            query: String::new(),
            last_submitted_query: String::new(),
            last_query_edit_at: None,
            result_selection: SearchSelection::default(),
            scroll_lead_result_into_view: false,
            active_recent_search_index: 0,
            last_expanded_overlay_rect: None,
            results: Vec::new(),
            asset_preview_cache: HashMap::new(),
            result_limit: SEARCH_RESULT_PAGE_SIZE,
            has_more_results: false,
            status: SearchOverlayStatus::Idle,
            focus_requested: false,
            suppress_next_outside_click: false,
            image_pivot: None,
            result_cache: HashMap::new(),
            active_search: None,
            pending_result_selection: None,
            recent_searches: Vec::new(),
            recent_searches_dirty: false,
        }
    }
}

impl SearchOverlay {
    /// Closes the overlay and resets all per-session palette state while
    /// preserving persisted `recent_searches` and `recent_searches_dirty`.
    pub(super) fn close(&mut self) {
        let recent_searches = std::mem::take(&mut self.recent_searches);
        let recent_searches_dirty = self.recent_searches_dirty;
        *self = Self::default();
        self.recent_searches = recent_searches;
        self.recent_searches_dirty = recent_searches_dirty;
    }

    pub(super) fn set_recent_searches(&mut self, recent_searches: Vec<String>) {
        self.recent_searches = normalized_recent_searches(recent_searches);
        self.recent_searches_dirty = false;
        self.active_recent_search_index = 0;
    }

    pub(super) fn recent_searches(&self) -> &[String] {
        &self.recent_searches
    }

    pub(super) fn take_recent_searches_dirty(&mut self) -> bool {
        std::mem::take(&mut self.recent_searches_dirty)
    }

    pub(super) fn invalidate_cache(&mut self) {
        self.result_cache.clear();
        if self.open {
            self.last_submitted_query.clear();
        }
    }

    pub(super) fn work_in_flight(&self, now: Instant) -> bool {
        self.active_search.is_some() || self.debounce_pending(now)
    }

    fn debounce_pending(&self, now: Instant) -> bool {
        self.last_query_edit_at.is_some_and(|changed_at| {
            self.query.trim() != self.last_submitted_query
                && now.duration_since(changed_at) < Duration::from_millis(SEARCH_DEBOUNCE_MS as u64)
        })
    }

    pub(super) fn debounce_ready_for_submit(&self, ctx: &egui::Context) -> bool {
        if let Some(changed_at) = self.last_query_edit_at
            && changed_at.elapsed().as_secs_f32() * 1000.0 >= SEARCH_DEBOUNCE_MS
            && self.query.trim() != self.last_submitted_query
        {
            true
        } else {
            if self.last_query_edit_at.is_some() {
                ctx.request_repaint_after(Duration::from_millis(16));
            }
            false
        }
    }

    pub(super) fn pointer_inside_expanded_rect(&self, ctx: &egui::Context) -> bool {
        let Some(pointer_pos) = ctx.input(|input| input.pointer.latest_pos()) else {
            return false;
        };
        self.last_expanded_overlay_rect
            .is_some_and(|rect| rect.contains(pointer_pos))
    }

    pub(super) fn clear_for_missing_model(&mut self) {
        if self.open {
            self.focus_requested = false;
            self.results.clear();
            self.result_selection.clear();
            self.query.clear();
            self.image_pivot = None;
            self.active_search = None;
            self.pending_result_selection = None;
        }
    }

    pub(super) fn set_status_for_model_store(
        &mut self,
        model_store_status: &LocalModelStoreStatus,
    ) {
        self.status = model_store_overlay_status(model_store_status);
    }

    pub(super) fn prepare_pending_query_on_service_start(&mut self) -> bool {
        if self.open && (self.image_pivot.is_some() || !self.query.trim().is_empty()) {
            self.last_submitted_query.clear();
            true
        } else {
            false
        }
    }

    pub(super) fn open_from_command(
        &mut self,
        install_surface_visible: bool,
        model_missing: bool,
        service_ready: bool,
    ) {
        self.open = true;
        self.focus_requested = true;
        self.suppress_next_outside_click = true;
        if install_surface_visible {
            self.focus_requested = false;
            if model_missing {
                self.status = SearchOverlayStatus::Ready;
            }
            return;
        }
        // An error, or a search still answering, keeps its status.
        if matches!(self.status, SearchOverlayStatus::Error(_)) || self.active_search.is_some() {
            return;
        }

        self.status = if service_ready {
            SearchOverlayStatus::Ready
        } else {
            SearchOverlayStatus::Loading("Preparing semantic search…".to_owned())
        };
    }

    pub(super) fn prepare_image_pivot_search(&mut self, pivot: ImageSearchPivot) {
        self.query.clear();
        self.clear_query_results();
        self.active_recent_search_index = 0;
        self.image_pivot = Some(pivot);
        self.last_query_edit_at = None;
    }

    pub(super) fn prepare_recent_search(&mut self, query: &str) {
        self.query = query.to_owned();
        self.image_pivot = None;
        self.last_query_edit_at = None;
        self.clear_query_results();
    }

    pub(super) fn prepare_query_submission(&mut self) -> Option<PreparedOverlayQuery> {
        let query = self.query.trim().to_owned();
        let pivot = self.image_pivot.clone();
        if query.is_empty() && pivot.is_none() {
            self.active_search = None;
            self.results.clear();
            self.result_selection.clear();
            self.pending_result_selection = None;
            self.last_submitted_query.clear();
            self.has_more_results = false;
            self.status = SearchOverlayStatus::Ready;
            return None;
        }

        if pivot.is_none() {
            self.record_recent_search(&query);
        }

        let pivot_asset_id = pivot.as_ref().map(|pivot| pivot.asset_id);
        let cache_key = self.current_cache_key(&query, pivot_asset_id);
        if self
            .active_search
            .as_ref()
            .is_some_and(|active_search| active_search.cache_key == cache_key)
        {
            return None;
        }
        if let Some(cached) = self.result_cache.get(&cache_key).cloned() {
            self.active_search = None;
            self.last_submitted_query = query;
            self.results = cached.results;
            self.has_more_results = cached.has_more_results;
            self.select_after_results_refresh();
            self.status = SearchOverlayStatus::Ready;
            return None;
        }

        Some(PreparedOverlayQuery {
            query,
            pivot_asset_id,
            limit: self.result_limit + 1,
            cache_key,
        })
    }

    pub(super) fn mark_search_enqueued(&mut self, request_id: u64, cache_key: SearchCacheKey) {
        self.active_search = Some(ActiveSearchRequest {
            request_id,
            cache_key,
        });
        self.status = SearchOverlayStatus::Loading("Searching…".to_owned());
    }

    pub(super) fn mark_service_unavailable(&mut self) {
        self.status = SearchOverlayStatus::Error("Semantic search unavailable".to_owned());
    }

    pub(super) fn mark_search_failed(&mut self, error: String) {
        self.active_search = None;
        self.status = SearchOverlayStatus::Error(error);
        self.results.clear();
        self.result_selection.clear();
        self.pending_result_selection = None;
        self.has_more_results = false;
    }

    pub(super) fn invalidate_active_search(&mut self) {
        self.active_search = None;
    }

    pub(super) fn note_asset_indexing(&mut self) {
        // A search in flight owns the status.
        if self.active_search.is_none() {
            self.status = SearchOverlayStatus::Indexing;
        }
    }

    pub(super) fn note_model_progress(&mut self, message: String) {
        if !matches!(self.status, SearchOverlayStatus::Error(_)) {
            self.status = SearchOverlayStatus::Loading(message);
        }
    }

    pub(super) fn note_model_ready(&mut self) -> bool {
        let should_refresh = !self.query.trim().is_empty()
            || (self.image_pivot.is_some() && self.results.is_empty());
        if should_refresh {
            self.last_submitted_query.clear();
        }
        if self.active_search.is_none() && !matches!(self.status, SearchOverlayStatus::Error(_)) {
            self.status = SearchOverlayStatus::Ready;
        }
        should_refresh
    }

    pub(super) fn note_index_updated(&mut self) -> bool {
        let should_refresh = self.open
            && (!self.query.trim().is_empty() || self.image_pivot.is_some())
            && self.results.is_empty();
        if should_refresh {
            self.last_submitted_query.clear();
        }
        should_refresh
    }

    pub(super) fn note_indexing_failed(&mut self, asset_id: Option<i64>, error: String) -> bool {
        // An import's failure replaces only the import's Indexing note.
        // A search keeps its own status and gets its own answer.
        if matches!(self.status, SearchOverlayStatus::Indexing) {
            self.status = SearchOverlayStatus::Error(error);
        }
        // A search waiting on this image asks again. The service answers with
        // the failure, whatever order the events came in.
        let should_refresh = self.open
            && asset_id.is_some()
            && self.image_pivot.as_ref().map(|pivot| pivot.asset_id) == asset_id;
        if should_refresh {
            self.last_submitted_query.clear();
        }
        should_refresh
    }

    pub(super) fn apply_search_result(&mut self, result: SearchQueryResult) {
        let active_request_id = self
            .active_search
            .as_ref()
            .map(|request| request.request_id);
        match result {
            SearchQueryResult::Completed {
                request_id,
                mut results,
            } if Some(request_id) == active_request_id => {
                let Some(active_search) = self.active_search.take() else {
                    return;
                };
                self.last_submitted_query = active_search.cache_key.query.clone();
                self.has_more_results = results.len() > self.result_limit;
                results.truncate(self.result_limit);
                self.results = results;
                self.result_cache.insert(
                    active_search.cache_key,
                    SearchCacheEntry {
                        results: self.results.clone(),
                        has_more_results: self.has_more_results,
                    },
                );
                self.select_after_results_refresh();
                self.status = SearchOverlayStatus::Ready;
            }
            SearchQueryResult::ModelPending { request_id }
                if Some(request_id) == active_request_id =>
            {
                self.active_search = None;
                if !matches!(self.status, SearchOverlayStatus::Loading(_)) {
                    self.status =
                        SearchOverlayStatus::Loading("Preparing semantic search…".to_owned());
                }
            }
            // The service is embedding the source image. The request stays
            // active, so the palette keeps polling, until the image's Indexed
            // or Failed result replaces it with a new one.
            SearchQueryResult::SourcePending { request_id }
                if Some(request_id) == active_request_id =>
            {
                self.status = SearchOverlayStatus::Loading("Indexing…".to_owned());
            }
            SearchQueryResult::Failed { request_id, error }
                if Some(request_id) == active_request_id =>
            {
                self.mark_search_failed(error);
            }
            SearchQueryResult::Completed { .. }
            | SearchQueryResult::ModelPending { .. }
            | SearchQueryResult::SourcePending { .. }
            | SearchQueryResult::Failed { .. } => {}
        }
    }

    pub(super) fn select_for_drag(&mut self, index: usize) {
        if !self.result_selection.contains(index) {
            self.result_selection
                .update(index, SearchSelectionMode::Replace);
        }
    }

    pub(super) fn selected_result_entries(&self) -> Vec<&SearchResultAssetEntry> {
        let entries = self
            .result_selection
            .selected()
            .iter()
            .filter_map(|index| self.results.get(*index))
            .collect::<Vec<_>>();
        if entries.is_empty() {
            self.results
                .get(self.result_selection.lead().unwrap_or(0))
                .into_iter()
                .collect()
        } else {
            entries
        }
    }

    pub(super) fn all_result_entries(&self) -> &[SearchResultAssetEntry] {
        &self.results
    }

    /// Paints the palette overlay and scrim.
    ///
    /// The palette is anchored from the top of the app and enters with the
    /// shared fast settle motion. It stays modal to search/library recall, but
    /// does not borrow sidebar behavior or become persistent navigation.
    pub(super) fn paint(
        &mut self,
        ctx: &egui::Context,
        screen_rect: egui::Rect,
        install_model: Option<&LocalModelStoreStatus>,
        compact_for_drag: bool,
    ) -> OverlayPaintOutput {
        if self.active_search.is_some() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        if matches!(self.status, SearchOverlayStatus::Loading(_)) {
            ctx.request_repaint_after(Duration::from_millis(16));
        }

        let input_id = egui::Id::new("semantic_search_input");
        let width = PALETTE_WIDTH;
        let result_count = self.results.len();
        let body_h_pad = 12.0_f32;
        let grid_inner_width = width - body_h_pad * 2.0;
        let grid_layout = search_result_grid_layout(grid_inner_width, result_count);
        let grid_content_height =
            search_result_grid_content_height(result_count, grid_layout.columns);
        let grid_viewport_height = grid_content_height.min(PALETTE_GRID_MAX_HEIGHT);
        let scrim_visible = !compact_for_drag;
        let scrim_t = ctx.animate_bool(
            egui::Id::new("semantic_search_scrim_visible"),
            scrim_visible,
        );
        let scrim_alpha = (170.0 * scrim_t).round() as u8;
        if (scrim_visible && scrim_t < 1.0) || (!scrim_visible && scrim_t > 0.0) {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        egui::Area::new(egui::Id::new("semantic_search_scrim"))
            .order(egui::Order::Middle)
            .fixed_pos(screen_rect.min)
            .show(ctx, |ui| {
                let painter = ui.painter();
                painter.rect_filled(screen_rect, 0, egui::Color32::from_black_alpha(scrim_alpha));
            });
        let overlay_anchor = egui::pos2(
            screen_rect.center().x,
            screen_rect.top() + SEARCH_OVERLAY_TOP_MARGIN,
        );
        let entrance = crate::ui::motion::entrance_on_appear(
            ctx,
            egui::Id::new("semantic_search_overlay_entrance"),
        );
        let settle = crate::ui::motion::settle_offset(entrance);
        let overlay_layer = egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("semantic_search_overlay"),
        );
        crate::ui::motion::settle_layer_scale(ctx, overlay_layer, overlay_anchor, entrance);

        let mut install_action = None;
        let mut submitted_recent_search = None;
        let mut drag_start_index = None;

        let area_response = egui::Area::new(egui::Id::new("semantic_search_overlay"))
            .order(egui::Order::Foreground)
            .pivot(egui::Align2::CENTER_TOP)
            .fixed_pos(overlay_anchor - egui::vec2(0.0, settle))
            .show(ctx, |ui| {
                ui.set_opacity(entrance.clamp(0.0, 1.0));
                ui.set_width(width);
                ui.set_min_width(width);
                ui.set_max_width(width);
                crate::ui::card::frame().inner_margin(0).show(ui, |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);

                    if let Some(model) = install_model {
                        install_action = paint_palette_install_state(ui, model);
                        return;
                    }

                    let input_result = paint_palette_input_row(
                        ui,
                        &mut self.query,
                        input_id,
                        self.image_pivot.as_ref(),
                        &mut self.asset_preview_cache,
                    );
                    let response = input_result.response;
                    let pivot_backspace_dismissed = self.image_pivot.is_some()
                        && self.query.is_empty()
                        && response.has_focus()
                        && ctx.input(|input| input.key_pressed(egui::Key::Backspace));
                    if input_result.pivot_dismissed || pivot_backspace_dismissed {
                        self.dismiss_image_pivot();
                    }
                    if self.focus_requested {
                        response.request_focus();
                        self.focus_requested = !ctx.memory(|memory| memory.has_focus(input_id));
                        if self.focus_requested {
                            ctx.request_repaint_after(Duration::from_millis(16));
                        }
                    }
                    if response.changed() {
                        self.query_edited();
                    }

                    let browsing_recent = self.browsing_recent();
                    if !compact_for_drag {
                        paint_palette_divider(ui);

                        if result_count == 0 {
                            if self.query.trim().is_empty() && self.image_pivot.is_none() {
                                submitted_recent_search = paint_palette_empty_state(
                                    ui,
                                    &self.recent_searches,
                                    self.active_recent_search_index
                                        .min(self.recent_searches.len().saturating_sub(1)),
                                );
                            } else {
                                paint_palette_no_results_state(ui, &self.status);
                            }
                        } else {
                            let mut clicked_index = None;
                            let scroll_lead_index = if self.scroll_lead_result_into_view {
                                self.result_selection.lead()
                            } else {
                                None
                            };
                            let mut scrolled_lead_result = false;
                            let selected_indices = self.result_selection.selected().to_vec();
                            egui::Frame::new()
                                .inner_margin(egui::Margin {
                                    left: body_h_pad as i8,
                                    right: body_h_pad as i8,
                                    top: body_h_pad as i8,
                                    bottom: body_h_pad as i8,
                                })
                                .show(ui, |ui| {
                                    ui.set_min_width(grid_inner_width);
                                    ui.set_max_width(grid_inner_width);
                                    let mut render_grid = |ui: &mut egui::Ui| {
                                        ui.spacing_mut().item_spacing = egui::vec2(
                                            crate::ui::theme::SPACE_2,
                                            crate::ui::theme::SPACE_2,
                                        );
                                        for (row_index, row_groups) in self
                                            .results
                                            .chunks(grid_layout.columns.max(1))
                                            .enumerate()
                                        {
                                            ui.horizontal(|ui| {
                                                ui.spacing_mut().item_spacing.x =
                                                    crate::ui::theme::SPACE_2;
                                                for (column_index, group) in
                                                    row_groups.iter().enumerate()
                                                {
                                                    let index = row_index * grid_layout.columns
                                                        + column_index;
                                                    let selected =
                                                        selected_indices.contains(&index);
                                                    let response = search_result_tile(
                                                        ui,
                                                        group,
                                                        &mut self.asset_preview_cache,
                                                        selected,
                                                        grid_layout.tile_width,
                                                    );
                                                    if scroll_lead_index == Some(index) {
                                                        ui.scroll_to_rect_animation(
                                                            response.rect.expand2(egui::vec2(
                                                                0.0,
                                                                SEARCH_RESULT_SCROLL_MARGIN,
                                                            )),
                                                            None,
                                                            SEARCH_RESULT_SCROLL_ANIMATION,
                                                        );
                                                        scrolled_lead_result = true;
                                                    }
                                                    if response.clicked() {
                                                        clicked_index = Some((
                                                            index,
                                                            ctx.input(|input| {
                                                                if input.modifiers.shift {
                                                                    SearchSelectionMode::Range
                                                                } else if input.modifiers.command
                                                                    || input.modifiers.ctrl
                                                                {
                                                                    SearchSelectionMode::Toggle
                                                                } else {
                                                                    SearchSelectionMode::Replace
                                                                }
                                                            }),
                                                        ));
                                                    }
                                                    if response.drag_started() {
                                                        drag_start_index = Some(index);
                                                    }
                                                }
                                            });
                                        }
                                    };

                                    if grid_content_height <= PALETTE_GRID_MAX_HEIGHT {
                                        render_grid(ui);
                                    } else {
                                        egui::ScrollArea::vertical()
                                            .max_height(grid_viewport_height)
                                            .auto_shrink([false, false])
                                            .show(ui, |ui| render_grid(ui));
                                    }
                                });
                            if scrolled_lead_result {
                                self.scroll_lead_result_into_view = false;
                            }
                            if let Some((index, mode)) = clicked_index {
                                self.scroll_lead_result_into_view = true;
                                self.result_selection.update(index, mode);
                            }
                        }

                        paint_palette_footer(
                            ui,
                            &self.status,
                            result_count,
                            self.has_more_results,
                            browsing_recent,
                        );
                    }
                });
            });

        let overlay_rect = area_response.response.rect;
        self.last_expanded_overlay_rect = Some(overlay_rect);

        OverlayPaintOutput {
            overlay_rect,
            grid_columns: grid_layout.columns,
            install_action,
            submitted_recent_search,
            drag_start_index,
        }
    }

    pub(super) fn should_dismiss_on_outside_click(
        &mut self,
        ctx: &egui::Context,
        overlay_rect: egui::Rect,
        placement_active: bool,
        drop_committed: bool,
        provisional_cancelled: bool,
    ) -> bool {
        let clicked_outside = ctx.input(|input| {
            input.pointer.any_click()
                && input
                    .pointer
                    .interact_pos()
                    .is_some_and(|pointer_pos| !overlay_rect.contains(pointer_pos))
        });
        let suppress_outside_click = std::mem::take(&mut self.suppress_next_outside_click);
        clicked_outside
            && !suppress_outside_click
            && !placement_active
            && !drop_committed
            && !provisional_cancelled
    }

    pub(super) fn handle_keyboard(
        &mut self,
        ctx: &egui::Context,
        grid_columns: usize,
    ) -> OverlayKeyboardOutcome {
        let mut outcome = OverlayKeyboardOutcome::default();

        if !self.results.is_empty() {
            let last_index = self.results.len() - 1;
            let lead_index = self.result_selection.lead().unwrap_or(0);
            let lead_is_on_bottom_row =
                result_is_on_bottom_row(lead_index, last_index, grid_columns);
            let arrow_selection_mode = if ctx.input(|input| input.modifiers.shift) {
                SearchSelectionMode::Range
            } else {
                SearchSelectionMode::Replace
            };
            if ctx.input(|input| input.key_pressed(egui::Key::ArrowRight)) {
                let index = (lead_index + 1).min(last_index);
                self.result_selection.update(index, arrow_selection_mode);
                self.scroll_lead_result_into_view = true;
            } else if ctx.input(|input| input.key_pressed(egui::Key::ArrowLeft)) {
                let index = lead_index.saturating_sub(1);
                self.result_selection.update(index, arrow_selection_mode);
                self.scroll_lead_result_into_view = true;
            } else if ctx.input(|input| input.key_pressed(egui::Key::ArrowDown)) {
                if lead_is_on_bottom_row && self.has_more_results {
                    let next_row_index = lead_index + grid_columns;
                    self.pending_result_selection = Some(PendingResultSelection {
                        index: next_row_index,
                        mode: arrow_selection_mode,
                    });
                    self.result_limit += SEARCH_RESULT_PAGE_SIZE;
                    outcome.load_more = true;
                } else {
                    let index = (lead_index + grid_columns).min(last_index);
                    self.result_selection.update(index, arrow_selection_mode);
                    self.scroll_lead_result_into_view = true;
                }
            } else if ctx.input(|input| input.key_pressed(egui::Key::ArrowUp)) {
                let index = lead_index.saturating_sub(grid_columns);
                self.result_selection.update(index, arrow_selection_mode);
                self.scroll_lead_result_into_view = true;
            }

            if ctx.input(|input| input.key_pressed(egui::Key::Enter)) {
                outcome.place = Some(if ctx.input(|input| input.modifiers.command) {
                    OverlayPlaceRequest::All
                } else {
                    OverlayPlaceRequest::Selected
                });
            }
        } else if self.browsing_recent() {
            let last_recent_index = self.recent_searches.len() - 1;
            if ctx.input(|input| input.key_pressed(egui::Key::ArrowDown)) {
                self.active_recent_search_index =
                    (self.active_recent_search_index + 1).min(last_recent_index);
            } else if ctx.input(|input| input.key_pressed(egui::Key::ArrowUp)) {
                self.active_recent_search_index = self.active_recent_search_index.saturating_sub(1);
            } else if ctx.input(|input| input.key_pressed(egui::Key::Enter)) {
                let recent_search = self.recent_searches
                    [self.active_recent_search_index.min(last_recent_index)]
                .clone();
                outcome.submit_recent = Some(recent_search);
            }
        }

        outcome
    }

    pub(super) fn note_load_more_submitted(&mut self) {
        if self.pending_result_selection.is_none() {
            self.scroll_lead_result_into_view = true;
        }
    }

    #[cfg(test)]
    pub(super) fn active_search_request_id(&self) -> Option<u64> {
        self.active_search
            .as_ref()
            .map(|request| request.request_id)
    }

    /// An empty query with no pivot lists recent searches for the keyboard.
    fn browsing_recent(&self) -> bool {
        self.query.trim().is_empty()
            && self.image_pivot.is_none()
            && !self.recent_searches.is_empty()
    }

    fn reset_result_navigation(&mut self) {
        self.pending_result_selection = None;
        self.result_limit = SEARCH_RESULT_PAGE_SIZE;
        self.has_more_results = false;
    }

    fn clear_query_results(&mut self) {
        self.last_submitted_query.clear();
        self.active_search = None;
        self.results.clear();
        self.result_selection.clear();
        self.reset_result_navigation();
    }

    fn query_edited(&mut self) {
        self.last_query_edit_at = Some(Instant::now());
        self.result_selection.select_initial(self.results.len());
        self.active_recent_search_index = 0;
        self.reset_result_navigation();
        if self.query.trim().is_empty() && self.image_pivot.is_none() {
            self.results.clear();
            self.result_selection.clear();
        }
    }

    fn dismiss_image_pivot(&mut self) {
        self.image_pivot = None;
        self.clear_query_results();
        self.active_recent_search_index = 0;
        self.last_query_edit_at = Some(Instant::now());
    }

    fn record_recent_search(&mut self, query: &str) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }

        let mut recent_searches = self
            .recent_searches
            .iter()
            .filter(|recent| recent.as_str() != query)
            .cloned()
            .collect::<Vec<_>>();
        recent_searches.insert(0, query.to_owned());
        recent_searches.truncate(MAX_RECENT_SEARCHES);
        if recent_searches != self.recent_searches {
            self.recent_searches = recent_searches;
            self.recent_searches_dirty = true;
            self.active_recent_search_index = 0;
        }
    }

    fn current_cache_key(&self, query: &str, pivot_asset_id: Option<i64>) -> SearchCacheKey {
        SearchCacheKey {
            query: query.to_owned(),
            pivot_asset_id,
            result_limit: self.result_limit,
        }
    }

    fn select_after_results_refresh(&mut self) {
        let Some(pending) = self.pending_result_selection.take() else {
            self.result_selection.select_initial(self.results.len());
            return;
        };

        if self.results.is_empty() {
            self.result_selection.clear();
            return;
        }

        let index = pending.index.min(self.results.len() - 1);
        self.result_selection.update(index, pending.mode);
        self.scroll_lead_result_into_view = true;
    }
}

fn result_is_on_bottom_row(index: usize, last_index: usize, columns: usize) -> bool {
    index / columns.max(1) == last_index / columns.max(1)
}

fn normalized_recent_searches(recent_searches: Vec<String>) -> Vec<String> {
    let mut normalized = Vec::new();
    for query in recent_searches {
        let query = query.trim();
        if query.is_empty() || normalized.iter().any(|recent| recent == query) {
            continue;
        }
        normalized.push(query.to_owned());
        if normalized.len() == MAX_RECENT_SEARCHES {
            break;
        }
    }
    normalized
}

fn model_store_overlay_status(status: &LocalModelStoreStatus) -> SearchOverlayStatus {
    match status {
        LocalModelStoreStatus::Installed | LocalModelStoreStatus::Missing => {
            SearchOverlayStatus::Ready
        }
        LocalModelStoreStatus::Downloading { percent } => {
            SearchOverlayStatus::Loading(format!("Installing Semantic Search {percent}%"))
        }
        LocalModelStoreStatus::Failed(error) => SearchOverlayStatus::Error(error.clone()),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ActiveSearchRequest, ImageSearchPivot, PendingResultSelection, SEARCH_RESULT_PAGE_SIZE,
        SearchCacheKey, SearchOverlay, SearchOverlayStatus, SearchSelectionMode,
        result_is_on_bottom_row,
    };
    use crate::search::semantic::{SearchQueryResult, SearchResultAssetEntry};

    fn search_result_groups(count: usize) -> Vec<SearchResultAssetEntry> {
        (0..count)
            .map(|index| SearchResultAssetEntry {
                asset_id: index as i64,
                asset_preview_path: None,
                asset_width: 1,
                asset_height: 1,
            })
            .collect()
    }

    #[test]
    fn pending_model_preserves_results_and_ignores_stale_requests() {
        let mut overlay = SearchOverlay {
            query: "cat".to_owned(),
            results: search_result_groups(2),
            ..Default::default()
        };
        overlay.result_selection.replace(1);
        overlay.active_search = Some(ActiveSearchRequest {
            request_id: 7,
            cache_key: overlay.current_cache_key("cat", None),
        });
        overlay.apply_search_result(SearchQueryResult::ModelPending { request_id: 6 });
        assert_eq!(overlay.active_search_request_id(), Some(7));
        overlay.apply_search_result(SearchQueryResult::ModelPending { request_id: 7 });
        assert_eq!(overlay.active_search_request_id(), None);
        assert!(matches!(
            overlay.status,
            SearchOverlayStatus::Loading(ref message) if message == "Preparing semantic search…"
        ));
        assert_eq!(overlay.results.len(), 2);
        assert_eq!(overlay.result_selection.lead(), Some(1));

        overlay.active_search = Some(ActiveSearchRequest {
            request_id: 8,
            cache_key: overlay.current_cache_key("cat", None),
        });
        overlay.apply_search_result(SearchQueryResult::Failed {
            request_id: 8,
            error: "Loading model…".to_owned(),
        });
        assert!(matches!(
            overlay.status,
            SearchOverlayStatus::Error(ref message) if message == "Loading model…"
        ));
        assert!(overlay.results.is_empty());
    }

    #[test]
    fn typing_retains_results_while_pivot_and_recent_queries_reset_them() {
        let mut overlay = SearchOverlay {
            query: "cat".to_owned(),
            results: search_result_groups(2),
            result_limit: SEARCH_RESULT_PAGE_SIZE * 2,
            has_more_results: true,
            ..Default::default()
        };
        overlay.result_selection.replace(1);
        overlay.query_edited();
        assert_eq!(overlay.results.len(), 2);
        assert_eq!(overlay.result_selection.lead(), Some(1));
        assert_eq!(overlay.result_limit, SEARCH_RESULT_PAGE_SIZE);
        assert!(!overlay.has_more_results);
        assert!(overlay.last_query_edit_at.is_some());

        overlay.prepare_image_pivot_search(ImageSearchPivot {
            asset_id: 12,
            asset_preview_path: None,
        });
        assert!(overlay.query.is_empty());
        assert!(overlay.results.is_empty());
        assert_eq!(
            overlay.image_pivot,
            Some(ImageSearchPivot {
                asset_id: 12,
                asset_preview_path: None,
            })
        );
        assert!(overlay.last_query_edit_at.is_none());

        overlay.prepare_recent_search("dog");
        assert_eq!(overlay.query, "dog");
        assert_eq!(overlay.image_pivot, None);
        assert!(overlay.last_query_edit_at.is_none());
    }

    #[test]
    fn indexed_events_do_not_churn_existing_visible_results() {
        let mut overlay = SearchOverlay {
            open: true,
            query: "boat".to_owned(),
            last_submitted_query: "boat".to_owned(),
            results: vec![SearchResultAssetEntry {
                asset_id: 10,
                asset_preview_path: None,
                asset_width: 1,
                asset_height: 1,
            }],
            ..Default::default()
        };

        let should_refresh = overlay.note_index_updated();

        assert!(!should_refresh);
        assert_eq!(overlay.last_submitted_query, "boat");
        assert_eq!(
            overlay
                .results
                .iter()
                .map(|entry| entry.asset_id)
                .collect::<Vec<_>>(),
            vec![10]
        );
    }

    #[test]
    fn bottom_row_detection_handles_partial_rows() {
        assert!(!result_is_on_bottom_row(4, 7, 5));
        assert!(result_is_on_bottom_row(5, 7, 5));
        assert!(result_is_on_bottom_row(7, 7, 5));
    }

    #[test]
    fn result_expansion_selects_pending_next_row_column_after_async_refresh() {
        let mut overlay = SearchOverlay {
            query: "mountain".to_owned(),
            last_submitted_query: "mountain".to_owned(),
            result_limit: SEARCH_RESULT_PAGE_SIZE * 3,
            results: search_result_groups(10),
            ..Default::default()
        };
        overlay.result_selection.replace(9);
        overlay.pending_result_selection = Some(PendingResultSelection {
            index: 10,
            mode: SearchSelectionMode::Replace,
        });
        let cache_key = SearchCacheKey {
            query: "mountain".to_owned(),
            pivot_asset_id: None,
            result_limit: overlay.result_limit,
        };
        overlay.active_search = Some(ActiveSearchRequest {
            request_id: 7,
            cache_key,
        });

        overlay.apply_search_result(SearchQueryResult::Completed {
            request_id: 7,
            results: search_result_groups(16),
        });

        assert_eq!(overlay.results.len(), SEARCH_RESULT_PAGE_SIZE * 3);
        assert_eq!(overlay.result_selection.lead(), Some(10));
        assert_eq!(overlay.result_selection.selected(), &[10]);
        assert!(overlay.scroll_lead_result_into_view);
    }

    #[test]
    fn result_drag_uses_selected_result_assets() {
        let mut overlay = SearchOverlay {
            results: vec![
                SearchResultAssetEntry {
                    asset_id: 10,
                    asset_preview_path: None,
                    asset_width: 1,
                    asset_height: 1,
                },
                SearchResultAssetEntry {
                    asset_id: 11,
                    asset_preview_path: None,
                    asset_width: 1,
                    asset_height: 1,
                },
            ],
            ..Default::default()
        };
        overlay.result_selection.replace(0);
        overlay
            .result_selection
            .update(1, SearchSelectionMode::Toggle);

        overlay.select_for_drag(1);

        let asset_ids = overlay
            .selected_result_entries()
            .into_iter()
            .map(|entry| entry.asset_id)
            .collect::<Vec<_>>();
        assert_eq!(asset_ids, vec![10, 11]);
    }

    #[test]
    fn close_preserves_recent_searches_and_resets_session_state() {
        let mut overlay = SearchOverlay::default();
        overlay.set_recent_searches(vec!["chairs".to_owned()]);
        overlay.open = true;
        overlay.query = "arches".to_owned();
        let _ = overlay.prepare_query_submission();
        overlay.results = search_result_groups(2);
        overlay.result_selection.replace(1);
        overlay.has_more_results = true;

        overlay.close();

        assert!(!overlay.open);
        assert!(overlay.query.is_empty());
        assert!(overlay.results.is_empty());
        assert!(overlay.result_selection.selected().is_empty());
        assert!(!overlay.has_more_results);
        assert_eq!(overlay.recent_searches(), &["arches", "chairs"]);
        assert!(overlay.take_recent_searches_dirty());
    }
}
