//! The app's one dialog: a compact card that asks a question. The title is
//! the question, a muted line says what the action does, and the actions sit
//! bottom right, a quiet cancel beside one filled action.

use eframe::egui::{self, Align, Align2, FontId, Layout, Sense, UiBuilder, vec2};

use crate::search::semantic::default_semantic_search_asset_descriptor;
use crate::ui::{card, motion, theme};

use super::SnappyRefApp;

const WIDTH: f32 = 320.0;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ActiveModal {
    DeleteBoard { board_id: i64, board_name: String },
    RemoveLibraryAssets { asset_ids: Vec<i64> },
    RemoveSemanticSearch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum VisibleModal<'a> {
    Explicit(&'a ActiveModal),
    EnableSemanticSearch,
}

pub(super) enum DialogAction<'a> {
    /// The gold button. Enter runs it.
    Primary(&'a str),
    /// The red button. Only a click runs it, so a stray Enter never
    /// destroys data.
    Destructive(&'a str),
}

pub(super) struct Dialog<'a> {
    /// Stable across frames while the title changes, like a board's name.
    pub id: &'static str,
    pub title: &'a str,
    pub detail: &'a str,
    pub cancel: &'a str,
    pub action: DialogAction<'a>,
}

pub(super) enum DialogChoice {
    Confirm,
    Cancel,
}

impl Dialog<'_> {
    /// Draws the dialog. Call it only on frames where it is open. Returns
    /// the choice made this frame by click or key: Escape cancels, Enter
    /// confirms a primary action.
    pub(super) fn show(&self, ctx: &egui::Context) -> Option<DialogChoice> {
        let id = egui::Id::new(("dialog", self.id));
        let entrance = motion::entrance_on_appear(ctx, id);
        let frame = card::frame();
        let mut shadow = frame.shadow;
        shadow.color = shadow.color.gamma_multiply(entrance);
        let frame = frame
            .fill(frame.fill.gamma_multiply(entrance))
            .shadow(shadow);
        let clicked = egui::Window::new(self.title)
            .id(id)
            .title_bar(false)
            .collapsible(false)
            .resizable(false)
            .anchor(
                Align2::CENTER_CENTER,
                vec2(0.0, motion::settle_offset(entrance)),
            )
            .frame(frame)
            .show(ctx, |ui| {
                ui.multiply_opacity(entrance);
                ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
                let inner = WIDTH - 2.0 * card::PADDING;
                ui.set_width(inner);
                text(ui, self.title, theme::TYPE_TITLE, theme::TEXT);
                ui.add_space(theme::SPACE_1);
                text(ui, self.detail, theme::TYPE_DETAIL, theme::TEXT_MUTED);
                ui.add_space(theme::SPACE_4);
                let (row, _) =
                    ui.allocate_exact_size(vec2(inner, theme::CONTROL_HEIGHT), Sense::hover());
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(row)
                        .layout(Layout::right_to_left(Align::Center)),
                    |ui| self.actions(ui),
                )
                .inner
            })
            .and_then(|window| window.inner)
            .flatten();
        clicked.or_else(|| {
            ctx.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, egui::Key::Escape) {
                    Some(DialogChoice::Cancel)
                } else if matches!(self.action, DialogAction::Primary(_))
                    && i.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                {
                    Some(DialogChoice::Confirm)
                } else {
                    None
                }
            })
        })
    }

    /// Lays the actions out right to left, so the filled one ends flush right.
    fn actions(&self, ui: &mut egui::Ui) -> Option<DialogChoice> {
        ui.spacing_mut().item_spacing.x = card::ITEM_SPACING.x;
        let confirm = match self.action {
            DialogAction::Primary(label) => card::button(ui, label, 0.0),
            DialogAction::Destructive(label) => card::destructive_button(ui, label, 0.0),
        };
        let cancel = quiet_button(ui, self.cancel);
        if confirm.clicked() {
            Some(DialogChoice::Confirm)
        } else if cancel.clicked() {
            Some(DialogChoice::Cancel)
        } else {
            None
        }
    }
}

fn text(ui: &mut egui::Ui, text: &str, size: f32, color: egui::Color32) {
    ui.add(egui::Label::new(egui::RichText::new(text).size(size).color(color)).wrap());
}

