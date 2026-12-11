use super::*;

#[test]
fn compact_arrangement_action_uses_dense_compact_layout() {
    let mut canvas = crate::canvas::CanvasState::default();
    let ctx = egui::Context::default();
    let fixture = [
        (1_i64, 300_u32, 520_u32),
        (2, 180, 260),
        (3, 160, 260),
        (4, 150, 220),
        (5, 150, 220),
        (6, 140, 180),
        (7, 140, 180),
    ];
    let gap = 12.0;

    for (index, (id, width, height)) in fixture.iter().enumerate() {
        let asset = Asset {
            id: *id,
            original_path: PathBuf::from(format!("fixture-{id}.png")),
            filename: format!("fixture-{id}.png"),
            mime_type: "image/png".to_owned(),
            width: *width,
            height: *height,
        };
        let placement = Placement::loaded(
            PlacementState::new(
                *id,
                eframe::egui::pos2(index as f32 * 500.0, index as f32 * 120.0),
                1.0,
                0.0,
                index as i32,
                false,
            ),
            asset,
        );
        let rgba = vec![255; (*width as usize) * (*height as usize) * 4];
        canvas.add_prepared_placement_image(
            &ctx,
            PreparedPlacementImage {
                preview_rgba: rgba,
                preview_width: *width,
                preview_height: *height,
                ..loaded_record(placement)
            },
        );
    }

    canvas.select_placements(&fixture.iter().map(|(id, _, _)| *id).collect::<Vec<_>>());
    let mut status = String::new();
    apply_arrangement_action(&mut canvas, ArrangeLayout::Compact, gap, &mut status);

    let bounds = canvas.selected_bounds_world().unwrap();
    let arranged_area = bounds.width() * bounds.height();
    let item_area = fixture
        .iter()
        .map(|(_, width, height)| *width as f32 * *height as f32)
        .sum::<f32>();
    let occupancy = item_area / arranged_area;

    assert!(occupancy > 0.75);
    assert_eq!(status, format!("Compacted {} images", fixture.len()));
}

#[test]
fn delete_selected_annotation_records_undo_history() {
    let ctx = egui::Context::default();
    let root = TempRoot::new("snappyref-delete-annotation-history");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let annotation = library
        .fixture_annotation(
            CanvasAnnotationKind::Textbox,
            egui::pos2(40.0, 60.0),
            egui::pos2(140.0, 100.0),
            "note",
            CanvasTextSize::M,
            CanvasStrokeWidth::M,
            crate::data::CanvasAnnotationColor::Sky,
        )
        .unwrap();
    let mut app = test_app(Some(library.clone()));
    app.canvas.add_annotation(annotation.clone());
    app.canvas.select_content(&[], &[annotation.id]);

    app.delete_selected_items_from_board(test_screen_rect());
    app.flush_persistence();
    assert!(library.load_canvas_annotations().unwrap().is_empty());

    app.undo_document_history(&ctx);
    app.flush_persistence();

    assert_eq!(app.status, "Undid Deleted 1 annotation");
    assert_eq!(
        app.canvas.annotation_for_id(annotation.id),
        Some(annotation.clone())
    );
    assert_eq!(library.load_canvas_annotations().unwrap(), vec![annotation]);
}

#[test]
fn undo_delete_restores_last_placement_to_active_canvas() {
    let ctx = egui::Context::default();
    let root = TempRoot::new("snappyref-undo-delete-last-placement");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let source = library
        .store_rgba_image("source", &[255, 0, 0, 255], 1, 1)
        .unwrap();
    let placement = library
        .fixture_placement(
            library.load_user_session().unwrap().active_board_id,
            crate::data::Placement::loaded(
                crate::data::PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(40.0, 60.0),
                    1.0,
                    0.0,
                    0,
                    false,
                ),
                library
                    .register_original(&source, "image/png", 1, 1, 4, None)
                    .unwrap(),
            ),
        )
        .unwrap();
    let mut app = test_app(Some(library.clone()));
    app.board_editing.persistence = crate::app::DocumentPersistence::queued(library.clone());
    add_loaded_record(&mut app, &ctx, placement.clone());
    app.canvas.select_placements(&[placement.state.id]);

    app.delete_selected_items_from_board(test_screen_rect());
    assert!(app.canvas.placement_for_id(placement.state.id).is_none());

    app.undo_document_history(&ctx);
    app.flush_persistence();

    assert_eq!(app.status, "Undid Deleted 1 image from board");
    assert!(
        app.canvas
            .placement_for_id(placement.state.id)
            .is_some_and(|placement| placement.is_loaded())
    );
    app.flush_persistence();
    assert_eq!(library.load_placements().unwrap().len(), 1);
}

#[test]
fn late_history_content_result_does_not_restore_redone_deletion() {
    let ctx = egui::Context::default();
    let root = TempRoot::new("snappyref-redone-delete-late-load");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let mut app = test_app(Some(library.clone()));
    let mut loaded = persisted_loaded_item(&library, 7, 1);
    loaded.placement = library.fixture_placement(1, loaded.placement).unwrap();
    add_loaded_record(&mut app, &ctx, loaded.placement.clone());
    assert_eq!(
        app.canvas.placement_for_id(7).unwrap().asset_id(),
        loaded.placement.asset_id()
    );
    app.canvas.select_placements(&[7]);
    app.delete_selected_items_from_board(test_screen_rect());
    app.undo_document_history(&ctx);
    assert_eq!(
        app.canvas
            .placement_for_id(7)
            .unwrap()
            .state
            .geometry
            .center,
        egui::Pos2::ZERO
    );
    let reservation = app.placement_creation.reserve_history_placement(1, 7);
    loaded.queue_id = Some(reservation.queue_id);
    app.redo_document_history(&ctx);
    app.accept_preparation_result(
        &ctx,
        crate::image_preparation::ImagePrepResult::Loaded(Box::new(loaded)),
    );
    app.flush_persistence();
    assert!(app.canvas.placement_for_id(7).is_none());
    assert!(library.load_placements().unwrap().is_empty());
    assert_eq!(app.placement_creation.pending_len(), 0);
}

#[test]
fn late_undo_content_failure_is_ignored_after_newer_replay() {
    let ctx = egui::Context::default();
    let mut app = test_app(None);
    let placement_id = 7;
    let undo_placement = test_loaded_item(placement_id, app.active_board_id).placement;
    app.canvas.add_unresolved_placement(undo_placement.clone());
    let reservation = app
        .placement_creation
        .reserve_history_placement(app.active_board_id, placement_id);
    let mut redo_placement = undo_placement;
    redo_placement.require_loaded_asset_mut().id = 202;
    let action = crate::app::HistoryAction::document(
        "Crop image".to_owned(),
        vec![crate::app::HistoryChange {
            before: None,
            after: Some(redo_placement),
        }],
        Vec::new(),
        None,
    );
    let crate::app::HistoryAction::Document(action) = action else {
        panic!("expected document history action");
    };
    let _ = app.board_lifecycle().apply_history_action(
        &ctx,
        &crate::app::HistoryAction::Document(action),
        crate::active_board::history::HistoryDirection::Forward,
    );
    assert_eq!(
        app.canvas
            .placement_for_id(placement_id)
            .unwrap()
            .asset_id(),
        Some(202)
    );
    app.status = "Redid Crop image".to_owned();

    let result = crate::image_preparation::ImagePrepResult::Failed {
        target_board_id: Some(app.active_board_id),
        queue_id: Some(reservation.queue_id),
        placement_id: Some(placement_id),
        context: "fixture-7.png".to_owned(),
        error: "decode failed".to_owned(),
    };
    app.accept_preparation_result(&ctx, result);

    assert_eq!(app.status, "Redid Crop image");
    assert_eq!(
        app.canvas
            .placement_for_id(placement_id)
            .unwrap()
            .asset_id(),
        Some(202)
    );
    assert_eq!(app.placement_creation.pending_len(), 0);
}

#[test]
fn completed_history_content_replay_preserves_history_command_status() {
    let ctx = egui::Context::default();
    let mut app = test_app(None);
    let placement_id = 7;

    for (asset_id, command_status) in [(101, "Undid Crop image"), (202, "Redid Crop image")] {
        let mut loaded = test_loaded_item(placement_id, app.active_board_id);
        loaded.placement.require_loaded_asset_mut().id = asset_id;
        loaded.origin = crate::image_preparation::ImportOrigin::Existing;
        app.canvas
            .add_unresolved_placement(loaded.placement.clone());
        let reservation = app
            .placement_creation
            .reserve_history_placement(app.active_board_id, placement_id);
        loaded.queue_id = Some(reservation.queue_id);
        app.status = command_status.to_owned();

        let result = crate::image_preparation::ImagePrepResult::Loaded(Box::new(loaded));
        app.accept_preparation_result(&ctx, result);

        assert_eq!(app.status, command_status);
        assert_eq!(
            app.canvas
                .placement_for_id(placement_id)
                .unwrap()
                .require_loaded_asset()
                .id,
            asset_id
        );
        assert_eq!(app.placement_creation.pending_len(), 0);

        let mut detail = test_loaded_item(placement_id, app.active_board_id);
        detail.placement.require_loaded_asset_mut().id = asset_id;
        detail.origin = crate::image_preparation::ImportOrigin::Existing;
        detail.queue_id = None;
        app.accept_preparation_result(
            &ctx,
            crate::image_preparation::ImagePrepResult::Loaded(Box::new(detail)),
        );

        assert_eq!(app.status, command_status);
    }
}

