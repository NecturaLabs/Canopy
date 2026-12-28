//! The reflog: where `HEAD` or a local branch has pointed, from the tab's worker-loaded `reflog`,
//! with the ways back to a commit it lists.

use std::path::PathBuf;

use egui::text::{LayoutJob, TextFormat};
use egui::{FontFamily, FontId, Ui, pos2};
use egui_phosphor::regular as icon;

use super::{Dialog, DialogWidth, InitialFocus, KitDialog, Outcome, answer, note, working};
use crate::action::Action;
use crate::tab::RepoTab;
use crate::ui::kit::menu;
use crate::ui::kit::overlay::{Layer, TooltipExt, ground};
use crate::ui::kit::row::{ListRow, Roving, RowKind};
use crate::ui::kit::select::Select;
use crate::ui::theme::{self, palette};
use crate::ui::widgets::{full_date, relative_time};
use crate::views::commit_detail::virtual_rows;
use crate::views::history;
use canopy_core::{HeadInfo, Reflog, ReflogEntry, short_id};

/// Space for visible entries before the list scrolls.
const LIST_HEIGHT: f32 = 360.0;
/// Two lines of text, in the height of a one-line row.
const ROW_LINES: f32 = 1.6;
/// Between the two lines, and between the columns of one.
const LINE_GAP: f32 = 2.0;
const COLUMN_GAP: f32 = 12.0;

/// The repository whose reflog is shown, and the branch it belongs to (`HEAD` when `None`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReflogForm {
    pub repo: PathBuf,
    pub branch: Option<String>,
}

pub(super) fn show(ctx: &egui::Context, dialog: &Dialog, tab: Option<&RepoTab>) -> Outcome {
    let Dialog::Reflog(form) = dialog else {
        return Outcome::Close;
    };
    let p = palette(ctx);
    let head = tab
        .and_then(|t| t.snap.as_ref())
        .map(|s| s.head.clone())
        .unwrap_or_default();
    let mut actions = Vec::new();
    let mut other = None;
    let result = KitDialog::new(super::salt(dialog))
        .title("Reflog")
        .description("Where HEAD and each branch have pointed in this repository, newest first.")
        .width(DialogWidth::Wide)
        .initial_focus(InitialFocus::Cancel)
        .body(|ui| {
            other = pick(ui, form, tab);
            match tab.and_then(|t| t.reflog.as_ref()) {
                None => working(ui, "Reading the reflog…"),
                Some(Err(error)) => note(ui, error, p.danger),
                Some(Ok(reflog)) if reflog.entries.is_empty() => {
                    note(ui, empty(reflog, form.branch.as_deref()), p.text_dim);
                }
                Some(Ok(reflog)) => list(ui, reflog, form, &head, &mut actions),
            }
        })
        .footer(|f| {
            f.cancel().cancel_label("Close");
        })
        .show(ctx);
    if let Some(other) = other {
        return Outcome::RunKeep(vec![other]);
    }
    if !actions.is_empty() {
        return Outcome::Run(actions);
    }
    answer(result, || Outcome::Close)
}

/// The choice of `HEAD` or a branch; the request for another one than is shown.
fn pick(ui: &mut Ui, form: &ReflogForm, tab: Option<&RepoTab>) -> Option<Action> {
    let snap = tab.and_then(|t| t.snap.as_ref());
    let names: Vec<&str> = snap.map_or_else(Vec::new, |s| {
        s.branches.iter().map(|b| b.name.as_str()).collect()
    });
    let options: Vec<(Option<&str>, &str)> = std::iter::once((None, "HEAD (this working folder)"))
        .chain(names.iter().map(|name| (Some(*name), *name)))
        .collect();
    let mut chosen = form.branch.as_deref();
    let changed = Select::new(&mut chosen, &options)
        .label("Reflog of")
        .id_salt("reflog-of")
        .show(ui)
        .changed();
    ui.add_space(theme::XS);
    (changed && chosen != form.branch.as_deref()).then(|| Action::Reflog(chosen.map(str::to_owned)))
}

/// Why there is nothing to list.
fn empty(reflog: &Reflog, branch: Option<&str>) -> String {
    if reflog.off {
        "No reflog entries. core.logAllRefUpdates is off in this repository's Git configuration, \
         so Git does not record them."
            .to_owned()
    } else {
        let name = branch.unwrap_or("HEAD");
        format!(
            "No reflog entries. Git records one each time {name} moves in this repository, \
             starting with its first commit."
        )
    }
}

