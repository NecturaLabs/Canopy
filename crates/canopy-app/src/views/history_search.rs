//! The search over the commit list: its bar, the result it selects, what it gives back when it is
//! cleared, and the one state that stands in for the table and the details when nothing matches.

use egui::{RichText, Ui};
use egui_phosphor::regular as icon;

use canopy_core::Oid;

use crate::action::Action;
use crate::keymap::Command;
use crate::number_format;
use crate::tab::{FileSelection, RepoTab};
use crate::ui::art;
use crate::ui::kit::field::SearchField;
use crate::ui::kit::progress::Spinner;
use crate::ui::kit::row::RowKind;
use crate::ui::kit::surface::{EmptyAction, EmptyState};
use crate::ui::kit::{Button, Size};
use crate::ui::theme::{self, palette};

/// The id `RepoTab::filter_history` focuses; the filter field takes focus from it.
pub(super) const FILTER_ID: &str = "history-filter";
/// The widest and narrowest the field gets.
const FIELD_MAX: f32 = 340.0;
const FIELD_MIN: f32 = 120.0;
/// The room the close button and the gap before it take.
const CLOSE_ROOM: f32 = 110.0;
/// How much of the words is repeated when nothing matches them.
const QUERY_SHOWN: usize = 40;

/// What a search took the place of, given back when it is cleared, and what it selected itself.
#[derive(Debug, Clone)]
pub struct HistorySearch {
    /// The words the selection was last moved for.
    query: String,
    selected: Option<Oid>,
    file: Option<FileSelection>,
    /// The list's first visible commit and how far it was scrolled past, so the place survives
    /// commits arriving above it during the search.
    top: Option<(Oid, f32)>,
    offset: f32,
    /// The result the search selected. Any other selection is the user's own.
    first: Option<Oid>,
    /// The words matched no loaded commit when they were last looked for.
    nothing: bool,
    /// The user chose the selected result: clicked it, or opened its details or a file of it.
    picked: bool,
}

impl HistorySearch {
    fn begin(ctx: &egui::Context, tab: &RepoTab) -> Self {
        let offset = egui::scroll_area::State::load(ctx, super::history::scroll_id(&tab.path))
            .map_or(0.0, |state| state.offset.y);
        let row_h = RowKind::History.height();
        let row = crate::ui::saturate_usize((offset / row_h).floor());
        Self {
            query: String::new(),
            selected: tab.selected_commit,
            file: tab.file.clone(),
            top: tab
                .snap
                .as_ref()
                .and_then(|snap| snap.commits.get(row))
                .map(|commit| (commit.oid, offset - crate::ui::count_f32(row) * row_h)),
            offset,
            first: None,
            nothing: false,
            picked: false,
        }
    }

    /// The checked-out commit moved by the user's own commit: it is the place to go back to now.
    pub fn end_at_head(&mut self) {
        self.selected = None;
        self.file = None;
        self.first = None;
        self.picked = false;
    }

    /// The user chose the result that is selected.
    pub fn choose(&mut self) {
        self.picked = true;
    }

    /// Whether the selection is one the user made since the search began. Nothing selected, as
    /// after a rebase that took the commit away, is not.
    fn chosen(&self, selected: Option<Oid>) -> bool {
        selected.is_some() && (self.picked || selected != self.first.or(self.selected))
    }

    /// The graph as it was before the search: the commit, its file and the place in the list. A
    /// result the user chose is what they were looking for, so it stays and is scrolled to. The
    /// checked-out commit stands in for one that is gone.
    fn give_back(self, ctx: &egui::Context, tab: &mut RepoTab) {
        if self.chosen(tab.selected_commit) {
            tab.scroll_to_selected = true;
            return;
        }
        let Some(snap) = tab.snap.clone() else {
            return;
        };
        let row_of = |oid| snap.commits.iter().position(|commit| commit.oid == oid);
        if let Some(selected) = self.selected.filter(|&oid| row_of(oid).is_some()) {
            tab.select_commit(selected);
            if let Some(file) = self.file.filter(|file| tab.file.as_ref() != Some(file)) {
                tab.select_file(file);
            }
        } else if let Some(head) = snap
            .head
            .oid
            .or_else(|| snap.commits.first().map(|commit| commit.oid))
        {
            tab.select_commit(head);
            tab.scroll_to_selected = true;
            return;
        }
        let id = super::history::scroll_id(&tab.path);
        if let Some(mut state) = egui::scroll_area::State::load(ctx, id) {
            state.offset.y = self
                .top
                .and_then(|(oid, past)| {
                    row_of(oid)
                        .map(|row| crate::ui::count_f32(row) * RowKind::History.height() + past)
                })
                .unwrap_or(self.offset);
            state.store(ctx, id);
        }
    }
}