#[test]
fn undo_and_redo_defer_storage_until_explicit_flush() {
    let ctx = egui::Context::default();
    let root = TempRoot::new("snappyref-history-deferred-persistence");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let annotation = library
        .fixture_annotation(
            CanvasAnnotationKind::Textbox,
            egui::pos2(40.0, 60.0),
            egui::pos2(140.0, 100.0),
            "note",
            CanvasTextSize::M,
            CanvasStrokeWidth::M,
            crate::data::CanvasAnnotationColor::Sky,
        )
        .unwrap();
    let mut app = test_app(Some(library.clone()));
    app.board_editing.persistence = crate::app::DocumentPersistence::queued(library.clone());
    app.canvas.add_annotation(annotation.clone());
    app.board_editing.history.record_applied(
        app.active_board_id,
        crate::app::HistoryAction::document(
            "Added textbox".to_owned(),
            Vec::new(),
            vec![crate::app::HistoryChange {
                before: None,
                after: Some(annotation.clone()),
            }],
            Some(crate::app::HistoryChange {
                before: Some(Vec::new()),
                after: Some(vec![CanvasStackItem::Annotation(annotation.id)]),
            }),
        ),
    );
    let storage_lock = rusqlite::Connection::open(root.join("library.db")).unwrap();

    storage_lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    app.undo_document_history(&ctx);

    assert_eq!(app.status, "Undid Added textbox");
    assert!(app.canvas.annotation_for_id(annotation.id).is_none());
    let archived_before_flush: i64 = storage_lock
        .query_row(
            "SELECT archived FROM canvas_annotations WHERE id = ?1",
            [annotation.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(archived_before_flush, 0);

    storage_lock.execute_batch("COMMIT").unwrap();
    app.flush_persistence();
    assert!(library.load_canvas_annotations().unwrap().is_empty());

    storage_lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    app.redo_document_history(&ctx);

    assert_eq!(app.status, "Redid Added textbox");
    assert_eq!(
        app.canvas.annotation_for_id(annotation.id),
        Some(annotation.clone())
    );
    let archived_before_flush: i64 = storage_lock
        .query_row(
            "SELECT archived FROM canvas_annotations WHERE id = ?1",
            [annotation.id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(archived_before_flush, 1);

    storage_lock.execute_batch("COMMIT").unwrap();
    app.flush_persistence();
    assert_eq!(library.load_canvas_annotations().unwrap(), vec![annotation]);
}

#[test]
fn crop_can_be_undone_once_and_redone_with_its_asset_intact() {
    let ctx = egui::Context::default();
    let root = TempRoot::new("snappyref-crop-document-history");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let source_path = library
        .store_rgba_image("source", &[255; 2 * 2 * 4], 2, 2)
        .unwrap();
    let loading = library
        .fixture_placement(
            library.load_user_session().unwrap().active_board_id,
            library.new_committed_loading_placement(
                egui::Pos2::ZERO,
                1.0,
                eframe::egui::vec2(2.0, 2.0),
                crate::data::ContentResolutionSource::ExternalPath {
                    path: source_path.to_string_lossy().into_owned(),
                },
                Some("Loading".to_owned()),
            ),
        )
        .unwrap();
    let source = crate::data::Placement::loaded(
        crate::data::PlacementState::new(loading.state.id, egui::Pos2::ZERO, 1.0, 0.0, 0, false),
        library
            .register_original(&source_path, "image/png", 2, 2, 2 * 2 * 4, None)
            .unwrap(),
    );
    let source_asset_id = source.require_loaded_asset().id;
    library
        .upsert_asset_embedding_blob(source_asset_id, "crop-test", &[1.0, 0.0])
        .unwrap();
    assert!(
        library
            .next_embedding_backfill_job_for_model("crop-test", 0)
            .unwrap()
            .is_none()
    );
    let cropped_path = library
        .store_cropped_rgba_image("source-crop", &[0, 255, 0, 255], 1, 1)
        .unwrap();
    let cropped_file_size = fs::metadata(&cropped_path).unwrap().len();
    let mut app = test_app(Some(library.clone()));
    app.board_editing.persistence = crate::app::DocumentPersistence::queued(library.clone());
    app.canvas.add_prepared_placement_image(
        &ctx,
        PreparedPlacementImage {
            target_board_id: app.active_board_id,
            preview_rgba: vec![255; 2 * 2 * 4],
            preview_width: 2,
            preview_height: 2,
            ..loaded_record(source.clone())
        },
    );
    app.canvas
        .warm_cached_pixels_for_item(&library, source.state.id)
        .unwrap();

    app.integrate_cropped_import_result(
        &ctx,
        crate::image_preparation::PreparedCropPreview {
            placement_id: source.state.id,
            stored_path: cropped_path.clone(),
            width: 1,
            height: 1,
            file_size: cropped_file_size,
            preview_rgba: vec![0, 255, 0, 255],
            preview_width: 1,
            preview_height: 1,
            preview_texture: crate::image_preparation::ImagePrepPreviewTexture::Cpu,
            loaded_lod: crate::data::CanvasImageLod::Working,
            crop_offset_local: egui::vec2(0.5, 0.5),
        },
    );
    let cropped_asset_id = app
        .canvas
        .placement_for_id(source.state.id)
        .unwrap()
        .require_loaded_asset()
        .id;
    assert_ne!(cropped_asset_id, source_asset_id);
    app.flush_persistence();
    assert_eq!(
        library
            .next_embedding_backfill_job_for_model("crop-test", 0)
            .unwrap()
            .unwrap()
            .asset_id,
        cropped_asset_id
    );
    let stored_after_crop = &library.load_placements().unwrap()[0];
    assert_eq!(
        stored_after_crop.require_loaded_asset().id,
        cropped_asset_id
    );

    app.undo_document_history(&ctx);
    app.flush_persistence();
    let status_after_undo = app.status.clone();
    assert_eq!(status_after_undo, "Undid Crop image");
    assert_eq!(
        app.canvas
            .placement_for_id(source.state.id)
            .unwrap()
            .require_loaded_asset()
            .id,
        source_asset_id
    );
    assert_eq!(
        app.canvas
            .preview_for_placement_id(source.state.id)
            .unwrap()
            .texture_size,
        egui::vec2(2.0, 2.0)
    );
    app.flush_persistence();
    let stored_after_undo = &library.load_placements().unwrap()[0];
    assert_eq!(stored_after_undo.require_loaded_asset().id, source_asset_id);

    app.undo_document_history(&ctx);
    assert_eq!(app.status, status_after_undo);
    assert_eq!(
        app.canvas
            .placement_for_id(source.state.id)
            .unwrap()
            .require_loaded_asset()
            .id,
        source_asset_id
    );

    app.redo_document_history(&ctx);
    app.flush_persistence();

    assert_eq!(app.status, "Redid Crop image");
    assert_eq!(
        app.canvas
            .placement_for_id(source.state.id)
            .unwrap()
            .require_loaded_asset()
            .id,
        cropped_asset_id
    );
    assert_eq!(
        app.canvas
            .preview_for_placement_id(source.state.id)
            .unwrap()
            .texture_size,
        egui::vec2(1.0, 1.0)
    );
    app.flush_persistence();
    let stored = &library.load_placements().unwrap()[0];
    assert_eq!(stored.require_loaded_asset().id, cropped_asset_id);
    assert_eq!(
        library.load_asset(cropped_asset_id).unwrap().id,
        cropped_asset_id
    );
    assert!(cropped_path.exists());
}

#[test]
fn paste_keeps_stack_order_and_places_group_at_front() {
    use StackContentKind::{Annotation, Placement};
    assert_copy_keeps_stack_order(
        [Placement, Annotation, Placement, Placement],
        paste_selection,
    );
    assert_copy_keeps_stack_order([Placement; 4], paste_selection);
    assert_copy_keeps_stack_order([Annotation; 4], paste_selection);
}

#[test]
fn duplicate_keeps_stack_order_and_places_group_at_front() {
    use StackContentKind::{Annotation, Placement};
    assert_copy_keeps_stack_order([Placement; 4], SnappyRefApp::duplicate_selection_with_gap);
    assert_copy_keeps_stack_order([Annotation; 4], SnappyRefApp::duplicate_selection_with_gap);
    assert_copy_keeps_stack_order(
        [Placement, Annotation, Placement, Annotation],
        SnappyRefApp::duplicate_selection_with_gap,
    );
}

#[test]
fn undo_after_persisted_duplicate_removes_the_created_placement() {
    let ctx = egui::Context::default();
    let root = TempRoot::new("snappyref-duplicate-undo-durable");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let image_path = library
        .store_rgba_image("source", &[255, 0, 0, 255], 1, 1)
        .unwrap();
    let source_item = library
        .fixture_placement(
            library.load_user_session().unwrap().active_board_id,
            crate::data::Placement::loaded(
                crate::data::PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(10.0, 20.0),
                    1.0,
                    0.0,
                    0,
                    false,
                ),
                library
                    .register_original(&image_path, "image/png", 1, 1, 4, None)
                    .unwrap(),
            ),
        )
        .unwrap();
    let mut app = test_app(Some(library.clone()));
    app.board_editing.persistence = crate::app::DocumentPersistence::queued(library.clone());
    app.canvas
        .add_prepared_placement_image(&ctx, loaded_record(source_item.clone()));
    app.canvas
        .set_canvas_stack_order(vec![CanvasStackItem::Placement(source_item.state.id)]);
    app.canvas.select_placements(&[source_item.state.id]);

    app.duplicate_selection_with_gap();
    app.flush_persistence();
    assert_eq!(library.load_placements().unwrap().len(), 2);

    app.undo_document_history(&ctx);
    app.flush_persistence();

    let items = library.load_placements().unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].state.id, source_item.state.id);
    assert_eq!(
        app.canvas
            .committed_placements()
            .iter()
            .map(|placement| placement.state.id)
            .collect::<Vec<_>>(),
        vec![source_item.state.id]
    );
    app.flush_persistence();
    assert_eq!(
        library.load_canvas_stack_order().unwrap(),
        vec![CanvasStackItem::Placement(source_item.state.id)]
    );
}

#[test]
fn qwe_arrange_shortcuts_apply_selected_image_layouts() {
    let ctx = egui::Context::default();
    for (key, expected_status) in [
        (egui::Key::Q, "Compacted 2 images"),
        (egui::Key::W, "Arranged 2 images in a row"),
        (egui::Key::E, "Arranged 2 images in a column"),
    ] {
        let mut app = test_app(None);
        for id in [1_i64, 2] {
            app.canvas
                .add_prepared_placement_image(&ctx, test_loaded_item(id, 1));
        }
        app.canvas
            .add_prepared_placement_image(&ctx, test_loaded_item(3, 1));
        let unselected = app.canvas.placement_for_id(3).unwrap();
        app.canvas.select_placements(&[1, 2]);

        let _ = crate::ui::test_frame::run_ui(
            &ctx,
            egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::default(),
                }],
                ..Default::default()
            },
            |ui| {
                app.handle_selection_shortcuts(
                    ui.ctx(),
                    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 640.0)),
                )
            },
        );

        assert_eq!(app.status, expected_status);
        let centers = [1, 2].map(|id| {
            app.canvas
                .placement_for_id(id)
                .unwrap()
                .state
                .geometry
                .center
        });
        let expected = if key == egui::Key::W {
            [egui::pos2(-0.5, 0.0), egui::pos2(0.5, 0.0)]
        } else {
            [egui::pos2(0.0, -0.5), egui::pos2(0.0, 0.5)]
        };
        assert_eq!(centers, expected);
        assert_eq!(
            app.canvas.placement_for_id(3).unwrap().state.geometry,
            unselected.state.geometry
        );
        assert_eq!(app.canvas.placement_for_id(3).unwrap().asset_id(), Some(3));
    }
}

