//! The Sessions page: past listening sessions, each able to be played again
//! or deleted.

use egui::{Align, Align2, Layout, Rect, Sense, UiBuilder, pos2, vec2};
use std::time::Duration;

use crate::app::App;
use crate::i18n::gettext;
use crate::model::{Action, Dialog};
use crate::theme::{self, Icon};
use crate::util;

use super::widgets;

const ROW_HEIGHT: f32 = 64.0;
const COVER: f32 = 40.0;

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let palette = app.palette;
    let locale = app.locale;
    ui.add_space(8.0);
    theme::text(
        ui,
        gettext(locale, "Sessions").as_ref(),
        theme::bold(28.0),
        palette.text,
    );
    ui.add_space(4.0);
    theme::text(
        ui,
        gettext(locale, "Restore a session from where it left off.").as_ref(),
        theme::regular(13.0),
        palette.secondary,
    );
    ui.add_space(8.0);
    if !app.listening_history.is_empty() {
        if theme::soft_button(
            ui,
            &palette,
            Some(Icon::Trash),
            &gettext(locale, "Delete all sessions"),
            false,
        )
        .clicked()
        {
            app.actions
                .push(Action::ShowDialog(Dialog::ConfirmDeleteSessions));
        }
        ui.add_space(10.0);
    }
    ui.add_space(14.0);
    if app.listening_history.is_empty() {
        widgets::empty_state(
            ui,
            &palette,
            Icon::Clock,
            &gettext(locale, "No sessions yet"),
            &gettext(locale, "Tracks you play appear here."),
        );
        return;
    }
    let count = app.listening_history.entries().len();
    widgets::virtual_rows(ui, count, ROW_HEIGHT, |ui, index| {
        row(app, ui, index);
    });
}

fn row(app: &mut App, ui: &mut egui::Ui, index: usize) {
    let Some(entry) = app.listening_history.entries().get(index).cloned() else {
        return;
    };
    let palette = app.palette;
    let locale = app.locale;
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::click());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let hovered = response.hovered();
    if hovered {
        ui.painter().rect_filled(rect, 8, palette.surface_hover);
    }
    let cover = Rect::from_center_size(
        pos2(rect.left() + 8.0 + COVER / 2.0, rect.center().y),
        vec2(COVER, COVER),
    );
    widgets::paint_cover(
        ui,
        &palette,
        entry.art_url.as_deref(),
        cover,
        4.0,
        Icon::Music,
        Some(app.backend.art()),
    );
    let now = jiff::Timestamp::now();
    let time = util::format_relative_date(locale, &entry.timestamp, now);
    let time_width = ui
        .painter()
        .layout_no_wrap(time.clone(), theme::regular(12.0), palette.secondary)
        .size()
        .x;
    let time_right = rect.right() - 68.0;
    let text_rect = Rect::from_min_max(
        pos2(cover.right() + 12.0, rect.top() + 11.0),
        pos2(
            (time_right - time_width - 8.0).max(cover.right() + 12.0),
            rect.bottom() - 11.0,
        ),
    );
    if text_rect.width() > 0.0 {
        let mut text = ui.new_child(
            UiBuilder::new()
                .max_rect(text_rect)
                .layout(Layout::top_down(Align::Min)),
        );
        text.set_clip_rect(text_rect);
        text.spacing_mut().item_spacing.y = 2.0;
        let title = entry
            .context_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .unwrap_or(&entry.track_name);
        theme::text(&mut text, title, theme::medium(14.0), palette.text);
        let subtitle = subtitle(app, &entry);
        theme::text(
            &mut text,
            subtitle.as_str(),
            theme::regular(12.0),
            palette.secondary,
        );
    }
    ui.painter().text(
        pos2(time_right, rect.center().y),
        Align2::RIGHT_CENTER,
        time,
        theme::regular(12.0),
        palette.secondary,
    );
    let play = Rect::from_center_size(pos2(rect.right() - 20.0, rect.center().y), vec2(16.0, 16.0));
    theme::paint_icon(
        ui,
        Icon::PlayFilled,
        play,
        16.0,
        if hovered { palette.text } else { palette.dim },
    );
    let delete_rect =
        Rect::from_center_size(pos2(rect.right() - 46.0, rect.center().y), vec2(22.0, 22.0));
    let delete = ui.interact(
        delete_rect,
        ui.scope_id().with(("delete-session", index)),
        Sense::click(),
    );
    theme::paint_icon(
        ui,
        Icon::Trash,
        Rect::from_center_size(delete_rect.center(), vec2(15.0, 15.0)),
        15.0,
        if delete.hovered() || delete.has_focus() {
            palette.text
        } else {
            palette.dim
        },
    );
    let delete = delete.on_hover_text(gettext(locale, "Delete session"));
    let delete_label = gettext(locale, "Delete session");
    delete.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &delete_label)
    });
    theme::focus_ring(ui, &delete);
    if delete.clicked() {
        app.actions.push(Action::DeleteSession { index });
    }
    if util::is_relative_date(&entry.timestamp, now) {
        ui.ctx().request_repaint_after(Duration::from_secs(1));
    }
    let response = response.on_hover_text(gettext(locale, "Restore session"));
    let label = entry
        .context_name
        .as_deref()
        .filter(|name| !name.is_empty())
        .map_or_else(
            || entry.track_name.clone(),
            |context| format!("{context}: {}", entry.track_name),
        );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
    theme::focus_ring(ui, &response);
    if response.clicked() && !delete.clicked() {
        app.actions.push(Action::RestoreSession { index });
    }
}

fn subtitle(app: &App, entry: &crate::listening_history::Entry) -> String {
    let locale = app.locale;
    let mut parts = Vec::new();
    if entry.context_name.is_some() {
        if !entry.track_name.is_empty() {
            parts.push(entry.track_name.clone());
        }
        if !entry.artists.is_empty() {
            parts.push(entry.artists.join(", "));
        }
    } else {
        if !entry.artists.is_empty() {
            parts.push(entry.artists.join(", "));
        }
        if let Some(album) = &entry.album {
            parts.push(album.clone());
        }
    }
    if !entry.is_this_device
        && let Some(device) = &entry.device_name
    {
        // Translators: {device} is the name of another Spotify device.
        parts.push(gettext(locale, "On {device}").replace("{device}", device));
    }
    parts.join(" • ")
}
