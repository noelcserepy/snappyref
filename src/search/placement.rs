use std::time::Duration;

use eframe::egui;

use crate::canvas::CanvasState;

#[derive(Clone, Copy)]
pub(crate) struct SearchPlacementCreationConfig {
    pub(crate) placement_target_area: f32,
    pub(crate) placement_gap: f32,
    pub(crate) visible_canvas_rect: egui::Rect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SearchDropRequest {
    pub asset_ids: Vec<i64>,
    pub provisional_placement_ids: Vec<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SearchPlacementItem {
    pub asset_id: i64,
    pub dimensions: (u32, u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PlacementOutcome {
    None,
    Cancelled,
    Commit(SearchDropRequest),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlacementPhase {
    DraggingInsideOverlay,
    PlacingOnCanvas { auto_fit_applied: bool },
}

#[derive(Clone, Debug)]
struct ActiveSearchPlacement {
    items: Vec<SearchPlacementItem>,
    phase: PlacementPhase,
}

/// Owns the search-to-canvas placement session (drag from the palette grid or
/// keyboard Enter placement) independently of palette state and semantic search
/// runtime. Capturing each item's `(asset_id, dimensions)` at start decouples
/// canvas provisional placement from live overlay results.
#[derive(Default)]
pub(super) struct SearchCanvasPlacement {
    active: Option<ActiveSearchPlacement>,
}

impl SearchCanvasPlacement {
    pub(super) fn start_drag(&mut self, items: Vec<SearchPlacementItem>) {
        if items.is_empty() {
            return;
        }
        self.active = Some(ActiveSearchPlacement {
            items,
            phase: PlacementPhase::DraggingInsideOverlay,
        });
    }

    pub(super) fn start_keyboard(
        &mut self,
        items: Vec<SearchPlacementItem>,
        canvas: &mut CanvasState,
        pointer_pos: Option<egui::Pos2>,
        screen_rect: egui::Rect,
        config: SearchPlacementCreationConfig,
    ) {
        if items.is_empty() {
            return;
        }

        let pointer_world = pointer_pos
            .map(|pos| canvas.screen_to_world(pos, screen_rect))
            .unwrap_or_else(|| canvas.screen_to_world(screen_rect.center(), screen_rect));
        Self::create_provisional_placements(canvas, &items, pointer_world, screen_rect, config);
        self.active = Some(ActiveSearchPlacement {
            items,
            phase: PlacementPhase::PlacingOnCanvas {
                auto_fit_applied: false,
            },
        });
    }

    pub(super) fn prepare_canvas_batch(
        &mut self,
        ctx: &egui::Context,
        canvas: &mut CanvasState,
        expanded_overlay_rect: Option<egui::Rect>,
        screen_rect: egui::Rect,
        config: SearchPlacementCreationConfig,
    ) {
        if self.active.is_none() {
            return;
        }
        let egui_pointer_pos = ctx.input(|input| input.pointer.latest_pos());
        let pointer_pos = crate::platform::native_drop::cursor_screen_pos().or(egui_pointer_pos);
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let Some(expanded_rect) = expanded_overlay_rect else {
            return;
        };

        if matches!(active.phase, PlacementPhase::DraggingInsideOverlay) {
            let Some(pointer_pos) =
                pointer_pos.filter(|pos| !expanded_rect.expand(2.0).contains(*pos))
            else {
                return;
            };
            let pointer_world = canvas.screen_to_world(pointer_pos, screen_rect);
            Self::update_provisional_batch_at(
                ctx,
                canvas,
                active,
                pointer_world,
                Some(pointer_pos),
                screen_rect,
                config,
            );
            ctx.request_repaint_after(Duration::from_millis(16));
            return;
        }

        if let Some(pointer_pos) = pointer_pos {
            let pointer_world = canvas.screen_to_world(pointer_pos, screen_rect);
            Self::update_provisional_batch_at(
                ctx,
                canvas,
                active,
                pointer_world,
                Some(pointer_pos),
                screen_rect,
                config,
            );
        }
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    /// Cancels an active provisional canvas batch on Escape. Returns `true`
    /// when a provisional batch was cancelled so the overlay stays open;
    /// returns `false` when the caller should close the overlay instead.
    pub(super) fn handle_escape(&mut self, canvas: &mut CanvasState) -> bool {
        if self.provisional_batch_active() {
            self.cancel(canvas);
            true
        } else {
            false
        }
    }

    pub(super) fn handle_pointer_finish(
        &mut self,
        ctx: &egui::Context,
        canvas: &mut CanvasState,
    ) -> PlacementOutcome {
        let Some(active) = &self.active else {
            return PlacementOutcome::None;
        };
        let placing_on_canvas = matches!(active.phase, PlacementPhase::PlacingOnCanvas { .. });
        let (secondary_clicked, commit_clicked, any_released) = ctx.input(|input| {
            (
                input.pointer.secondary_clicked(),
                provisional_placement_commit_requested(
                    input.pointer.primary_clicked(),
                    input.modifiers,
                ),
                input.pointer.any_released(),
            )
        });
        if secondary_clicked && placing_on_canvas {
            self.cancel(canvas);
            ctx.request_repaint_after(Duration::from_millis(16));
            PlacementOutcome::Cancelled
        } else if commit_clicked && placing_on_canvas {
            let active = self.active.take().expect("active search placement");
            ctx.request_repaint_after(Duration::from_millis(16));
            PlacementOutcome::Commit(Self::build_drop_request(active, canvas))
        } else if any_released {
            let active = self.active.take().expect("active search placement");
            ctx.request_repaint_after(Duration::from_millis(16));
            if placing_on_canvas {
                PlacementOutcome::Commit(Self::build_drop_request(active, canvas))
            } else {
                PlacementOutcome::None
            }
        } else {
            PlacementOutcome::None
        }
    }

    pub(super) fn cancel(&mut self, canvas: &mut CanvasState) {
        self.active = None;
        crate::placement::lifecycle::cancel_provisional_batch(canvas);
    }

    pub(super) fn reset(&mut self) {
        self.active = None;
    }

    pub(super) fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub(super) fn provisional_batch_active(&self) -> bool {
        matches!(
            self.active.as_ref().map(|active| active.phase),
            Some(PlacementPhase::PlacingOnCanvas { .. })
        )
    }

    pub(super) fn needs_initial_provisional_batch(&self) -> bool {
        matches!(
            self.active.as_ref().map(|active| active.phase),
            Some(PlacementPhase::DraggingInsideOverlay)
        )
    }

    fn build_drop_request(
        active: ActiveSearchPlacement,
        canvas: &CanvasState,
    ) -> SearchDropRequest {
        let asset_ids = active.items.into_iter().map(|item| item.asset_id).collect();
        let provisional_placement_ids = canvas
            .provisional_placements_in_selection_order()
            .into_iter()
            .map(|placement| placement.state.id)
            .collect();
        SearchDropRequest {
            asset_ids,
            provisional_placement_ids,
        }
    }

    fn create_provisional_placements(
        canvas: &mut CanvasState,
        items: &[SearchPlacementItem],
        anchor_world: egui::Pos2,
        screen_rect: egui::Rect,
        config: SearchPlacementCreationConfig,
    ) {
        let source_intents = items
            .iter()
            .map(
                |item| crate::placement::creation::ProvisionalSourceIntent::ExistingAsset {
                    asset_id: item.asset_id,
                    dimensions: (item.dimensions.0.max(1), item.dimensions.1.max(1)),
                },
            )
            .collect::<Vec<_>>();

        crate::placement::lifecycle::start_provisional_batch(
            canvas,
            source_intents,
            anchor_world,
            screen_rect,
            crate::placement::creation::PlacementCreationSettings {
                placement_target_area: config.placement_target_area,
                gap: config.placement_gap,
            },
        );
    }

    fn update_provisional_batch_at(
        ctx: &egui::Context,
        canvas: &mut CanvasState,
        active: &mut ActiveSearchPlacement,
        pointer_world: egui::Pos2,
        pointer_screen: Option<egui::Pos2>,
        screen_rect: egui::Rect,
        config: SearchPlacementCreationConfig,
    ) {
        match active.phase {
            PlacementPhase::DraggingInsideOverlay => {
                Self::create_provisional_placements(
                    canvas,
                    &active.items,
                    pointer_world,
                    screen_rect,
                    config,
                );
                active.phase = PlacementPhase::PlacingOnCanvas {
                    auto_fit_applied: false,
                };
            }
            PlacementPhase::PlacingOnCanvas { .. } => {
                let now_seconds = ctx.input(|input| input.time);
                canvas.move_selected_placement_group_to_center(
                    pointer_world,
                    screen_rect,
                    now_seconds,
                );
            }
        }

        let provisional_bounds = canvas.selected_bounds_world();
        if let PlacementPhase::PlacingOnCanvas { auto_fit_applied } = &mut active.phase
            && !*auto_fit_applied
            && let Some(bounds) = provisional_bounds
            && crate::placement::creation::fit_selection_bounds_if_needed(
                canvas,
                bounds,
                screen_rect,
                config.visible_canvas_rect,
            )
        {
            *auto_fit_applied = true;
            if let Some(pointer_screen) = pointer_screen {
                let now_seconds = ctx.input(|input| input.time);
                let recentered_world = canvas.screen_to_world(pointer_screen, screen_rect);
                canvas.move_selected_placement_group_to_center(
                    recentered_world,
                    screen_rect,
                    now_seconds,
                );
            }
        }
    }
}

fn provisional_placement_commit_requested(
    primary_clicked: bool,
    modifiers: egui::Modifiers,
) -> bool {
    primary_clicked && !modifiers.alt && !modifiers.command && !modifiers.ctrl && !modifiers.shift
}

#[cfg(test)]
mod tests {
    use eframe::egui;

    use super::{
        ActiveSearchPlacement, PlacementOutcome, PlacementPhase, SearchCanvasPlacement,
        SearchDropRequest, SearchPlacementCreationConfig, SearchPlacementItem,
        provisional_placement_commit_requested,
    };
    use crate::canvas::CanvasState;
    use crate::data::{Placement, PlacementState};

    fn test_screen_rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))
    }

    fn pointer_press_input(pos: egui::Pos2, button: egui::PointerButton) -> egui::RawInput {
        egui::RawInput {
            events: vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
            ],
            ..Default::default()
        }
    }

    fn pointer_release_input(pos: egui::Pos2, button: egui::PointerButton) -> egui::RawInput {
        egui::RawInput {
            events: vec![egui::Event::PointerButton {
                pos,
                button,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            }],
            ..Default::default()
        }
    }

    #[test]
    fn provisional_placement_commit_requires_unmodified_primary_click() {
        assert!(provisional_placement_commit_requested(
            true,
            egui::Modifiers::default()
        ));
        assert!(!provisional_placement_commit_requested(
            true,
            egui::Modifiers {
                alt: true,
                ..Default::default()
            }
        ));
        assert!(!provisional_placement_commit_requested(
            true,
            egui::Modifiers {
                shift: true,
                ..Default::default()
            }
        ));
        assert!(!provisional_placement_commit_requested(
            false,
            egui::Modifiers::default()
        ));
    }

    #[test]
    fn search_asset_drag_uses_compact_provisional_placements() {
        let mut canvas = CanvasState::default();
        let mut active = ActiveSearchPlacement {
            items: (1..=5)
                .map(|asset_id| SearchPlacementItem {
                    asset_id,
                    dimensions: (100, 100),
                })
                .collect(),
            phase: PlacementPhase::DraggingInsideOverlay,
        };

        let ctx = egui::Context::default();
        let screen_rect = test_screen_rect();
        SearchCanvasPlacement::update_provisional_batch_at(
            &ctx,
            &mut canvas,
            &mut active,
            egui::pos2(400.0, 300.0),
            None,
            screen_rect,
            SearchPlacementCreationConfig {
                placement_target_area: 10_000.0,
                placement_gap: 10.0,
                visible_canvas_rect: screen_rect,
            },
        );

        let layout = canvas
            .provisional_placements_in_selection_order()
            .into_iter()
            .map(|placement| {
                (
                    placement.state.geometry.center,
                    placement.scaled_display_size(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            layout,
            vec![
                (egui::pos2(345.0, 190.0), egui::vec2(100.0, 100.0)),
                (egui::pos2(455.0, 190.0), egui::vec2(100.0, 100.0)),
                (egui::pos2(345.0, 300.0), egui::vec2(100.0, 100.0)),
                (egui::pos2(455.0, 300.0), egui::vec2(100.0, 100.0)),
                (egui::pos2(345.0, 410.0), egui::vec2(100.0, 100.0)),
            ]
        );
    }

    #[test]
    fn search_asset_drag_recenters_group_after_auto_fit() {
        let mut canvas = CanvasState::default();
        let mut active = ActiveSearchPlacement {
            items: (1..=4)
                .map(|asset_id| SearchPlacementItem {
                    asset_id,
                    dimensions: (1600, 1200),
                })
                .collect(),
            phase: PlacementPhase::DraggingInsideOverlay,
        };
        let ctx = egui::Context::default();
        let screen_rect = test_screen_rect();
        let pointer_screen = egui::pos2(900.0, 600.0);
        let pointer_world = canvas.screen_to_world(pointer_screen, screen_rect);

        SearchCanvasPlacement::update_provisional_batch_at(
            &ctx,
            &mut canvas,
            &mut active,
            pointer_world,
            Some(pointer_screen),
            screen_rect,
            SearchPlacementCreationConfig {
                placement_target_area: 360_000.0,
                placement_gap: crate::ui::theme::SPACE_2,
                visible_canvas_rect: egui::Rect::from_min_size(
                    egui::pos2(260.0, 220.0),
                    egui::vec2(280.0, 180.0),
                ),
            },
        );

        let bounds = canvas
            .selected_bounds_world()
            .expect("expected provisional search placement bounds");
        let recentered_pointer_world = canvas.screen_to_world(pointer_screen, screen_rect);
        assert_eq!(
            active.phase,
            PlacementPhase::PlacingOnCanvas {
                auto_fit_applied: true,
            }
        );
        assert!(
            (bounds.center().x - recentered_pointer_world.x).abs() < 0.5,
            "world center {:?} should match pointer world {:?}",
            bounds.center(),
            recentered_pointer_world
        );
        assert!(
            (bounds.center().y - recentered_pointer_world.y).abs() < 0.5,
            "world center {:?} should match pointer world {:?}",
            bounds.center(),
            recentered_pointer_world
        );
    }

    #[test]
    fn search_drag_uses_asset_sizes_for_new_placements() {
        let mut canvas = CanvasState::default();
        let source_positions = [
            egui::pos2(-800.0, -600.0),
            egui::pos2(900.0, -420.0),
            egui::pos2(-500.0, 350.0),
            egui::pos2(700.0, 720.0),
            egui::pos2(0.0, 1300.0),
        ];
        for (index, position) in source_positions.iter().enumerate() {
            let item_id = 100 + index as i64;
            let asset_id = 10 + index as i64;
            let asset = crate::data::Asset {
                id: asset_id,
                original_path: std::path::PathBuf::from("search-result"),
                filename: "search-result".to_owned(),
                mime_type: "image/png".to_owned(),
                width: 200,
                height: 100,
            };
            canvas.add_unresolved_placement(Placement::loaded(
                PlacementState {
                    id: item_id,
                    geometry: crate::data::RectGeometry::new(
                        *position,
                        egui::Vec2::ZERO,
                        0.5,
                        0.0,
                        index as i32,
                    ),
                    archived: false,
                },
                asset,
            ));
        }
        let mut active = ActiveSearchPlacement {
            items: (10..=14)
                .map(|asset_id| SearchPlacementItem {
                    asset_id,
                    dimensions: (200, 100),
                })
                .collect(),
            phase: PlacementPhase::DraggingInsideOverlay,
        };

        let ctx = egui::Context::default();
        let screen_rect = test_screen_rect();
        SearchCanvasPlacement::update_provisional_batch_at(
            &ctx,
            &mut canvas,
            &mut active,
            egui::pos2(400.0, 300.0),
            None,
            screen_rect,
            SearchPlacementCreationConfig {
                placement_target_area: 5_000.0,
                placement_gap: 10.0,
                visible_canvas_rect: screen_rect,
            },
        );

        let layout = canvas
            .provisional_placements_in_selection_order()
            .into_iter()
            .map(|placement| {
                (
                    placement.state.geometry.center,
                    placement.scaled_display_size(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            layout,
            vec![
                (egui::pos2(345.0, 240.0), egui::vec2(100.0, 50.0)),
                (egui::pos2(455.0, 240.0), egui::vec2(100.0, 50.0)),
                (egui::pos2(345.0, 300.0), egui::vec2(100.0, 50.0)),
                (egui::pos2(455.0, 300.0), egui::vec2(100.0, 50.0)),
                (egui::pos2(345.0, 360.0), egui::vec2(100.0, 50.0)),
            ]
        );
    }

    #[test]
    fn search_drag_updates_snap_guides_after_provisional_placement_exists() {
        let mut canvas = CanvasState::default();
        canvas.set_placement_gap(24.0);
        let target_asset = crate::data::Asset {
            id: 900,
            original_path: std::path::PathBuf::from("snap-target"),
            filename: "snap-target".to_owned(),
            mime_type: "image/png".to_owned(),
            width: 100,
            height: 100,
        };
        canvas.add_unresolved_placement(Placement::loaded(
            PlacementState::with_display_size(
                900,
                egui::pos2(0.0, 0.0),
                egui::vec2(100.0, 100.0),
                1.0,
                0.0,
                0,
                false,
            ),
            target_asset,
        ));

        let mut active = ActiveSearchPlacement {
            items: (1..=2)
                .map(|asset_id| SearchPlacementItem {
                    asset_id,
                    dimensions: (100, 100),
                })
                .collect(),
            phase: PlacementPhase::DraggingInsideOverlay,
        };
        let ctx = egui::Context::default();
        let screen_rect = test_screen_rect();
        let config = SearchPlacementCreationConfig {
            placement_target_area: 10_000.0,
            placement_gap: crate::ui::theme::SPACE_2,
            visible_canvas_rect: screen_rect,
        };

        SearchCanvasPlacement::update_provisional_batch_at(
            &ctx,
            &mut canvas,
            &mut active,
            egui::pos2(400.0, 0.0),
            None,
            screen_rect,
            config,
        );
        assert_eq!(canvas.guide_snap_indicator_count(), 0);
        let initial_bounds = canvas
            .selected_bounds_world()
            .expect("expected provisional search placement bounds");
        let snap_center_x = 50.0 + 24.0 + initial_bounds.width() * 0.5 - 2.0;
        ctx.input_mut(|input| {
            input.time = 10.0;
        });

        SearchCanvasPlacement::update_provisional_batch_at(
            &ctx,
            &mut canvas,
            &mut active,
            egui::pos2(snap_center_x, 0.0),
            None,
            screen_rect,
            config,
        );

        assert_eq!(canvas.guide_snap_indicator_count(), 1);
        assert!(canvas.guide_snap_mark_count() > 0);
        assert!(!canvas.selection_border_visible(10.5));
        assert!(canvas.selection_border_visible(12.1));
    }

    #[test]
    fn keyboard_search_placement_creates_selected_provisional_placements() {
        let mut placement = SearchCanvasPlacement::default();
        let mut canvas = CanvasState::default();
        let screen_rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));

        placement.start_keyboard(
            vec![SearchPlacementItem {
                asset_id: 10,
                dimensions: (200, 100),
            }],
            &mut canvas,
            Some(egui::pos2(400.0, 300.0)),
            screen_rect,
            SearchPlacementCreationConfig {
                placement_target_area: 20_000.0,
                placement_gap: 24.0,
                visible_canvas_rect: screen_rect,
            },
        );

        let selected = canvas.selected_placement_ids();
        assert_eq!(selected.len(), 1);
        let record = canvas.placement_for_id(selected[0]).unwrap();
        assert_eq!(
            record.lifecycle,
            crate::data::PlacementLifecycle::Provisional
        );
        assert_eq!(record.asset_id(), Some(10));
        assert!(matches!(
            record.content,
            crate::data::PlacementContent::Loading {
                source: crate::data::ContentResolutionSource::SearchAsset { asset_id: 10 },
                ..
            }
        ));
    }

    #[test]
    fn prepare_canvas_provisional_batch_updates_arrangement_inputs_before_overlay_paint() {
        let ctx = egui::Context::default();
        let mut placement = SearchCanvasPlacement::default();
        let mut canvas = CanvasState::default();
        let expanded_overlay_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(240.0, 240.0),
        ));
        placement.start_drag(vec![SearchPlacementItem {
            asset_id: 1,
            dimensions: (100, 100),
        }]);
        assert!(placement.needs_initial_provisional_batch());

        let screen_rect = test_screen_rect();
        let _ = crate::ui::test_frame::run_ui(
            &ctx,
            egui::RawInput {
                events: vec![egui::Event::PointerMoved(egui::pos2(420.0, 300.0))],
                ..Default::default()
            },
            |ui| {
                placement.prepare_canvas_batch(
                    ui.ctx(),
                    &mut canvas,
                    expanded_overlay_rect,
                    screen_rect,
                    SearchPlacementCreationConfig {
                        placement_target_area: 120_000.0,
                        placement_gap: crate::ui::theme::SPACE_2,
                        visible_canvas_rect: screen_rect,
                    },
                );
            },
        );

        assert_eq!(
            canvas
                .provisional_placements_in_selection_order()
                .iter()
                .map(|record| record.asset_id())
                .collect::<Vec<_>>(),
            vec![Some(1)]
        );
        assert!(placement.provisional_batch_active());
        assert!(!placement.needs_initial_provisional_batch());
    }

    #[test]
    fn right_click_cancels_active_provisional_batch_while_primary_click_commits() {
        let ctx = egui::Context::default();
        let mut placement = SearchCanvasPlacement::default();
        let mut canvas = CanvasState::default();
        let screen_rect = test_screen_rect();
        let config = SearchPlacementCreationConfig {
            placement_target_area: 20_000.0,
            placement_gap: 24.0,
            visible_canvas_rect: screen_rect,
        };
        let items = vec![SearchPlacementItem {
            asset_id: 42,
            dimensions: (200, 100),
        }];

        // Right-click cancels an active provisional batch and removes provisional placements.
        placement.start_keyboard(
            items.clone(),
            &mut canvas,
            Some(egui::pos2(500.0, 400.0)),
            screen_rect,
            config,
        );
        assert_eq!(
            canvas
                .provisional_placements_in_selection_order()
                .iter()
                .map(|record| record.asset_id())
                .collect::<Vec<_>>(),
            vec![Some(42)]
        );
        let click_pos = egui::pos2(500.0, 400.0);
        let mut outcome = PlacementOutcome::None;
        let _ = crate::ui::test_frame::run_ui(
            &ctx,
            pointer_press_input(click_pos, egui::PointerButton::Secondary),
            |ui| {
                outcome = placement.handle_pointer_finish(ui.ctx(), &mut canvas);
            },
        );
        assert_eq!(outcome, PlacementOutcome::None);
        let _ = crate::ui::test_frame::run_ui(
            &ctx,
            pointer_release_input(click_pos, egui::PointerButton::Secondary),
            |ui| {
                outcome = placement.handle_pointer_finish(ui.ctx(), &mut canvas);
            },
        );
        assert_eq!(outcome, PlacementOutcome::Cancelled);
        assert!(!placement.is_active());
        assert!(!placement.provisional_batch_active());
        assert!(
            canvas
                .provisional_placements_in_selection_order()
                .is_empty()
        );

        // Paired positive case: unmodified primary click commits the active provisional batch.
        placement.start_keyboard(items, &mut canvas, Some(click_pos), screen_rect, config);
        let provisional_ids = canvas
            .provisional_placements_in_selection_order()
            .into_iter()
            .map(|record| record.state.id)
            .collect::<Vec<_>>();
        assert_eq!(provisional_ids.len(), 1);
        let _ = crate::ui::test_frame::run_ui(
            &ctx,
            pointer_press_input(click_pos, egui::PointerButton::Primary),
            |ui| {
                outcome = placement.handle_pointer_finish(ui.ctx(), &mut canvas);
            },
        );
        assert_eq!(outcome, PlacementOutcome::None);
        let _ = crate::ui::test_frame::run_ui(
            &ctx,
            pointer_release_input(click_pos, egui::PointerButton::Primary),
            |ui| {
                outcome = placement.handle_pointer_finish(ui.ctx(), &mut canvas);
            },
        );
        assert_eq!(
            outcome,
            PlacementOutcome::Commit(SearchDropRequest {
                asset_ids: vec![42],
                provisional_placement_ids: provisional_ids,
            })
        );
        assert!(!placement.is_active());
    }

    #[test]
    fn releasing_drag_inside_overlay_clears_active_state_without_committing() {
        let ctx = egui::Context::default();
        let mut placement = SearchCanvasPlacement::default();
        let mut canvas = CanvasState::default();
        let screen_rect = test_screen_rect();
        let expanded_overlay_rect = Some(egui::Rect::from_min_size(
            egui::pos2(0.0, 0.0),
            egui::vec2(240.0, 240.0),
        ));
        let config = SearchPlacementCreationConfig {
            placement_target_area: 20_000.0,
            placement_gap: 24.0,
            visible_canvas_rect: screen_rect,
        };
        let items = vec![SearchPlacementItem {
            asset_id: 77,
            dimensions: (160, 120),
        }];

        // Dragging and releasing while still inside the overlay clears drag state without
        // committing or leaving provisional placements on canvas.
        placement.start_drag(items.clone());
        let inside_pos = egui::pos2(100.0, 100.0);
        let mut outcome = PlacementOutcome::None;
        let _ = crate::ui::test_frame::run_ui(
            &ctx,
            pointer_press_input(inside_pos, egui::PointerButton::Primary),
            |ui| {
                placement.prepare_canvas_batch(
                    ui.ctx(),
                    &mut canvas,
                    expanded_overlay_rect,
                    screen_rect,
                    config,
                );
                outcome = placement.handle_pointer_finish(ui.ctx(), &mut canvas);
            },
        );
        assert!(placement.is_active());
        assert!(!placement.provisional_batch_active());
        assert_eq!(outcome, PlacementOutcome::None);
        assert!(
            canvas
                .provisional_placements_in_selection_order()
                .is_empty()
        );

        let _ = crate::ui::test_frame::run_ui(
            &ctx,
            pointer_release_input(inside_pos, egui::PointerButton::Primary),
            |ui| {
                placement.prepare_canvas_batch(
                    ui.ctx(),
                    &mut canvas,
                    expanded_overlay_rect,
                    screen_rect,
                    config,
                );
                outcome = placement.handle_pointer_finish(ui.ctx(), &mut canvas);
            },
        );
        assert_eq!(outcome, PlacementOutcome::None);
        assert!(!placement.is_active());
        assert!(!placement.provisional_batch_active());
        assert!(
            canvas
                .provisional_placements_in_selection_order()
                .is_empty()
        );

        // Paired positive case: dragging outside the overlay creates provisional placements and
        // releasing commits them.
        placement.start_drag(items);
        let outside_pos = egui::pos2(500.0, 400.0);
        let _ = crate::ui::test_frame::run_ui(
            &ctx,
            pointer_press_input(outside_pos, egui::PointerButton::Primary),
            |ui| {
                placement.prepare_canvas_batch(
                    ui.ctx(),
                    &mut canvas,
                    expanded_overlay_rect,
                    screen_rect,
                    config,
                );
                outcome = placement.handle_pointer_finish(ui.ctx(), &mut canvas);
            },
        );
        assert!(placement.provisional_batch_active());
        assert_eq!(outcome, PlacementOutcome::None);
        let provisional_ids = canvas
            .provisional_placements_in_selection_order()
            .into_iter()
            .map(|record| record.state.id)
            .collect::<Vec<_>>();
        assert_eq!(provisional_ids.len(), 1);

        let _ = crate::ui::test_frame::run_ui(
            &ctx,
            pointer_release_input(outside_pos, egui::PointerButton::Primary),
            |ui| {
                outcome = placement.handle_pointer_finish(ui.ctx(), &mut canvas);
            },
        );
        assert_eq!(
            outcome,
            PlacementOutcome::Commit(SearchDropRequest {
                asset_ids: vec![77],
                provisional_placement_ids: provisional_ids,
            })
        );
        assert!(!placement.is_active());
    }
}