#[test]
fn arrow_keys_apply_directional_settle_arrange() {
    let ctx = egui::Context::default();
    let mut app = test_app(None);
    app.settings.placement_gap = 20.0;

    for (id, x, y) in [(1_i64, 10.0, 50.0), (2, 170.0, 50.0), (3, 50.0, 160.0)] {
        let mut loaded = test_loaded_item(id, 1);
        loaded.placement.require_loaded_asset_mut().width = 100;
        loaded.placement.require_loaded_asset_mut().height = 40;
        loaded.placement.state.geometry.size = egui::vec2(100.0, 40.0);
        loaded.placement.state.geometry.center.x = x;
        loaded.placement.state.geometry.center.y = y;
        app.canvas.add_prepared_placement_image(&ctx, loaded);
    }
    app.canvas.select_placements(&[1, 2, 3]);

    let _ = crate::ui::test_frame::run_ui(
        &ctx,
        egui::RawInput {
            events: vec![egui::Event::Key {
                key: egui::Key::ArrowRight,
                physical_key: Some(egui::Key::ArrowRight),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| {
            app.handle_selection_shortcuts(
                ui.ctx(),
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 640.0)),
            )
        },
    );

    let first = app.canvas.placement_for_id(1).unwrap();
    let second = app.canvas.placement_for_id(2).unwrap();
    let third = app.canvas.placement_for_id(3).unwrap();
    assert_eq!(second.state.geometry.center.x + 50.0, 220.0);
    assert_eq!(
        first.state.geometry.center.x + 50.0 + app.settings.placement_gap,
        second.state.geometry.center.x - 50.0
    );
    assert_eq!(third.state.geometry.center.x + 50.0, 220.0);
    assert_eq!(app.status, "Settled 2 images right");
}

#[test]
fn always_on_top_shortcut_toggles_workspace_setting() {
    let ctx = egui::Context::default();
    let mut app = test_app(None);

    let output = crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::T,
        ),
        |ui| {
            app.handle_selection_shortcuts(
                ui.ctx(),
                egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 640.0)),
            )
        },
    );

    assert!(app.settings.always_on_top);
    let commands = &output
        .viewport_output
        .get(&egui::ViewportId::ROOT)
        .expect("root viewport output should exist")
        .commands;
    assert!(commands.iter().any(|command| {
        matches!(
            command,
            egui::ViewportCommand::WindowLevel(egui::viewport::WindowLevel::AlwaysOnTop)
        )
    }));
}

#[test]
fn context_menu_enables_actions_for_selection() {
    use crate::app::shortcuts::ContextMenuAction::*;
    let ctx = egui::Context::default();
    let mut app = test_app(None);
    app.canvas
        .add_prepared_placement_image(&ctx, test_loaded_item(1, 1));
    app.canvas
        .add_prepared_placement_image(&ctx, test_loaded_item(2, 1));
    app.canvas
        .add_annotation(test_canvas_annotation(20, egui::pos2(10.0, 10.0)));
    app.canvas
        .add_annotation(crate::data::CanvasAnnotation::new(
            21,
            CanvasAnnotationKind::Textbox,
            egui::pos2(10.0, 60.0),
            egui::pos2(70.0, 90.0),
            "caption".to_owned(),
            CanvasTextSize::M,
            CanvasStrokeWidth::M,
            crate::data::CanvasAnnotationColor::Default,
            false,
        ));
    let selection_actions = [
        Copy,
        Paste,
        Duplicate,
        DeleteFromBoard,
        BringToFront,
        SendToBack,
    ];
    let grouped = |extra: &[crate::app::shortcuts::ContextMenuAction]| {
        let mut actions = vec![
            Copy,
            Paste,
            Duplicate,
            DeleteFromBoard,
            Group,
            AddToGroup,
            BringToFront,
            SendToBack,
        ];
        actions.extend(extra);
        actions
    };

    for (placements, annotations, expected) in [
        (&[][..], &[][..], vec![Paste]),
        (
            &[1][..],
            &[][..],
            grouped(&[SearchUsingImage, RemoveFromLibrary]),
        ),
        (&[1, 2][..], &[][..], grouped(&[RemoveFromLibrary])),
        (&[][..], &[20][..], selection_actions.to_vec()),
        (&[][..], &[21][..], grouped(&[])),
        (&[1][..], &[21][..], grouped(&[RemoveFromLibrary])),
    ] {
        app.canvas.select_content(placements, annotations);
        let enabled = app
            .context_menu_sections()
            .into_iter()
            .flatten()
            .filter(|item| item.enabled)
            .map(|item| item.action)
            .collect::<Vec<_>>();
        assert_eq!(enabled, expected, "{placements:?} {annotations:?}");
    }
}
#[test]
fn context_menu_primary_press_closes_menu_only_outside_it() {
    let menu_rect = egui::Rect::from_min_size(egui::pos2(100.0, 120.0), egui::vec2(190.0, 240.0));
    let should_close = |pointer_pos: egui::Pos2| {
        crate::app::context_menu::context_menu_should_close(
            false,
            false,
            menu_rect,
            Some(pointer_pos),
            true,
            false,
            false,
        )
    };

    assert!(!should_close(menu_rect.center()));
    assert!(should_close(egui::pos2(
        menu_rect.right() + 8.0,
        menu_rect.center().y
    )));
}

#[test]
fn open_context_menu_blocks_canvas_input_behind_menu() {
    let ctx = egui::Context::default();
    let mut app = test_app(None);

    assert_eq!(
        app.canvas_input_policy(&ctx),
        crate::canvas::CanvasInputPolicy::Full
    );

    app.context_menu_pos = Some(egui::pos2(520.0, 260.0));

    assert_eq!(
        app.canvas_input_policy(&ctx),
        crate::canvas::CanvasInputPolicy::Blocked
    );
}

