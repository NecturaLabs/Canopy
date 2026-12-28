//! A file's history through renames, rendered from the tab's worker-loaded `file_history`.

use egui::Ui;

use super::{Dialog, DialogWidth, InitialFocus, KitDialog, Outcome, answer, note, working};
use crate::action::Action;
use crate::tab::RepoTab;
use crate::ui::kit::git::ChangeBadge;
use crate::ui::kit::overlay::{Layer, ground};
use crate::ui::kit::row::{ListRow, RowKind};
use crate::ui::theme::{self, palette};
use crate::ui::widgets::absolute_date;
use crate::views::commit_detail::{ROW_GAP, virtual_rows};
use canopy_core::FileHistory;
use egui_phosphor::regular as icon;

/// Space for visible commit rows before the list scrolls.
const LIST_HEIGHT: f32 = 320.0;

pub(super) fn show(ctx: &egui::Context, dialog: &Dialog, tab: Option<&RepoTab>) -> Outcome {
    let Dialog::FileHistory { path, from, .. } = dialog else {
        return Outcome::Close;
    };
    let p = palette(ctx);
    let mut chosen = None;
    let result = KitDialog::new(super::salt(dialog))
        .title("File history")
        .icon(icon::CLOCK_COUNTER_CLOCKWISE)
        .description(path)
        .width(DialogWidth::Wide)
        .initial_focus(InitialFocus::Cancel)
        .body(|ui| match tab.and_then(|t| t.file_history.as_ref()) {
            None => working(ui, "Reading the file's history…"),
            Some(Err(error)) => note(ui, error, p.danger),
            Some(Ok(history)) if history.entries.is_empty() => {
                note(ui, "No commit has changed this file.", p.text_dim);
            }
            Some(Ok(history)) => chosen = list(ui, history, *from),
        })
        .footer(|f| {
            f.cancel().cancel_label("Close");
        })
        .show(ctx);
    if let Some(entry) = chosen {
        return Outcome::Run(vec![Action::ShowFileVersion(entry)]);
    }
    answer(result, || Outcome::Close)
}

/// The commits, newest first; the one clicked.
fn list(
    ui: &mut Ui,
    history: &FileHistory,
    from: Option<canopy_core::Oid>,
) -> Option<canopy_core::FileHistoryEntry> {
    let p = palette(ui.ctx());
    note(
        ui,
        if history.renames_followed {
            "The commits that changed this file, through its renames. Choose one to see what it changed."
        } else {
            "The commits that changed this file under its present name. Choose one to see what it changed. This partial clone has not downloaded what it takes to follow renames."
        },
        p.text_dim,
    );
    if let Some(from) = from {
        note(
            ui,
            format!(
                "Up to {}, the commit you came from. Newer ones are not listed.",
                canopy_core::short_id(from)
            ),
            p.text_dim,
        );
    }
    if history.truncated {
        note(
            ui,
            format!("Only the newest {} are listed.", history.entries.len()),
            p.text_dim,
        );
    }
    let ground = ground(ui.ctx(), Layer::Dialog);
    let mut chosen = None;
    egui::ScrollArea::vertical()
        .id_salt("file-history")
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            virtual_rows(
                ui,
                history.entries.len(),
                RowKind::File.height(),
                |ui, i| {
                    let entry = &history.entries[i];
                    let detail = format!("{} · {}", entry.author, absolute_date(entry.time));
                    let tip = match &entry.old_path {
                        Some(old) => format!("{} (renamed from {old})", entry.path),
                        None => entry.path.clone(),
                    };
                    let row = ListRow::new(("file-history", entry.oid))
                        .kind(RowKind::File)
                        // What the commit did to the file, as a letter in the lists' column.
                        .indent(ChangeBadge::width() + ROW_GAP)
                        .label(&entry.summary)
                        .detail(detail)
                        .whole_detail()
                        .trailing(canopy_core::short_id(entry.oid))
                        .tooltip(tip)
                        .ground(ground)
                        .show_with(ui, |rc, painter| {
                            let (left, cy) = (rc.content.left(), rc.rect.center().y);
                            if let Some(kind) = entry.kind {
                                ChangeBadge::new(kind).paint(painter, left, cy);
                            } else {
                                // A merge: git lists no change to the file for it.
                                let font = egui::FontId::proportional(theme::metrics().icon_sm);
                                let g = painter.layout_no_wrap(
                                    icon::GIT_MERGE.to_owned(),
                                    font,
                                    p.text_faint,
                                );
                                let at = egui::pos2(left, cy - g.size().y / 2.0);
                                painter.galley(at, g, p.text_faint);
                            }
                        });
                    if row.clicked() {
                        chosen = Some(entry.clone());
                    }
                },
            );
        });
    chosen
}
