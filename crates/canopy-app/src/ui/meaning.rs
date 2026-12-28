//! What a pill, badge or status glyph says, and the one tone that says it.
//!
//! Every badge and chip of the application is made here from a [`Meaning`], never from a tone
//! picked at the call site: `clippy.toml` refuses `Badge::new`, `CountBadge::new` and `Chip::new`
//! elsewhere. So a meaning has the same colour in every view, and a new pill has to say what it
//! means. The table is in `docs/design.md` ("Colour by meaning").

use egui::Color32;

use super::kit::Tone;
use super::kit::chip::{Badge, Chip, CountBadge};
use super::theme::Palette;

/// What a coloured label says. A tone is shared only by meanings of one kind (good, bad, waiting),
/// and never by two states of the same thing (see [`GROUPS`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meaning {
    /// A pull or merge request that can be merged.
    RequestOpen,
    /// A request its author is still writing.
    RequestDraft,
    RequestMerged,
    /// Closed without merging.
    RequestClosed,
    ChecksPassed,
    ChecksFailed,
    ChecksRunning,
    /// A check that neither passed nor failed (skipped, cancelled, neutral).
    ChecksNeutral,
    ReviewApproved,
    ReviewChangesRequested,
    /// A review that comments without a verdict.
    ReviewCommented,
    /// The branch rules want a review nobody has given yet.
    ReviewRequired,
    BisectGood,
    BisectBad,
    BisectSkipped,
    /// Commits here that the upstream does not have.
    Ahead,
    /// Commits of the upstream that are not here.
    Behind,
    /// A commit the upstream already has.
    OnUpstream,
    SigningOn,
    SigningOff,
    /// Signing is on and every commit would fail.
    SigningBroken,
    /// A setting this repository has its own value for.
    Overridden,
    /// A repository everyone can see.
    RepositoryPublic,
    /// A repository only some people can see (private, or internal to an organisation).
    RepositoryRestricted,
    /// Files in conflict.
    Conflicts,
    Unread,
    /// Unread notifications with an error among them.
    UnreadErrors,
    /// Something is off or missing until the user does something about it.
    NeedsAttention,
    /// A newer Canopy is there, or waits for a restart.
    Update,
    /// Nothing is known yet.
    Unknown,
    /// A plain number: how many there are, or how many more.
    Count,
    /// A word that only names something, such as a repository's topic.
    Name,
}

/// The meanings by the thing they are states of, each with the word it is shown with in the
/// gallery. The states of one thing never share a tone.
pub const GROUPS: &[(&str, &[(Meaning, &str)])] = &[
    (
        "Request",
        &[
            (Meaning::RequestOpen, "Open"),
            (Meaning::RequestDraft, "Draft"),
            (Meaning::RequestMerged, "Merged"),
            (Meaning::RequestClosed, "Closed"),
        ],
    ),
    (
        "Checks",
        &[
            (Meaning::ChecksPassed, "Passed"),
            (Meaning::ChecksFailed, "Failed"),
            (Meaning::ChecksRunning, "Running"),
            (Meaning::ChecksNeutral, "Skipped"),
            (Meaning::Unknown, "Not loaded"),
        ],
    ),
    (
        "Review",
        &[
            (Meaning::ReviewApproved, "Approved"),
            (Meaning::ReviewChangesRequested, "Changes requested"),
            (Meaning::ReviewCommented, "Reviewed"),
            (Meaning::ReviewRequired, "Review required"),
        ],
    ),
    (
        "Bisect",
        &[
            (Meaning::BisectGood, "Good"),
            (Meaning::BisectBad, "Bad"),
            (Meaning::BisectSkipped, "Skipped"),
        ],
    ),
    (
        "Commits",
        &[(Meaning::Ahead, "↑2"), (Meaning::Behind, "↓3")],
    ),
    ("Edit commits", &[(Meaning::OnUpstream, "On upstream")]),
    (
        "Signing",
        &[
            (Meaning::SigningOn, "Signing"),
            (Meaning::SigningOff, "Not signing"),
            (Meaning::SigningBroken, "Will fail"),
        ],
    ),
    ("Setting", &[(Meaning::Overridden, "Overridden")]),
    (
        "Repository",
        &[
            (Meaning::RepositoryPublic, "Public"),
            (Meaning::RepositoryRestricted, "Private"),
        ],
    ),
    ("Files", &[(Meaning::Conflicts, "2")]),
    (
        "Notifications",
        &[(Meaning::Unread, "3"), (Meaning::UnreadErrors, "1")],
    ),
    (
        "Status bar",
        &[
            (Meaning::NeedsAttention, "Downloads off"),
            (Meaning::Update, "Restart to finish updating"),
        ],
    ),
    ("Count", &[(Meaning::Count, "+4")]),
    ("Topic", &[(Meaning::Name, "git-client")]),
];