#[test]
fn remove_from_library_context_action_waits_for_confirmation() {
    let ctx = egui::Context::default();
    let root = TempRoot::new("snappyref-context-remove-confirm");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let image_path = library
        .store_rgba_image("source", &[255, 0, 0, 255], 1, 1)
        .unwrap();
    let source_item = library
        .fixture_placement(
            library.load_user_session().unwrap().active_board_id,
            crate::data::Placement::loaded(
                crate::data::PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(10.0, 20.0),
                    1.0,
                    0.0,
                    0,
                    false,
                ),
                library
                    .register_original(&image_path, "image/png", 1, 1, 4, None)
                    .unwrap(),
            ),
        )
        .unwrap();
    let mut app = test_app(Some(library.clone()));
    app.canvas
        .add_prepared_placement_image(&ctx, loaded_record(source_item.clone()));
    app.canvas.select_placements(&[source_item.state.id]);

    app.handle_context_menu_action(
        crate::app::shortcuts::ContextMenuAction::RemoveFromLibrary,
        &ctx,
        egui::Rect::EVERYTHING,
    );

    assert_eq!(
        app.active_modal,
        Some(ActiveModal::RemoveLibraryAssets {
            asset_ids: vec![source_item.require_loaded_asset().id],
        })
    );
    app.flush_persistence();
    assert_eq!(library.load_placements().unwrap().len(), 1);

    app.confirm_active_modal(&ctx);

    assert_eq!(app.active_modal, None);
    app.flush_persistence();
    assert!(library.load_placements().unwrap().is_empty());
    assert!(source_item.require_loaded_asset().original_path.exists());
}

#[test]
fn bring_to_front_context_action_persists_canvas_stack_order() {
    let ctx = egui::Context::default();
    let root = TempRoot::new("snappyref-context-bring-front");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let first_path = library
        .store_rgba_image("first", &[255, 0, 0, 255], 1, 1)
        .unwrap();
    let second_path = library
        .store_rgba_image("second", &[0, 255, 0, 255], 1, 1)
        .unwrap();
    let first = library
        .fixture_placement(
            library.load_user_session().unwrap().active_board_id,
            crate::data::Placement::loaded(
                crate::data::PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(0.0, 0.0),
                    1.0,
                    0.0,
                    0,
                    false,
                ),
                library
                    .register_original(&first_path, "image/png", 1, 1, 4, None)
                    .unwrap(),
            ),
        )
        .unwrap();
    let second = library
        .fixture_placement(
            library.load_user_session().unwrap().active_board_id,
            crate::data::Placement::loaded(
                crate::data::PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(10.0, 0.0),
                    1.0,
                    0.0,
                    0,
                    false,
                ),
                library
                    .register_original(&second_path, "image/png", 1, 1, 4, None)
                    .unwrap(),
            ),
        )
        .unwrap();
    let annotation = library
        .fixture_annotation(
            CanvasAnnotationKind::Textbox,
            egui::pos2(10.0, 12.0),
            egui::pos2(110.0, 72.0),
            "hello",
            CanvasTextSize::default(),
            CanvasStrokeWidth::default(),
            crate::data::CanvasAnnotationColor::default(),
        )
        .unwrap();
    let mut app = test_app(Some(library.clone()));
    app.canvas
        .add_prepared_placement_image(&ctx, test_loaded_item(first.state.id, 1));
    app.canvas
        .add_prepared_placement_image(&ctx, test_loaded_item(second.state.id, 1));
    app.canvas.add_annotation(annotation.clone());
    app.canvas.set_canvas_stack_order(vec![
        crate::data::CanvasStackItem::Placement(first.state.id),
        crate::data::CanvasStackItem::Annotation(annotation.id),
        crate::data::CanvasStackItem::Placement(second.state.id),
    ]);
    app.canvas
        .select_content(&[first.state.id], &[annotation.id]);

    app.handle_context_menu_action(
        crate::app::shortcuts::ContextMenuAction::BringToFront,
        &ctx,
        egui::Rect::EVERYTHING,
    );

    app.flush_persistence();
    assert_eq!(
        library.load_canvas_stack_order().unwrap(),
        vec![
            crate::data::CanvasStackItem::Placement(second.state.id),
            crate::data::CanvasStackItem::Placement(first.state.id),
            crate::data::CanvasStackItem::Annotation(annotation.id),
        ]
    );

    app.handle_context_menu_action(
        crate::app::shortcuts::ContextMenuAction::SendToBack,
        &ctx,
        egui::Rect::EVERYTHING,
    );

    app.flush_persistence();
    assert_eq!(
        library.load_canvas_stack_order().unwrap(),
        vec![
            crate::data::CanvasStackItem::Placement(first.state.id),
            crate::data::CanvasStackItem::Annotation(annotation.id),
            crate::data::CanvasStackItem::Placement(second.state.id),
        ]
    );
}

#[test]
fn create_undo_persists_reassigned_redo_history_with_the_archive() {
    let ctx = egui::Context::default();
    let root = TempRoot::new("snappyref-create-undo-atomic-history");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let original = library.list_boards().unwrap()[0].clone();

    let mut app = test_app(Some(library.clone()));
    app.active_board_id = original.id;
    app.refresh_board_summaries();
    app.board_editing.persistence = crate::app::DocumentPersistence::queued(library.clone());
    app.create_and_switch_board(false);
    app.flush_persistence();
    let created = library
        .list_boards()
        .unwrap()
        .into_iter()
        .find(|board| board.id != original.id)
        .unwrap();
    assert_eq!(app.active_board_id, created.id);

    let trigger_connection = rusqlite::Connection::open(root.join("library.db")).unwrap();
    trigger_connection
        .execute_batch(&format!(
            "CREATE TRIGGER fail_reassigned_history
             BEFORE INSERT ON board_history
             WHEN NEW.board_id = {} AND json_array_length(json_extract(
                 NEW.payload,
                 '$.redo_stack'
             )) > 0
             BEGIN
                 SELECT RAISE(ABORT, 'injected reassigned-history failure');
             END;",
            original.id
        ))
        .unwrap();

    app.undo_document_history(&ctx);
    // Returns once the worker has exhausted its retries against the trigger.
    app.flush_persistence();
    assert!(app.status.contains("injected reassigned-history failure"));
    assert_eq!(
        trigger_connection
            .query_row(
                "SELECT archived FROM boards WHERE id = ?1",
                [created.id],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        0,
        "a failed history write must roll back the Board archive"
    );
    assert!(
        library
            .load_document_history()
            .unwrap()
            .redo(original.id)
            .is_none(),
        "a failed Board archive must leave the prior durable history unchanged"
    );

    trigger_connection
        .execute_batch("DROP TRIGGER fail_reassigned_history")
        .unwrap();
    app.flush_persistence();
    assert_eq!(
        trigger_connection
            .query_row(
                "SELECT archived FROM boards WHERE id = ?1",
                [created.id],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        1
    );
    assert!(
        library
            .load_document_history()
            .unwrap()
            .redo(original.id)
            .is_some(),
        "the retried archive and reassigned Redo entry must commit together"
    );
    drop(app);
}

#[test]
fn update_action_runs_offline_discovery_on_the_next_frame() {
    let mut app = test_app(None);
    let ctx = egui::Context::default();
    let repaint_requests = Arc::new(AtomicUsize::new(0));
    let repaint_requests_for_callback = repaint_requests.clone();
    ctx.set_request_repaint_callback(move |_| {
        repaint_requests_for_callback.fetch_add(1, Ordering::SeqCst);
    });
    let baseline_repaints = repaint_requests.load(Ordering::SeqCst);

    app.handle_update_action_click(&ctx);

    assert!(
        !app.updates.about_view().check_enabled,
        "settings click must queue a manual update check"
    );
    assert!(
        repaint_requests.load(Ordering::SeqCst) > baseline_repaints,
        "manual update check must request a repaint so the queued check runs next frame"
    );
    let mut harness = app_full_harness(app);
    harness.step();
    assert_eq!(
        harness.state().updates.state(),
        &crate::updater::UpdateState::Failed {
            reason: "Release discovery failed".to_owned(),
            version: None,
        }
    );
}

#[test]
fn clicked_multi_select_enter_places_all_selected_library_results() {
    let root = TempRoot::new("snappyref-library-search-click-multi-enter-drop");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let first_path = library
        .store_rgba_image("first", &vec![255; 10 * 10 * 4], 10, 10)
        .unwrap();
    let second_path = library
        .store_rgba_image("second", &vec![180; 20 * 10 * 4], 20, 10)
        .unwrap();
    let first = library
        .fixture_placement(
            library.load_user_session().unwrap().active_board_id,
            crate::data::Placement::loaded(
                crate::data::PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(0.0, 0.0),
                    1.0,
                    0.0,
                    0,
                    false,
                ),
                library
                    .register_original(&first_path, "image/png", 10, 10, 4, None)
                    .unwrap(),
            ),
        )
        .unwrap();
    let second = library
        .fixture_placement(
            library.load_user_session().unwrap().active_board_id,
            crate::data::Placement::loaded(
                crate::data::PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(20.0, 0.0),
                    1.0,
                    0.0,
                    0,
                    false,
                ),
                library
                    .register_original(&second_path, "image/png", 20, 10, 4, None)
                    .unwrap(),
            ),
        )
        .unwrap();
    library.fixture_board_document(library.load_user_session().unwrap().active_board_id, crate::canvas::CanvasDocumentChanges {archived_placement_ids: [first.state.id, second.state.id].to_vec(), stack_order: Some(library.load_board_document(library.load_user_session().unwrap().active_board_id).unwrap().stack_order.into_iter().filter(|item| !matches!(item, crate::data::CanvasStackItem::Placement(id) if [first.state.id, second.state.id].contains(id))).collect()), ..Default::default()})
        .unwrap();
    let empty_board = library.fixture_board("Empty").unwrap();
    library.set_active_board(empty_board.id).unwrap();
    let mut app = test_app(Some(library.clone()));
    app.active_board_id = empty_board.id;
    app.refresh_board_summaries();
    app.search.overlay.open = true;
    app.search.overlay.results = vec![
        SearchResultAssetEntry {
            asset_id: first.require_loaded_asset().id,
            asset_preview_path: None,
            asset_width: 1,
            asset_height: 1,
        },
        SearchResultAssetEntry {
            asset_id: second.require_loaded_asset().id,
            asset_preview_path: None,
            asset_width: 1,
            asset_height: 1,
        },
    ];
    app.search.overlay.result_selection.replace(0);
    let mut harness = app_harness(app, |ctx, app| {
        app.show_search_overlay(ctx, test_screen_rect());
    });

    harness.event_modifiers(
        egui::Event::PointerButton {
            pos: egui::pos2(472.0, 206.0),
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::CTRL,
        },
        egui::Modifiers::CTRL,
    );
    harness.event_modifiers(
        egui::Event::PointerButton {
            pos: egui::pos2(472.0, 206.0),
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::CTRL,
        },
        egui::Modifiers::CTRL,
    );
    harness.step();
    assert_eq!(
        harness
            .state()
            .search
            .overlay
            .result_selection
            .selected()
            .len(),
        2
    );

    harness.key_press(egui::Key::Enter);
    harness.step();
    assert_eq!(
        harness
            .state()
            .canvas
            .provisional_placements_in_selection_order()
            .len(),
        2
    );

    harness.hover_at(egui::pos2(900.0, 600.0));
    harness.drag_at(egui::pos2(900.0, 600.0));
    harness.drop_at(egui::pos2(900.0, 600.0));
    harness.step();

    // The drop commits in memory first; wait for its queued write before reading SQLite.
    harness
        .state_mut()
        .board_editing
        .persistence
        .flush()
        .unwrap();
    let mut asset_ids = library
        .load_placements()
        .unwrap()
        .into_iter()
        .map(|placement| placement.require_loaded_asset().id)
        .collect::<Vec<_>>();
    asset_ids.sort_unstable();
    let mut expected_asset_ids = vec![
        first.require_loaded_asset().id,
        second.require_loaded_asset().id,
    ];
    expected_asset_ids.sort_unstable();
    assert_eq!(asset_ids, expected_asset_ids);
}