fn list(
    ui: &mut Ui,
    reflog: &Reflog,
    form: &ReflogForm,
    head: &HeadInfo,
    actions: &mut Vec<Action>,
) {
    let p = palette(ui.ctx());
    note(
        ui,
        "Choose an entry to see its commit; its menu can bring it back. Changes that were never \
         committed are not listed.",
        p.text_dim,
    );
    if reflog.truncated {
        note(
            ui,
            format!(
                "Showing the newest {} entries.",
                crate::number_format::count(ui, reflog.entries.len())
            ),
            p.warning,
        );
    }
    let now = jiff::Timestamp::now().as_second();
    let ground = ground(ui.ctx(), Layer::Dialog);
    let height = (RowKind::File.height() * ROW_LINES).round();
    let rows = Roving::new(
        ui.ctx(),
        ("reflog", &form.repo, &form.branch),
        reflog.entries.len(),
        None,
    );
    egui::ScrollArea::vertical()
        .id_salt(("reflog", &form.branch))
        .max_height(LIST_HEIGHT)
        .show(ui, |ui| {
            virtual_rows(ui, reflog.entries.len(), height, |ui, i| {
                let entry = &reflog.entries[i];
                let gone = entry.summary.is_none();
                let when = relative_time(entry.time, now);
                let row = ListRow::new(("reflog", &entry.selector))
                    .kind(RowKind::File)
                    .height(height)
                    .roving(rows, i)
                    .accessible_name(spoken(entry, &when))
                    .ground(ground)
                    .show_with(ui, |rc, painter| {
                        paint(rc, painter, entry, &when);
                    });
                let row = row
                    .kit_tooltip(subject(entry))
                    .detail(format!("{}\n{}", said(entry), full_date(entry.time, 0)))
                    .at_pointer()
                    .show();
                if row.clicked() && !gone {
                    actions.push(Action::ShowReflogCommit(entry.oid));
                }
                menu::context(&row, |m| {
                    if gone {
                        m.heading("This commit is no longer in the repository");
                    } else {
                        history::checkout_items(m, entry.oid, false, actions);
                        m.separator();
                        history::reset_menu(m, head, entry.oid, actions);
                        m.separator();
                    }
                    if m.item(icon::COPY, "Copy commit ID").show(m.ui).clicked() {
                        actions.push(Action::Copy(entry.oid.to_string()));
                    }
                });
            });
        });
}

/// The commit's subject over what git recorded, with the ID and the age at the right.
fn paint(
    rc: &crate::ui::kit::row::RowCtx,
    painter: &egui::Painter,
    entry: &ReflogEntry,
    when: &str,
) {
    let m = theme::metrics();
    let p = palette(painter.ctx());
    let mono = |size| FontId::new(size, FontFamily::Monospace);
    let small = FontId::proportional(m.small_size);
    let id = painter.layout_no_wrap(short_id(entry.oid), mono(m.sha_size), rc.accent);
    let age = painter.layout_no_wrap(when.to_owned(), small.clone(), rc.dim);
    let right = rc.content.right() - id.size().x.max(age.size().x) - COLUMN_GAP;
    let width = (right - rc.content.left()).max(0.0);
    let cut = |mut job: LayoutJob| {
        job.wrap.max_width = width;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        nectura_ui::text::layout_tidy(painter, job)
    };
    let title = cut(LayoutJob::simple_singleline(
        subject(entry).to_owned(),
        FontId::new(m.body_size, theme::medium()),
        if entry.summary.is_some() {
            rc.text
        } else {
            rc.dim
        },
    ));
    // One line of text, so the two fonts share a baseline.
    let mut below = LayoutJob::default();
    below.append(
        &entry.selector,
        0.0,
        TextFormat::simple(mono(m.small_size), rc.dim),
    );
    below.append(&said(entry), COLUMN_GAP, TextFormat::simple(small, rc.dim));
    let detail = cut(below);
    let text = title.size().y + LINE_GAP + detail.size().y;
    let top = rc.rect.center().y - text / 2.0;
    let second = top + title.size().y + LINE_GAP + detail.size().y / 2.0;
    let first = top + title.size().y / 2.0;
    let ends = [id.size().x, age.size().x].map(|width| rc.content.right() - width);
    for (galley, x, center) in [
        (title, rc.content.left(), first),
        (id, ends[0], first),
        (detail, rc.content.left(), second),
        (age, ends[1], second),
    ] {
        let at = pos2(x, center - galley.size().y / 2.0);
        painter.galley(at, galley, p.text);
    }
}