impl Meaning {
    /// The tone that says it.
    pub const fn tone(self) -> Tone {
        match self {
            Self::RequestOpen
            | Self::ChecksPassed
            | Self::ReviewApproved
            | Self::BisectGood
            | Self::SigningOn => Tone::Success,
            Self::RequestClosed
            | Self::ChecksFailed
            | Self::ReviewChangesRequested
            | Self::BisectBad
            | Self::SigningBroken
            | Self::Conflicts
            | Self::UnreadErrors => Tone::Danger,
            Self::RequestMerged => Tone::Done,
            Self::ChecksRunning | Self::NeedsAttention => Tone::Warning,
            Self::RequestDraft
            | Self::ChecksNeutral
            | Self::ReviewRequired
            | Self::BisectSkipped
            | Self::SigningOff
            | Self::RepositoryRestricted => Tone::Quiet,
            Self::ReviewCommented
            | Self::Behind
            | Self::OnUpstream
            | Self::RepositoryPublic
            | Self::Update => Tone::Information,
            Self::Ahead | Self::Overridden | Self::Unread => Tone::Accent,
            Self::Unknown | Self::Count | Self::Name => Tone::Neutral,
        }
    }

    /// Its colour as text or a glyph.
    pub fn color(self, p: &Palette) -> Color32 {
        self.tone().color(p)
    }

    /// A badge with `text`.
    #[expect(
        clippy::disallowed_methods,
        reason = "the one place that makes badges, from what they mean"
    )]
    pub fn badge(self, text: impl Into<String>) -> Badge {
        Badge::new(text).tone(self.tone())
    }

    /// A badge with a count, at most `99+`.
    #[expect(
        clippy::disallowed_methods,
        reason = "the one place that makes badges, from what they mean"
    )]
    pub fn count_badge(self, count: usize) -> CountBadge {
        CountBadge::new(count).tone(self.tone())
    }

    /// A chip with `text`: a badge that can be clicked.
    #[expect(
        clippy::disallowed_methods,
        reason = "the one place that makes chips, from what they mean"
    )]
    pub fn chip(self, text: impl Into<String>) -> Chip {
        Chip::new(text).tone(self.tone())
    }
}

/// The gallery's rows of every meaning, one row for each group.
pub fn gallery(ui: &mut egui::Ui) {
    let m = super::theme::metrics();
    let p = super::theme::palette(ui.ctx());
    egui::Grid::new("gallery-meanings")
        .num_columns(2)
        .spacing(egui::vec2(super::theme::MD, super::theme::SM))
        .show(ui, |ui| {
            for (group, meanings) in GROUPS {
                ui.label(
                    egui::RichText::new(*group)
                        .size(m.small_size)
                        .color(p.text_faint),
                );
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = super::theme::SM;
                    for (meaning, word) in *meanings {
                        meaning.badge(*word).show(ui);
                    }
                });
                ui.end_row();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_states_of_one_thing_never_share_a_tone() {
        for (group, meanings) in GROUPS {
            for (i, (a, _)) in meanings.iter().enumerate() {
                for (b, _) in &meanings[..i] {
                    assert_ne!(a.tone(), b.tone(), "{group}: {a:?} and {b:?}");
                }
            }
        }
    }

    #[test]
    fn every_meaning_is_in_the_gallery_once() {
        let mut shown: Vec<usize> = GROUPS
            .iter()
            .flat_map(|(_, meanings)| meanings.iter().map(|(m, _)| *m as usize))
            .collect();
        shown.sort_unstable();
        // `Name` is the last variant.
        assert_eq!(shown, (0..=Meaning::Name as usize).collect::<Vec<_>>());
    }

    /// Grey says "no state". A pill that has one is never left grey.
    #[test]
    fn only_a_pill_without_a_state_is_neutral() {
        for (_, meanings) in GROUPS {
            for (meaning, _) in *meanings {
                assert_eq!(
                    meaning.tone() == Tone::Neutral,
                    matches!(meaning, Meaning::Unknown | Meaning::Count | Meaning::Name),
                    "{meaning:?}"
                );
            }
        }
    }
}