#[test]
fn context_menu_bring_to_front_routes_through_rendered_menu_row() {
    let ctx = egui::Context::default();
    let root = TempRoot::new("snappyref-context-menu-bring-front");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let image_path = library
        .store_rgba_image("source", &[255, 0, 0, 255], 1, 1)
        .unwrap();
    let back_item = library
        .fixture_placement(
            library.load_user_session().unwrap().active_board_id,
            crate::data::Placement::loaded(
                crate::data::PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(0.0, 0.0),
                    1.0,
                    0.0,
                    0,
                    false,
                ),
                library
                    .register_original(&image_path, "image/png", 1, 1, 4, None)
                    .unwrap(),
            ),
        )
        .unwrap();
    let selected_item = library
        .fixture_placement(
            library.load_user_session().unwrap().active_board_id,
            library
                .new_placement_from_asset(
                    back_item.require_loaded_asset().id,
                    egui::pos2(10.0, 20.0),
                    1.0,
                    0.0,
                    0,
                )
                .unwrap(),
        )
        .unwrap();
    let front_annotation = library
        .fixture_annotation(
            CanvasAnnotationKind::Line,
            egui::pos2(40.0, 60.0),
            egui::pos2(80.0, 90.0),
            "",
            CanvasTextSize::M,
            CanvasStrokeWidth::M,
            crate::data::CanvasAnnotationColor::Gold,
        )
        .unwrap();
    let mut app = test_app(Some(library.clone()));
    add_loaded_record(&mut app, &ctx, back_item.clone());
    add_loaded_record(&mut app, &ctx, selected_item.clone());
    app.canvas.add_annotation(front_annotation.clone());
    app.canvas.set_canvas_stack_order(vec![
        CanvasStackItem::Placement(back_item.state.id),
        CanvasStackItem::Placement(selected_item.state.id),
        CanvasStackItem::Annotation(front_annotation.id),
    ]);
    app.canvas.select_placements(&[selected_item.state.id]);
    app.context_menu_pos = Some(egui::pos2(300.0, 300.0));
    let mut harness = app_harness(app, |ctx, app| {
        app.show_context_menu(ctx, test_screen_rect(), false);
    });

    harness.get_by_label("Bring to front").click();
    harness.run();

    assert_eq!(
        harness.state().canvas.canvas_stack_order(),
        vec![
            CanvasStackItem::Placement(back_item.state.id),
            CanvasStackItem::Annotation(front_annotation.id),
            CanvasStackItem::Placement(selected_item.state.id),
        ]
    );
    harness.state_mut().flush_persistence();
    assert_eq!(
        library.load_canvas_stack_order().unwrap(),
        harness.state().canvas.canvas_stack_order()
    );
}

#[test]
fn accepted_loading_batch_is_one_history_action_despite_out_of_order_results() {
    let ctx = egui::Context::default();
    let root = TempRoot::new("snappyref-accepted-loading-batch-history");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let mut app = test_app(Some(library.clone()));
    app.board_editing.persistence = crate::app::DocumentPersistence::queued(library.clone());
    app.import_worker = Some(crate::image_preparation::ImagePrepWorker::new(
        library.clone(),
        ctx.clone(),
        None,
    ));
    app.enqueue_import_sources(
        (1..=3)
            .map(|index| {
                crate::image_preparation::ImportSource::Path(
                    root.join(format!("missing-{index}.png")),
                )
            })
            .collect(),
        test_screen_rect(),
        egui::pos2(120.0, 80.0),
    );
    let placement_ids = app.canvas.selected_placement_ids();
    assert_eq!(placement_ids.len(), 3);

    let mut loaded = persisted_loaded_item(&library, placement_ids[2], app.active_board_id);
    loaded.queue_id = Some(3);
    loaded.origin = crate::image_preparation::ImportOrigin::Path;
    let loaded_result = crate::image_preparation::ImagePrepResult::Loaded(Box::new(loaded));
    app.accept_preparation_result(&ctx, loaded_result);

    let failed_result = crate::image_preparation::ImagePrepResult::Failed {
        target_board_id: Some(app.active_board_id),
        queue_id: Some(1),
        placement_id: Some(placement_ids[0]),
        context: "missing-1.png".to_owned(),
        error: "decode failed".to_owned(),
    };
    app.accept_preparation_result(&ctx, failed_result);

    app.undo_document_history(&ctx);
    let undo_status = app.status.clone();
    assert_eq!(undo_status, "Undid Import images");
    assert!(
        placement_ids
            .iter()
            .all(|placement_id| app.canvas.placement_for_id(*placement_id).is_none())
    );

    // Storage already rejects a load for an undone Placement, so the late
    // result never reaches the Library; model it in memory only.
    let mut late_loaded = test_loaded_item(placement_ids[1], app.active_board_id);
    late_loaded.queue_id = Some(2);
    late_loaded.origin = crate::image_preparation::ImportOrigin::Path;
    let late_result = crate::image_preparation::ImagePrepResult::Loaded(Box::new(late_loaded));
    app.accept_preparation_result(&ctx, late_result);
    assert!(
        placement_ids
            .iter()
            .all(|placement_id| app.canvas.placement_for_id(*placement_id).is_none())
    );

    app.undo_document_history(&ctx);
    assert_eq!(app.status, undo_status);
    app.flush_persistence();
    assert!(library.load_placements().unwrap().is_empty());
}

#[test]
fn url_batch_previews_use_balanced_layout_for_approximate_dimensions() {
    let mut app = test_app(None);
    let sources = (0..13)
        .map(|index| {
            crate::image_preparation::ImportSource::Url(format!(
                "https://example.com/image-{index}.png"
            ))
        })
        .collect::<Vec<_>>();

    let intents = sources
        .iter()
        .map(|source| {
            crate::placement::creation::ProvisionalSourceIntent::SourceIntent(
                crate::placement::content_resolution::PlacementCreation::source_intent(source),
            )
        })
        .collect();
    let settings = app.placement_creation_settings();
    let batch = crate::placement::lifecycle::start_provisional_batch(
        &mut app.canvas,
        intents,
        egui::pos2(100.0, 200.0),
        test_screen_rect(),
        settings,
    );
    let previews = batch
        .placement_ids
        .iter()
        .map(|id| {
            app.canvas
                .placement_for_id(*id)
                .unwrap()
                .state
                .geometry
                .center
        })
        .collect::<Vec<_>>();
    assert_eq!(
        previews,
        vec![
            egui::pos2(-260.0, -280.0),
            egui::pos2(100.0, -280.0),
            egui::pos2(460.0, -280.0),
            egui::pos2(-260.0, -40.0),
            egui::pos2(100.0, -40.0),
            egui::pos2(460.0, -40.0),
            egui::pos2(-260.0, 200.0),
            egui::pos2(100.0, 200.0),
            egui::pos2(460.0, 200.0),
            egui::pos2(-260.0, 440.0),
            egui::pos2(100.0, 440.0),
            egui::pos2(460.0, 440.0),
            egui::pos2(-260.0, 680.0),
        ]
    );
}