fn subject(entry: &ReflogEntry) -> &str {
    entry
        .summary
        .as_deref()
        .unwrap_or("This commit is no longer in the repository")
}

/// What git recorded, without the commit's subject over again.
fn said(entry: &ReflogEntry) -> String {
    if entry.message.is_empty() || entry.summary.as_deref() == Some(entry.message.as_str()) {
        entry.action.clone()
    } else {
        format!("{}: {}", entry.action, entry.message)
    }
}

fn spoken(entry: &ReflogEntry, when: &str) -> String {
    format!(
        "{}, {}, commit {}, {}, {when}",
        entry.selector,
        said(entry),
        short_id(entry.oid),
        subject(entry)
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use canopy_core::{Oid, RepoSnapshot};

    use super::*;
    use crate::ui::kit::testkit;

    fn oid(digit: char) -> Oid {
        Oid::from_str(&digit.to_string().repeat(40)).expect("an oid")
    }

    fn entry(position: usize, digit: char, summary: Option<&str>) -> ReflogEntry {
        ReflogEntry {
            selector: format!("HEAD@{{{position}}}"),
            oid: oid(digit),
            summary: summary.map(str::to_owned),
            action: "reset".into(),
            message: "moving to HEAD~1".into(),
            time: 1_700_000_000,
        }
    }

    fn tab_with(reflog: Option<Result<Reflog, String>>) -> RepoTab {
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        tab.snap = Some(Arc::new(RepoSnapshot::default()));
        tab.reflog = reflog.map(|result| result.map(Arc::new));
        tab
    }

    fn dialog() -> Dialog {
        Dialog::Reflog(ReflogForm {
            repo: "fixture".into(),
            branch: None,
        })
    }

    /// What the dialog says, in one string, and its rows' names with where they are.
    fn said(ctx: &egui::Context, tab: &RepoTab) -> (String, Vec<testkit::Spoken>) {
        let nodes = testkit::spoken(ctx, |ui| {
            let _ = show(ui.ctx(), &dialog(), Some(tab));
        });
        // A text label's words are its value.
        let all: Vec<&str> = nodes
            .iter()
            .flat_map(|n| [n.label.as_deref(), n.value.as_deref()])
            .flatten()
            .collect();
        (all.join("\n"), nodes)
    }

    /// Loading, empty, switched off and unreadable each say what they are.
    #[test]
    fn every_state_says_what_it_is() {
        let off = Reflog {
            off: true,
            ..Reflog::default()
        };
        for (reflog, words) in [
            (None, "Reading the reflog…"),
            (
                Some(Ok(Reflog::default())),
                "Git records one each time HEAD moves",
            ),
            (Some(Ok(off)), "core.logAllRefUpdates is off"),
            (
                Some(Err("Could not read logs/HEAD: denied".into())),
                "Could not read logs/HEAD: denied",
            ),
        ] {
            let (text, _) = said(&testkit::ctx(), &tab_with(reflog));
            assert!(text.contains(words), "{words}: {text}");
        }
    }

    /// A click on an entry opens its commit; one whose commit is gone opens nothing.
    #[test]
    fn choosing_an_entry_shows_its_commit() {
        let ctx = testkit::ctx();
        let tab = tab_with(Some(Ok(Reflog {
            entries: vec![entry(0, 'a', Some("feat: kept")), entry(1, 'b', None)],
            ..Reflog::default()
        })));
        let (text, nodes) = said(&ctx, &tab);
        assert!(
            text.contains("HEAD@{0}, reset: moving to HEAD~1, commit aaaaaaa, feat: kept"),
            "{text}"
        );
        let click = |start: &str| {
            let row = nodes
                .iter()
                .find(|n| n.label.as_deref().is_some_and(|l| l.starts_with(start)))
                .and_then(|n| n.bounds)
                .expect("a row");
            let mut ran = Vec::new();
            testkit::click(&ctx, row.center(), |ui| {
                if let Outcome::Run(actions) = show(ui.ctx(), &dialog(), Some(&tab)) {
                    ran.extend(actions);
                }
            });
            ran
        };
        assert!(click("HEAD@{1}").is_empty());
        assert!(
            matches!(click("HEAD@{0}").as_slice(), [Action::ShowReflogCommit(at)] if *at == oid('a'))
        );
    }
}