/// Brings the results, the selection and the place in the list up to date with the words typed.
/// New words select their first result, unless the user's own choice is still among them. So do
/// the first results to arrive with more commits, and a refresh that took the selected one away;
/// any other refresh moves nothing.
pub(super) fn follow(ctx: &egui::Context, tab: &mut RepoTab) {
    let Some(rows) = tab.filtered_rows() else {
        if let Some(search) = tab.history_search.take() {
            search.give_back(ctx, tab);
        }
        return;
    };
    let first = rows.first().copied();
    let gone = tab.selected_commit.is_none();
    if tab.history_search.as_ref().is_some_and(|search| {
        search.query == tab.filter_for && (first.is_none() || !(search.nothing || gone))
    }) {
        return;
    }
    let mut search = tab
        .history_search
        .take()
        .unwrap_or_else(|| HistorySearch::begin(ctx, tab));
    search.query.clone_from(&tab.filter_for);
    search.nothing = first.is_none();
    let commit = |row: usize| tab.snap.as_ref()?.commits.get(row).map(|c| c.oid);
    let kept = search.chosen(tab.selected_commit)
        && tab
            .filtered
            .iter()
            .flatten()
            .any(|&row| commit(row) == tab.selected_commit);
    // With no result the selection waits, unseen, for the next words.
    let target = if kept {
        tab.selected_commit
    } else {
        first.and_then(commit)
    };
    if !kept && target.is_some() {
        search.first = target;
        search.picked = false;
    }
    tab.history_search = Some(search);
    if let Some(oid) = target {
        tab.select_commit(oid);
        tab.reveal_selected = true;
    }
}

/// Whether the words typed match no loaded commit.
pub fn found_nothing(tab: &RepoTab) -> bool {
    tab.filtered.as_ref().is_some_and(Vec::is_empty)
}

/// Whether more commits were asked for and have not arrived.
pub(super) fn reading_more(tab: &RepoTab) -> bool {
    !tab.read_failed
        && tab
            .snap
            .as_ref()
            .is_some_and(|snap| snap.truncated && snap.commits.len() < tab.commit_limit)
}

/// The search field over the table, how much it found, and the way out. The field's own cross
/// clears the words; the button closes the search.
pub(super) fn bar(ui: &mut Ui, tab: &mut RepoTab) {
    let m = theme::metrics();
    let p = palette(ui.ctx());
    let found = tab.filtered.as_ref().map(|rows| {
        let loaded = tab.snap.as_ref().map_or(0, |snap| snap.commits.len());
        let truncated = tab.snap.as_ref().is_some_and(|snap| snap.truncated);
        format!(
            "{} of {} {}{}",
            number_format::count(ui, rows.len()),
            number_format::count(ui, loaded),
            if truncated { "loaded " } else { "" },
            if loaded == 1 { "commit" } else { "commits" },
        )
    });
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: 14,
            right: 14,
            top: 10,
            bottom: 8,
        })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // The filter command focuses `FILTER_ID`; the field takes that focus over.
                let wants_focus = tab.focus_history_filter
                    || ui.memory(|m| m.has_focus(egui::Id::new(FILTER_ID)));
                let room = ui.available_width() - CLOSE_ROOM;
                let count = found.map(|text| {
                    let font = egui::FontId::proportional(m.meta_size);
                    ui.fonts_mut(|f| f.layout_no_wrap(text, font, p.text_dim))
                });
                let beside = count.as_ref().map_or(0.0, |g| g.size().x + theme::MD);
                let counted = room - beside >= FIELD_MIN;
                let field = SearchField::new(&mut tab.filter)
                    .placeholder("Search by message, author or commit ID…")
                    .name("Search history")
                    .shortcut(Command::Filter)
                    .width((if counted { room - beside } else { room }).clamp(FIELD_MIN, FIELD_MAX))
                    .id_salt(FILTER_ID)
                    .show(ui);
                if wants_focus {
                    field.request_focus();
                    tab.focus_history_filter = false;
                }
                if field.changed() {
                    // The results are worked out before the panes are laid out.
                    ui.ctx().request_discard("the history search changed");
                }
                ui.data_mut(|d| d.insert_temp(field_key(), field.id));
                if let Some(count) = count.filter(|_| counted) {
                    ui.add_space(theme::XS);
                    ui.label(count);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if Button::new("Close search")
                        .ghost()
                        .size(Size::Sm)
                        .id_salt("history-filter-close")
                        .show(ui)
                        .clicked()
                    {
                        tab.close_history_filter(ui.ctx());
                    }
                });
            });
        });
}

/// Where the filter field's own id is kept, for code that asks whether it has focus.
pub(super) fn field_key() -> egui::Id {
    egui::Id::new(FILTER_ID).with("field")
}

/// Nothing matches: said once, in place of the table and the details, with the way back. While
/// more commits are on their way it is still searching.
pub(super) fn empty(ui: &mut Ui, tab: &mut RepoTab, actions: &mut Vec<Action>) {
    if reading_more(tab) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.35);
            Spinner::new().label("more commits").show(ui);
            ui.label(RichText::new("Searching more commits…").color(palette(ui.ctx()).text_dim));
        });
        return;
    }
    let words = tab.filter.trim();
    let mut shown: String = words.chars().take(QUERY_SHOWN).collect();
    if shown.len() < words.len() {
        shown.push('…');
    }
    let mut state = EmptyState::new(format!("No commits match “{shown}”"))
        .art(art::empty_history())
        .icon(icon::MAGNIFYING_GLASS)
        .action("Clear search")
        .id_salt("history-no-match");
    if let Some(snap) = tab.snap.as_ref().filter(|snap| snap.truncated) {
        let loaded = number_format::count(ui, snap.commits.len());
        state = state
            .body(format!("Only the {loaded} loaded commits were searched."))
            .link("Load more commits");
    }
    match state.show(ui).value {
        Some(EmptyAction::Primary) => {
            tab.filter.clear();
            tab.focus_history_filter = true;
            ui.ctx().request_repaint();
        }
        Some(EmptyAction::Link) => {
            tab.focus_history_filter = true;
            actions.push(Action::LoadMore);
        }
        None => {}
    }
}