#[test]
fn rectangle_grouping_has_parity_across_context_menu_shortcuts_and_mcp() {
    use crate::app::shortcuts::ContextMenuAction::{self, *};
    let root = TempRoot::new("snappyref-rect-group-parity");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let ctx = egui::Context::default();
    let mut app = test_app(Some(library.clone()));
    app.board_lifecycle().restore().unwrap();

    let img_path = library
        .store_rgba_image(
            "rect-parity",
            &solid_rgba([120, 80, 40, 255], 40, 40),
            40,
            40,
        )
        .unwrap();
    let asset = library
        .register_original(&img_path, "image/png", 40, 40, 6400, None)
        .unwrap();
    let placement = library
        .fixture_placement(
            app.active_board_id,
            Placement::loaded(
                PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(-120.0, 0.0),
                    1.0,
                    0.0,
                    0,
                    false,
                ),
                asset,
            ),
        )
        .unwrap();
    let img_id = placement.state.id;
    add_loaded_record(&mut app, &ctx, placement);

    let line = library
        .fixture_annotation(
            CanvasAnnotationKind::Line,
            egui::pos2(-40.0, -40.0),
            egui::pos2(40.0, 40.0),
            "",
            CanvasTextSize::M,
            CanvasStrokeWidth::M,
            crate::data::CanvasAnnotationColor::Default,
        )
        .unwrap();
    let line_id = line.id;
    app.canvas.add_annotation(line);

    let rect = library
        .fixture_annotation(
            CanvasAnnotationKind::Rectangle,
            egui::pos2(80.0, -30.0),
            egui::pos2(180.0, 50.0),
            "",
            CanvasTextSize::M,
            CanvasStrokeWidth::M,
            crate::data::CanvasAnnotationColor::Mint,
        )
        .unwrap();
    let rect_id = rect.id;
    app.canvas.add_annotation(rect);
    app.persist_canvas_changes();
    app.flush_persistence();

    let enabled_actions = |app: &SnappyRefApp| {
        app.context_menu_sections()
            .into_iter()
            .flatten()
            .filter(|item| item.enabled)
            .map(|item| item.action)
            .collect::<Vec<_>>()
    };

    // Context menu enables Group & AddToGroup for Rectangle (alone, with Line, with Image),
    // and disables both for Line alone.
    for (placements, annotations, expected) in [
        (
            &[][..],
            &[rect_id][..],
            vec![
                Copy,
                Paste,
                Duplicate,
                DeleteFromBoard,
                Group,
                AddToGroup,
                BringToFront,
                SendToBack,
            ],
        ),
        (
            &[][..],
            &[line_id][..],
            vec![
                Copy,
                Paste,
                Duplicate,
                DeleteFromBoard,
                BringToFront,
                SendToBack,
            ],
        ),
        (
            &[][..],
            &[line_id, rect_id][..],
            vec![
                Copy,
                Paste,
                Duplicate,
                DeleteFromBoard,
                Group,
                AddToGroup,
                BringToFront,
                SendToBack,
            ],
        ),
        (
            &[img_id][..],
            &[rect_id][..],
            vec![
                Copy,
                Paste,
                Duplicate,
                DeleteFromBoard,
                Group,
                AddToGroup,
                BringToFront,
                SendToBack,
                RemoveFromLibrary,
            ],
        ),
    ] {
        app.canvas.select_content(placements, annotations);
        assert_eq!(
            enabled_actions(&app),
            expected,
            "{placements:?} {annotations:?}"
        );
    }

    // Executing ContextMenuAction::Group on a Rectangle creates a Group containing it.
    app.canvas.select_content(&[], &[rect_id]);
    app.handle_context_menu_action(ContextMenuAction::Group, &ctx, test_screen_rect());
    assert_eq!(app.canvas.groups().len(), 1);
    assert_eq!(app.canvas.groups()[0].members, vec![rect_id]);
    app.ungroup_selection();
    assert!(app.canvas.groups().is_empty());

    // Cmd+G on a Rectangle creates a Group containing it; Cmd+G on a Line creates none.
    app.canvas.select_content(&[], &[line_id]);
    crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(egui::Modifiers::COMMAND, egui::Key::G),
        |ui| app.handle_selection_shortcuts(ui.ctx(), test_screen_rect()),
    );
    assert!(app.canvas.groups().is_empty());

    app.canvas.select_content(&[], &[rect_id]);
    crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(egui::Modifiers::COMMAND, egui::Key::G),
        |ui| app.handle_selection_shortcuts(ui.ctx(), test_screen_rect()),
    );
    assert_eq!(app.canvas.groups().len(), 1);
    assert_eq!(app.canvas.groups()[0].members, vec![rect_id]);
    app.ungroup_selection();

    // Plain G opens the group picker for Rectangle and refuses Line with status feedback.
    app.canvas.select_content(&[], &[line_id]);
    crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(egui::Modifiers::NONE, egui::Key::G),
        |ui| app.handle_selection_shortcuts(ui.ctx(), test_screen_rect()),
    );
    assert!(!app.canvas.group_picker_open());
    assert_eq!(
        app.status,
        "Only images, labels, and rectangles can join groups"
    );

    // MCP edit_board group accepts Rectangle and rejects Line.
    let Err(line_err) = app.control_call(
        &ctx,
        "edit_board",
        serde_json::json!({"edits": [{"action": "group", "ids": [line_id]}]}),
    ) else {
        panic!("expected MCP group to reject Line");
    };
    assert!(
        line_err.contains("A group holds images, labels and rectangles"),
        "{line_err}"
    );
    let Ok(crate::app::control::Step::Done(grouped)) = app.control_call(
        &ctx,
        "edit_board",
        serde_json::json!({"edits": [{"action": "group", "ids": [rect_id], "name": "RectGroup"}]}),
    ) else {
        panic!("expected immediate edit_board result");
    };
    assert_eq!(grouped["groups"][0]["name"], "RectGroup");
    assert_eq!(
        grouped["groups"][0]["members"],
        serde_json::json!([rect_id])
    );

    app.canvas.select_content(&[], &[rect_id]);
    crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(egui::Modifiers::NONE, egui::Key::G),
        |ui| app.handle_selection_shortcuts(ui.ctx(), test_screen_rect()),
    );
    assert!(app.canvas.group_picker_open());
}