/// Cancel sized like the filled button beside it: control height and type,
/// muted ink that lifts on hover, no fill at rest.
fn quiet_button(ui: &mut egui::Ui, label: &str) -> egui::Response {
    let font = FontId::proportional(theme::TYPE_CONTROL);
    let text_width = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), theme::TEXT)
        .size()
        .x;
    let response = card::cell(
        ui,
        label,
        vec2(text_width + 2.0 * theme::SPACE_3, theme::CONTROL_HEIGHT),
        false,
        true,
        egui::Color32::TRANSPARENT,
    );
    let ink = if response.hovered() {
        theme::TEXT
    } else {
        theme::TEXT_MUTED
    };
    ui.painter().text(
        response.rect.center(),
        Align2::CENTER_CENTER,
        label,
        font,
        ink,
    );
    response
}

impl SnappyRefApp {
    /// The single modal dialog currently visible, if any. An explicit
    /// `active_modal` takes precedence over the derived semantic search
    /// first-launch prompt.
    pub(super) fn visible_modal(&self) -> Option<VisibleModal<'_>> {
        if let Some(modal) = &self.active_modal {
            Some(VisibleModal::Explicit(modal))
        } else if self.should_show_semantic_search_first_launch_prompt() {
            Some(VisibleModal::EnableSemanticSearch)
        } else {
            None
        }
    }

    /// Renders whichever modal [`Self::visible_modal`] selects for this frame.
    pub(super) fn show_active_modal(&mut self, ctx: &egui::Context) {
        let Some(modal) = self.visible_modal() else {
            return;
        };
        match modal {
            VisibleModal::Explicit(modal) => {
                let (id, title, detail, cancel, action) = match modal {
                    ActiveModal::DeleteBoard { board_name, .. } => (
                        "delete-board",
                        format!("Delete \"{board_name}\"?"),
                        "The images stay in your library. Arrows, lines, rectangles, and textboxes on this board are deleted.".to_owned(),
                        "Cancel",
                        DialogAction::Destructive("Delete board"),
                    ),
                    ActiveModal::RemoveLibraryAssets { asset_ids } => {
                        let (title, detail) = match asset_ids.len() {
                            1 => (
                                "Remove 1 image from the library?".to_owned(),
                                "It disappears from every board. The original file on disk stays.",
                            ),
                            count => (
                                format!("Remove {count} images from the library?"),
                                "They disappear from every board. The original files on disk stay.",
                            ),
                        };
                        (
                            "remove-from-library",
                            title,
                            self.ai_request_note(detail),
                            "Cancel",
                            DialogAction::Destructive("Remove"),
                        )
                    }
                    ActiveModal::RemoveSemanticSearch => {
                        let detail = format!(
                            "Deletes the {} MB search model from this computer. Your library and its search index stay.",
                            default_semantic_search_asset_descriptor().megabytes(),
                        );
                        (
                            "remove-semantic-search",
                            "Remove Semantic Search?".to_owned(),
                            self.ai_request_note(&detail),
                            "Cancel",
                            DialogAction::Destructive("Remove"),
                        )
                    }
                };
                let choice = Dialog {
                    id,
                    title: &title,
                    detail: &detail,
                    cancel,
                    action,
                }
                .show(ctx);
                match choice {
                    Some(DialogChoice::Confirm) => self.confirm_active_modal(ctx),
                    Some(DialogChoice::Cancel) => self.cancel_active_modal(),
                    None => {}
                }
            }
            VisibleModal::EnableSemanticSearch => {
                let detail = format!(
                    "Find references by describing them. It needs a one-time {} MB download. You can also turn it on later in Settings or from search with {}.",
                    default_semantic_search_asset_descriptor().megabytes(),
                    crate::ui::shortcut::text(super::shortcuts::SEARCH_IMAGES),
                );
                let choice = Dialog {
                    id: "enable-semantic-search",
                    title: "Enable Semantic Search?",
                    detail: &self.ai_request_note(&detail),
                    cancel: "Not now",
                    action: DialogAction::Primary("Enable"),
                }
                .show(ctx);
                match choice {
                    Some(DialogChoice::Confirm) => {
                        self.enable_semantic_search_from_first_launch_prompt(ctx);
                    }
                    Some(DialogChoice::Cancel) => {
                        self.mark_semantic_search_first_launch_prompt_seen()
                    }
                    None => {}
                }
            }
        }
    }

    pub(super) fn confirm_active_modal(&mut self, ctx: &egui::Context) {
        let Some(modal) = self.active_modal.take() else {
            return;
        };
        match modal {
            ActiveModal::DeleteBoard { board_id, .. } => self.delete_board(ctx, board_id),
            ActiveModal::RemoveLibraryAssets { asset_ids } => {
                self.remove_library_assets(&asset_ids)
            }
            ActiveModal::RemoveSemanticSearch => self
                .search
                .remove_semantic_search_assets_from_settings(&mut self.status),
        }
    }

    pub(super) fn cancel_active_modal(&mut self) {
        self.active_modal = None;
    }
}