#[test]
fn right_clicking_unselected_grouped_annotation_selects_its_group_and_enables_ungroup() {
    use crate::app::shortcuts::ContextMenuAction;
    let root = TempRoot::new("snappyref-context-click-grouped-annotation");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let img_path = library
        .store_rgba_image(
            "grouped-ctx",
            &solid_rgba([60, 120, 180, 255], 60, 60),
            60,
            60,
        )
        .unwrap();
    let asset = library
        .register_original(&img_path, "image/png", 60, 60, 14_400, None)
        .unwrap();
    let mut app = test_app(Some(library.clone()));
    app.board_lifecycle().restore().unwrap();

    let p_a = library
        .fixture_placement(
            app.active_board_id,
            Placement::loaded(
                PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(-280.0, 0.0),
                    1.0,
                    0.0,
                    0,
                    false,
                ),
                asset.clone(),
            ),
        )
        .unwrap();
    let p_b = library
        .fixture_placement(
            app.active_board_id,
            Placement::loaded(
                PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(220.0, 0.0),
                    1.0,
                    0.0,
                    1,
                    false,
                ),
                asset,
            ),
        )
        .unwrap();
    let rect_a = library
        .fixture_annotation(
            CanvasAnnotationKind::Rectangle,
            egui::pos2(-210.0, -30.0),
            egui::pos2(-130.0, 30.0),
            "",
            CanvasTextSize::M,
            CanvasStrokeWidth::M,
            crate::data::CanvasAnnotationColor::Gold,
        )
        .unwrap();
    let rect_b = library
        .fixture_annotation(
            CanvasAnnotationKind::Rectangle,
            egui::pos2(290.0, -30.0),
            egui::pos2(370.0, 30.0),
            "",
            CanvasTextSize::M,
            CanvasStrokeWidth::M,
            crate::data::CanvasAnnotationColor::Sky,
        )
        .unwrap();
    let line = library
        .fixture_annotation(
            CanvasAnnotationKind::Line,
            egui::pos2(-40.0, 200.0),
            egui::pos2(40.0, 200.0),
            "",
            CanvasTextSize::M,
            CanvasStrokeWidth::M,
            crate::data::CanvasAnnotationColor::Coral,
        )
        .unwrap();
    let (img_a, img_b, rect_a_id, rect_b_id, line_id) =
        (p_a.state.id, p_b.state.id, rect_a.id, rect_b.id, line.id);

    let mut harness = app_full_harness_with_startup(1.0 / 60.0, move |ctx| {
        add_loaded_record(&mut app, ctx, p_a);
        add_loaded_record(&mut app, ctx, p_b);
        app.canvas.add_annotation(rect_a);
        app.canvas.add_annotation(rect_b);
        app.canvas.add_annotation(line);
        app.canvas.select_content(&[img_a], &[rect_a_id]);
        app.group_selection();
        app.canvas.select_content(&[img_b], &[rect_b_id]);
        app.group_selection();
        app.persist_canvas_changes();
        app
    });
    harness.set_size(egui::vec2(1280.0, 800.0));
    harness.run_steps(4);

    let group_a = harness.state().canvas.group_for_member(rect_a_id).unwrap();
    let group_b = harness.state().canvas.group_for_member(rect_b_id).unwrap();
    assert_ne!(group_a, group_b);

    // Select Group A, then right-click the unselected grouped rectangle in Group B.
    harness.state_mut().canvas.select_group(group_a);
    assert_eq!(harness.state().canvas.selected_group_ids(), vec![group_a]);

    let screen_rect = harness.ctx.viewport_rect();
    let world_to_screen = |canvas: &crate::canvas::CanvasState, world: egui::Pos2| {
        let vp = canvas.viewport_state();
        screen_rect.center()
            + egui::vec2(vp.camera_pan_x, vp.camera_pan_y)
            + world.to_vec2() * vp.camera_zoom
    };
    let rect_b_edge = {
        let canvas = &harness.state().canvas;
        let ann = canvas.annotation_for_id(rect_b_id).unwrap();
        let rect = egui::Rect::from_two_pos(ann.start(), ann.end());
        // Unselected non-solid rectangles hit-test on their border.
        world_to_screen(canvas, egui::pos2(rect.left(), rect.center().y))
    };
    harness.event(egui::Event::PointerMoved(rect_b_edge));
    harness.event(egui::Event::PointerButton {
        pos: rect_b_edge,
        button: egui::PointerButton::Secondary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: rect_b_edge,
        button: egui::PointerButton::Secondary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();

    assert_eq!(harness.state().canvas.selected_group_ids(), vec![group_b]);
    assert_eq!(harness.state().canvas.selected_placement_ids(), vec![img_b]);
    assert_eq!(
        harness.state().canvas.selected_annotation_ids(),
        vec![rect_b_id]
    );
    let ungroup_enabled = harness
        .state()
        .context_menu_sections()
        .into_iter()
        .flatten()
        .find(|item| item.action == ContextMenuAction::Ungroup)
        .unwrap()
        .enabled;
    assert!(ungroup_enabled);

    // Ungrouping via the context menu dissolves Group B while keeping Group A intact.
    let ctx = harness.ctx.clone();
    harness
        .state_mut()
        .handle_context_menu_action(ContextMenuAction::Ungroup, &ctx, screen_rect);
    harness.state_mut().context_menu_pos = None;
    let remaining_groups = harness
        .state()
        .canvas
        .groups()
        .iter()
        .map(|g| g.id)
        .collect::<Vec<_>>();
    assert_eq!(remaining_groups, vec![group_a]);

    // Selecting a loose Line while Group A is selected clears Group A from selection.
    harness.state_mut().canvas.select_group(group_a);
    let line_screen = {
        let canvas = &harness.state().canvas;
        let ann = canvas.annotation_for_id(line_id).unwrap();
        world_to_screen(canvas, ann.start().lerp(ann.end(), 0.5))
    };
    harness.event(egui::Event::PointerMoved(line_screen));
    harness.event(egui::Event::PointerButton {
        pos: line_screen,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    harness.event(egui::Event::PointerButton {
        pos: line_screen,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::NONE,
    });
    harness.step();
    assert_eq!(
        harness.state().canvas.selected_group_ids(),
        Vec::<i64>::new()
    );
    assert_eq!(
        harness.state().canvas.selected_annotation_ids(),
        vec![line_id]
    );
}

#[test]
fn loading_failed_and_mixed_selections_gate_search_pivot_and_library_remove() {
    use crate::app::shortcuts::ContextMenuAction::*;
    let ctx = egui::Context::default();
    let mut app = test_app(None);

    let loaded = test_loaded_item(1, 1);
    let loaded_asset_id = loaded.placement.require_loaded_asset().id;
    app.canvas.add_prepared_placement_image(&ctx, loaded);

    let mut loading_state = PlacementState::new(2, egui::pos2(160.0, 0.0), 1.0, 0.0, 1, false);
    loading_state.geometry.size = egui::vec2(120.0, 90.0);
    let loading = Placement {
        state: loading_state,
        content: crate::data::PlacementContent::Loading {
            source: crate::data::ContentResolutionSource::ExternalPath {
                path: "/tmp/pending-image.png".to_owned(),
            },
            status_message: None,
        },
        lifecycle: crate::data::PlacementLifecycle::Committed,
    };
    app.canvas.add_unresolved_placement(loading);

    let mut failed_state = PlacementState::new(3, egui::pos2(320.0, 0.0), 1.0, 0.0, 2, false);
    failed_state.geometry.size = egui::vec2(120.0, 90.0);
    let failed = Placement {
        state: failed_state,
        content: crate::data::PlacementContent::Failed {
            source: Some(crate::data::ContentResolutionSource::ExternalUrl {
                url: "https://example.com/missing.png".to_owned(),
            }),
            message: "404".to_owned(),
            recoverable: false,
        },
        lifecycle: crate::data::PlacementLifecycle::Committed,
    };
    app.canvas.add_unresolved_placement(failed);

    app.canvas
        .add_annotation(crate::data::CanvasAnnotation::new(
            21,
            CanvasAnnotationKind::Rectangle,
            egui::pos2(10.0, 120.0),
            egui::pos2(90.0, 180.0),
            String::new(),
            CanvasTextSize::M,
            CanvasStrokeWidth::M,
            crate::data::CanvasAnnotationColor::Default,
            false,
        ));

    let enabled_actions = |app: &SnappyRefApp| {
        app.context_menu_sections()
            .into_iter()
            .flatten()
            .filter(|item| item.enabled)
            .map(|item| item.action)
            .collect::<Vec<_>>()
    };

    let base_groupable = vec![
        Copy,
        Paste,
        Duplicate,
        DeleteFromBoard,
        Group,
        AddToGroup,
        BringToFront,
        SendToBack,
    ];

    // Positive case: single loaded image enables SearchUsingImage + RemoveFromLibrary
    // and pivots Cmd+F search on its asset.
    app.canvas.select_content(&[1], &[]);
    let mut expected_loaded = base_groupable.clone();
    expected_loaded.extend([SearchUsingImage, RemoveFromLibrary]);
    assert_eq!(enabled_actions(&app), expected_loaded);
    app.request_selected_assets_library_remove();
    assert_eq!(
        app.active_modal,
        Some(ActiveModal::RemoveLibraryAssets {
            asset_ids: vec![loaded_asset_id],
        })
    );
    app.active_modal = None;
    crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(egui::Modifiers::COMMAND, egui::Key::F),
        |ui| {
            app.search.handle_shortcut(
                ui.ctx(),
                app.library.as_ref(),
                &mut app.canvas,
                &mut app.status,
                app.settings.canvas_image_max_side,
            );
        },
    );
    assert_eq!(
        app.search.overlay.image_pivot.as_ref().map(|p| p.asset_id),
        Some(loaded_asset_id)
    );
    app.search.close_overlay();

    // Loading and failed placements disable both SearchUsingImage and RemoveFromLibrary.
    for placement_id in [2, 3] {
        app.canvas.select_content(&[placement_id], &[]);
        assert_eq!(enabled_actions(&app), base_groupable, "id {placement_id}");
        app.request_selected_assets_library_remove();
        assert_eq!(app.active_modal, None, "id {placement_id}");
    }

    // 1 loaded image + 1 annotation disables SearchUsingImage and leaves Cmd+F without a pivot.
    app.canvas.select_content(&[1], &[21]);
    let mut expected_mixed = base_groupable;
    expected_mixed.push(RemoveFromLibrary);
    assert_eq!(enabled_actions(&app), expected_mixed);
    crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(egui::Modifiers::COMMAND, egui::Key::F),
        |ui| {
            app.search.handle_shortcut(
                ui.ctx(),
                app.library.as_ref(),
                &mut app.canvas,
                &mut app.status,
                app.settings.canvas_image_max_side,
            );
        },
    );
    assert_eq!(app.search.overlay.image_pivot, None);
}

#[test]
fn keyboard_undo_flushes_pending_canvas_edits_before_replaying() {
    let root = TempRoot::new("snappyref-keyboard-undo-flush");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let ctx = egui::Context::default();
    let active_board_id = library.load_user_session().unwrap().active_board_id;

    let img_path = library
        .store_rgba_image(
            "undo-flush",
            &solid_rgba([200, 90, 40, 255], 60, 40),
            60,
            40,
        )
        .unwrap();
    let asset = library
        .register_original(&img_path, "image/png", 60, 40, 9600, None)
        .unwrap();
    let placement = library
        .fixture_placement(
            active_board_id,
            Placement::loaded(
                PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(100.0, 200.0),
                    1.0,
                    0.0,
                    0,
                    false,
                ),
                asset,
            ),
        )
        .unwrap();
    let id = placement.state.id;
    let mut app = test_app(Some(library.clone()));
    app.board_lifecycle().restore().unwrap();
    add_loaded_record(&mut app, &ctx, placement);
    app.persist_canvas_changes();
    app.flush_persistence();

    // Mutate the placement directly on canvas without persisting yet (pending dirty edit).
    let mut moved = app.canvas.placement_for_id(id).unwrap().state.geometry;
    moved.center = egui::pos2(340.0, 260.0);
    app.canvas.set_rect_item_geometry(id, moved);
    assert_eq!(
        app.canvas
            .placement_for_id(id)
            .unwrap()
            .state
            .geometry
            .center,
        egui::pos2(340.0, 260.0)
    );

    // Keyboard Cmd+Z must flush the pending move and undo it back to (100, 200).
    crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(egui::Modifiers::COMMAND, egui::Key::Z),
        |ui| app.handle_history_shortcuts(ui.ctx()),
    );
    assert_eq!(
        app.canvas
            .placement_for_id(id)
            .unwrap()
            .state
            .geometry
            .center,
        egui::pos2(100.0, 200.0)
    );
    assert_eq!(app.status, "Undid Edit board");

    // Keyboard Cmd+Shift+Z redoes back to (340, 260).
    crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
            egui::Key::Z,
        ),
        |ui| app.handle_history_shortcuts(ui.ctx()),
    );
    assert_eq!(
        app.canvas
            .placement_for_id(id)
            .unwrap()
            .state
            .geometry
            .center,
        egui::pos2(340.0, 260.0)
    );
    assert_eq!(app.status, "Redid Edit board");
}

#[test]
fn clipboard_and_alt_modifier_shortcuts_respect_focus_and_modifier_guards() {
    let root = TempRoot::new("snappyref-shortcut-guards");
    let library = Library::initialize(root.to_path_buf()).unwrap();
    let ctx = egui::Context::default();
    let mut app = test_app(Some(library.clone()));
    app.board_lifecycle().restore().unwrap();

    let img_path = library
        .store_rgba_image("guard", &solid_rgba([40, 140, 220, 255], 80, 60), 80, 60)
        .unwrap();
    let asset = library
        .register_original(&img_path, "image/png", 80, 60, 19_200, None)
        .unwrap();
    let p1 = library
        .fixture_placement(
            app.active_board_id,
            Placement::loaded(
                PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(0.0, 0.0),
                    1.0,
                    0.0,
                    0,
                    false,
                ),
                asset.clone(),
            ),
        )
        .unwrap();
    let p2 = library
        .fixture_placement(
            app.active_board_id,
            Placement::loaded(
                PlacementState::new(
                    library.allocate_document_id(),
                    egui::pos2(300.0, 40.0),
                    1.0,
                    0.0,
                    1,
                    false,
                ),
                asset,
            ),
        )
        .unwrap();
    let (id1, id2) = (p1.state.id, p2.state.id);
    add_loaded_record(&mut app, &ctx, p1);
    add_loaded_record(&mut app, &ctx, p2);
    app.persist_canvas_changes();
    app.flush_persistence();

    // Build a valid internal clipboard paste JSON for a label annotation so Event::Paste
    // exercises paste without touching the OS clipboard.
    let paste_json = serde_json::json!({
        "kind": "snappyref-board-items",
        "source_center_x": 0.0,
        "source_center_y": 0.0,
        "items": [],
        "annotations": [{
            "kind": "textbox",
            "start_x": 0.0,
            "start_y": 0.0,
            "end_x": 120.0,
            "end_y": 32.0,
            "text": "pasted note",
            "text_size": "m",
            "stroke_width": "m",
            "color": "default",
            "fill": "none"
        }]
    })
    .to_string();

    let paste_event = || egui::RawInput {
        events: vec![egui::Event::Paste(paste_json.clone())],
        ..Default::default()
    };
    let copy_event = || egui::RawInput {
        events: vec![egui::Event::Copy],
        ..Default::default()
    };

    // Guard 1: search overlay open blocks clipboard copy and paste.
    app.canvas.select_content(&[id1], &[]);
    app.status.clear();
    app.search.overlay.open = true;
    crate::ui::test_frame::run_ui(&ctx, copy_event(), |ui| {
        app.handle_clipboard_copy(ui.ctx());
    });
    assert_eq!(app.status, "");
    crate::ui::test_frame::run_ui(&ctx, paste_event(), |ui| {
        app.handle_clipboard_paste(ui.ctx(), test_screen_rect());
    });
    assert!(app.canvas.annotations().is_empty());
    app.search.close_overlay();

    // Guard 2: focused text edit blocks clipboard copy and paste.
    let mut draft = String::from("editing");
    let field_id = egui::Id::new("guard-text-field");
    crate::ui::test_frame::run_ui(&ctx, Default::default(), |ui| {
        let resp = ui.add(egui::TextEdit::singleline(&mut draft).id(field_id));
        resp.request_focus();
    });
    crate::ui::test_frame::run_ui(&ctx, copy_event(), |ui| {
        ui.add(egui::TextEdit::singleline(&mut draft).id(field_id));
        assert!(ui.ctx().text_edit_focused());
        app.handle_clipboard_copy(ui.ctx());
    });
    assert_eq!(app.status, "");
    crate::ui::test_frame::run_ui(&ctx, paste_event(), |ui| {
        ui.add(egui::TextEdit::singleline(&mut draft).id(field_id));
        assert!(ui.ctx().text_edit_focused());
        app.handle_clipboard_paste(ui.ctx(), test_screen_rect());
    });
    assert!(app.canvas.annotations().is_empty());
    ctx.memory_mut(|m| m.surrender_focus(field_id));

    // Positive case: unfocused paste adds the annotation onto the board,
    // and unfocused copy runs on the selection.
    crate::ui::test_frame::run_ui(&ctx, paste_event(), |ui| {
        assert!(!ui.ctx().text_edit_focused());
        app.handle_clipboard_paste(ui.ctx(), test_screen_rect());
    });
    assert_eq!(
        app.canvas
            .annotations()
            .iter()
            .map(|a| a.text.as_str())
            .collect::<Vec<_>>(),
        vec!["pasted note"]
    );
    let pasted_note_id = app.canvas.annotations()[0].id;
    app.canvas.select_content(&[], &[pasted_note_id]);
    app.status.clear();
    crate::ui::test_frame::run_ui(&ctx, copy_event(), |ui| {
        assert!(!ui.ctx().text_edit_focused());
        app.handle_clipboard_copy(ui.ctx());
    });
    assert_eq!(app.status, "Copied 1 item");

    // Alt+Q must not arrange; plain Q must arrange.
    app.canvas.select_content(&[id1, id2], &[]);
    app.status.clear();
    let before_positions = [id1, id2].map(|id| {
        app.canvas
            .placement_for_id(id)
            .unwrap()
            .state
            .geometry
            .center
    });
    crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(egui::Modifiers::ALT, egui::Key::Q),
        |ui| app.handle_selection_shortcuts(ui.ctx(), test_screen_rect()),
    );
    assert_eq!(
        [id1, id2].map(|id| {
            app.canvas
                .placement_for_id(id)
                .unwrap()
                .state
                .geometry
                .center
        }),
        before_positions
    );
    assert_eq!(app.status, "");

    crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(egui::Modifiers::NONE, egui::Key::Q),
        |ui| app.handle_selection_shortcuts(ui.ctx(), test_screen_rect()),
    );
    assert_eq!(app.status, "Compacted 2 images");
    assert_ne!(
        [id1, id2].map(|id| {
            app.canvas
                .placement_for_id(id)
                .unwrap()
                .state
                .geometry
                .center
        }),
        before_positions
    );

    // Alt+Cmd+D must not duplicate; plain Cmd+D must duplicate.
    let ids_before_dup = app.canvas.all_placement_ids();
    assert_eq!(ids_before_dup, vec![id1, id2]);
    crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(
            egui::Modifiers::COMMAND | egui::Modifiers::ALT,
            egui::Key::D,
        ),
        |ui| app.handle_selection_shortcuts(ui.ctx(), test_screen_rect()),
    );
    assert_eq!(app.canvas.all_placement_ids(), vec![id1, id2]);

    crate::ui::test_frame::run_ui(
        &ctx,
        key_press_input(egui::Modifiers::COMMAND, egui::Key::D),
        |ui| app.handle_selection_shortcuts(ui.ctx(), test_screen_rect()),
    );
    let mut ids_after_dup = app.canvas.all_placement_ids();
    ids_after_dup.sort();
    let mut selected_dups = app.canvas.selected_placement_ids();
    selected_dups.sort();
    assert_eq!(ids_after_dup.len(), 4);
    assert!(ids_after_dup.contains(&id1));
    assert!(ids_after_dup.contains(&id2));
    assert_eq!(selected_dups.len(), 2);
    assert!(selected_dups.iter().all(|id| *id != id1 && *id != id2));
    assert_eq!(app.status, "Duplicated 2 items");
}
