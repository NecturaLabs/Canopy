//! Bottom-right notifications: the queue, its timers and the decisions notifications ask for
//! ([`Offer`]). The stack covers little of the window; the cards that do not fit fold into a button
//! that opens the notification center. Each card is a
//! `kit::toast::ToastCard`. Every notification also
//! goes to the notification center (the status bar's bell), which lists the recent ones whether
//! or not their [`Topic`] shows as a card.
//!
//! A toast's timer runs only while the pointer is off the stack and the window has focus, so a
//! message being read, or arriving while the user is elsewhere, waits. When a card leaves, the
//! cards above it slide down into its place over `TOAST_SHIFT` instead of jumping.

#[cfg(test)]
use egui::CornerRadius;
use egui::emath::TSTransform;
use egui::{Align2, Id, Order, vec2};

use std::borrow::Cow;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Duration;

use egui::{RichText, Ui};
use egui_phosphor::regular as icon;
use serde::{Deserialize, Serialize};

use super::kit::Tone;
use super::kit::button::IconButton;
use super::kit::chip::Badge;
use super::kit::overlay::{self, Popover, TooltipExt};
use super::kit::row::ListRow;
use super::kit::toast::{
    ACTIONS_GAP, BODY_LEADING, COLUMN_GAP, Choice, TITLE_GAP, ToastCard, body_text,
};
use super::kit::{Button, KitResponse, Size, paint};
use super::meaning::Meaning;
use super::motion;
use super::theme;
use crate::number_format;
use crate::settings::NotificationPrefs;
use crate::worker::Pin;

/// Severity of a toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    /// Not a failure, but it waits on the user: an operation stopped on conflicts to resolve.
    Attention,
    Error,
}

/// The tone a card of `kind` takes: its glyph, its colour and how a screen reader announces it.
fn card_tone(kind: ToastKind) -> Tone {
    match kind {
        ToastKind::Info => Tone::Information,
        ToastKind::Success => Tone::Success,
        ToastKind::Attention => Tone::Warning,
        ToastKind::Error => Tone::Danger,
    }
}

/// The glyph and colour of a notification of `kind` in the center, as its card shows them.
fn center_glyph(kind: ToastKind, p: &theme::Palette) -> (&'static str, egui::Color32) {
    match kind {
        ToastKind::Error => (icon::WARNING_CIRCLE, p.danger),
        ToastKind::Attention => (icon::WARNING, p.warning),
        ToastKind::Success => (icon::CHECK_CIRCLE, p.success),
        ToastKind::Info => (icon::INFO, p.information),
    }
}

/// What a view keeps the cards clear of this frame ([`keep_clear`]).
#[derive(Clone, Default)]
struct KeepClear(Vec<egui::Rect>);

fn keep_clear_id() -> Id {
    Id::new("notifications-keep-clear")
}

/// Keeps the notification cards clear of `rect` this frame: a row of actions at the bottom of a
/// view, which the stack would otherwise cover (#253). Called every frame the row shows, before
/// the cards are drawn; the stack rises above it when it would cover it.
pub fn keep_clear(ctx: &egui::Context, rect: egui::Rect) {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<KeepClear>(keep_clear_id())
            .0
            .push(rect);
    });
}

/// What a notification is about, which decides whether it shows as a card
/// ([`NotificationPrefs`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Topic {
    /// Something failed, with git's, the host's or the system's own message.
    Error,
    /// Something waits on the user: ssh asking for a security key, an update to restart into.
    Attention,
    /// A new Canopy build, or the answer to checking for one.
    Update,
    /// Git work finished: a commit, push, pull, fetch or clone.
    Finished,
    /// A small confirmation: text copied, the theme switched, a setting saved.
    Confirmation,
}

impl Topic {
    pub const ALL: [Self; 5] = [
        Self::Error,
        Self::Attention,
        Self::Update,
        Self::Finished,
        Self::Confirmation,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Error => "Errors",
            Self::Attention => "Needs your attention",
            Self::Update => "Updates",
            Self::Finished => "Finished operations",
            Self::Confirmation => "Confirmations",
        }
    }

    pub fn help(self) -> &'static str {
        match self {
            Self::Error => {
                "A Git operation, a hosting request, an update check or opening a program failed, with the reason it gave."
            }
            Self::Attention => {
                "Conflicts, a missing program, a security key to touch, Git settings to review or an update to restart."
            }
            Self::Update => "A new Canopy build is out, or the result of checking for one.",
            Self::Finished => "A commit, push, pull, fetch, clone or other Git work finished.",
            Self::Confirmation => {
                "Text copied, the theme switched, a folder trusted or an identity saved."
            }
        }
    }

    /// Whether a notification about it the user has not seen counts on the bell: the routine
    /// ones are listed but never ask for attention.
    fn counts(self) -> bool {
        matches!(self, Self::Error | Self::Attention | Self::Update)
    }
}

/// A decision a notification asks for; the app carries out the one chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    /// A push was refused because the remote moved on: pull the repository at this path.
    Pull(PathBuf),
    /// A force push was stopped because the remote is not where the last fetch saw it: fetch
    /// the repository at this path.
    Fetch(PathBuf),
    /// Undo the operation with this ID in the repository at `repo`, after a question. Withdrawn
    /// once it no longer applies ([`Toasts::retain_undo`]), and not kept between runs.
    Undo { repo: PathBuf, id: u64 },
    /// The hosting API refused the CLI's sign-in: open Settings at Accounts.
    Accounts,
    /// Open global Git settings (including old notifications without a repository target).
    GitSettings,
    /// Review a configuration difference without using whichever repository is active now.
    GitReview(GitReview),
    /// A new build is out: open its update dialog.
    ReviewUpdate,
    /// A new build is installed at this path: restart into it.
    Restart(PathBuf),
    /// Open Git LFS's official installation page.
    InstallGitLfs,
    /// Open the fixed OpenSSH installation guide for this OS.
    InstallOpenSsh,
    /// Open `GnuPG`'s official download page.
    InstallGnuPg,
}

/// Where a recommendation was read. A scoped notice without a usable saved path is
/// unavailable, not a global notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitReviewTarget {
    Global,
    Repository(PathBuf),
    RestoredRepository(String),
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitReview {
    pub target: GitReviewTarget,
    /// Identity of every finding, including the ones the compact notice leaves out.
    fingerprint: String,
}

impl GitReview {
    pub(crate) fn new(repo: &Path, global: bool, findings: &[String]) -> Self {
        Self {
            target: if global {
                GitReviewTarget::Global
            } else {
                GitReviewTarget::Repository(repo.to_path_buf())
            },
            fingerprint: canopy_hosting::updates::sha256_hex(findings.join("\n\n").as_bytes()),
        }
    }

    fn same_findings(&self, other: &Self) -> bool {
        use GitReviewTarget::{Global, Repository, RestoredRepository, Unavailable};
        self.fingerprint == other.fingerprint
            && match (&self.target, &other.target) {
                (Global, Global) => true,
                (Repository(left), Repository(right)) => left == right,
                (RestoredRepository(left), RestoredRepository(right)) => left == right,
                (Repository(path), RestoredRepository(digest))
                | (RestoredRepository(digest), Repository(path)) => {
                    repository_digest(path).as_ref() == Some(digest)
                }
                (Global | Repository(_) | RestoredRepository(_) | Unavailable, _) => false,
            }
    }

    fn save(&self) -> serde_json::Value {
        let (global, repository) = match &self.target {
            GitReviewTarget::Global => (true, None),
            GitReviewTarget::Repository(path) => (false, repository_digest(path)),
            GitReviewTarget::RestoredRepository(digest) => (false, Some(digest.clone())),
            GitReviewTarget::Unavailable => (false, None),
        };
        serde_json::json!({
            "global": global,
            "repository": repository,
            "fingerprint": self.fingerprint,
        })
    }

    fn restore(raw: serde_json::Value) -> Self {
        let unavailable = Self {
            target: GitReviewTarget::Unavailable,
            fingerprint: String::new(),
        };
        let Ok(saved) = serde_json::from_value::<SavedGitReview>(raw) else {
            return unavailable;
        };
        if !is_digest(&saved.fingerprint) {
            return unavailable;
        }
        let target = match (saved.global, saved.repository) {
            (true, None) => GitReviewTarget::Global,
            (false, Some(digest)) if is_digest(&digest) => {
                GitReviewTarget::RestoredRepository(digest)
            }
            _ => return unavailable,
        };
        Self {
            target,
            fingerprint: saved.fingerprint,
        }
    }
}

fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn repository_digest(path: &Path) -> Option<String> {
    path.to_str()
        .filter(|_| path.is_absolute())
        .map(|path| canopy_hosting::updates::sha256_hex(path.as_bytes()))
}

impl GitReviewTarget {
    /// Restored notices only compare digests against paths the app already has open.
    pub(crate) fn matches_repository(&self, path: &Path) -> bool {
        match self {
            Self::Repository(target) => target == path,
            Self::RestoredRepository(digest) => repository_digest(path).as_ref() == Some(digest),
            Self::Global | Self::Unavailable => false,
        }
    }
}

impl Offer {
    fn opens_git_settings(&self) -> bool {
        matches!(self, Self::GitSettings | Self::GitReview(_))
    }

    /// Whether something waits on the answer: a card for it stays longer, and one nobody answered
    /// counts on the bell. An undo is only there to be taken.
    fn waits(&self) -> bool {
        !matches!(self, Self::Undo { .. })
    }

    /// The buttons that ask for it, named for what they do.
    fn choice(&self) -> Choice<'static> {
        let (confirm, glyph, decline) = match self {
            Self::Pull(_) => ("Pull", icon::ARROW_DOWN, "Not now"),
            Self::Fetch(_) => ("Fetch", icon::ARROWS_CLOCKWISE, "Not now"),
            Self::Undo { .. } => ("Undo…", icon::ARROW_COUNTER_CLOCKWISE, "Dismiss"),
            Self::Accounts => ("Open Accounts", icon::USER_CIRCLE, "Not now"),
            Self::GitSettings | Self::GitReview(_) => {
                ("Open Git settings", icon::GIT_BRANCH, "Later")
            }
            Self::ReviewUpdate => ("Review update", icon::DOWNLOAD_SIMPLE, "Later"),
            Self::Restart(_) => ("Restart now", icon::ARROW_CLOCKWISE, "Later"),
            Self::InstallGitLfs | Self::InstallOpenSsh | Self::InstallGnuPg => {
                ("Open install guide", icon::DOWNLOAD_SIMPLE, "Later")
            }
        };
        Choice {
            confirm,
            glyph: Some(glyph),
            decline,
        }
    }
}

/// The help for a git operation the host refused to sign in: the user name and password or token
/// come from git's credential helper or Canopy's prompt, neither of which Canopy's settings hold.
const GIT_SIGN_IN_REFUSED: &str = "The host did not accept the user name and password Git sent. \
                                   GitHub and GitLab take an access token as the password.";

fn error_help(
    title: &str,
    body: &str,
    repo: Option<&Path>,
) -> Option<(&'static str, Option<Offer>)> {
    let lower = body.to_lowercase();
    if title.to_lowercase().contains("push")
        && (lower.contains("fetch first") || lower.contains("non-fast-forward"))
    {
        Some((
            "The remote has commits you do not have yet. Pull and resolve any conflicts before pushing again.",
            repo.map(|r| Offer::Pull(r.to_path_buf())),
        ))
    } else if lower.contains("authentication failed") || lower.contains("http basic: access denied")
    {
        Some((GIT_SIGN_IN_REFUSED, None))
    } else if crate::tab::credential_refused(body) {
        // The GitHub or GitLab API refusing the sign-in Canopy read from its CLI.
        Some((
            "The host did not accept the GitHub or GitLab CLI's sign-in.",
            Some(Offer::Accounts),
        ))
    } else if lower.contains("unable to read askpass response") {
        Some(("Sign-in was cancelled.", None))
    } else if lower.contains("could not resolve host")
        || lower.contains("could not resolve hostname")
    {
        Some((
            "The host could not be reached. Check your connection and the remote address.",
            None,
        ))
    } else if lower.contains("remote host identification has changed") {
        Some((
            "The host's SSH key is not the one you trusted before. Ask its owner before you connect.",
            None,
        ))
    } else if lower.contains("host key verification failed") {
        Some((
            "The host's SSH key was not trusted, so Canopy did not connect.",
            None,
        ))
    } else if lower.contains("permission denied (publickey)") {
        Some((
            "SSH sign-in did not complete. Try again, or check that your SSH key has access to this repository.",
            None,
        ))
    } else if lower.contains("please tell me who you are")
        || lower.contains("unable to auto-detect email address")
    {
        // Git's own text explains `git config` in a terminal; Canopy sets these in Settings.
        Some(("Git needs your name and email.", Some(Offer::GitSettings)))
    } else {
        None
    }
}

/// What to do about a force push Git stopped as stale: the tip the question showed, or the
/// absence of the branch, is not what the remote has now.
fn stale_help(pin: Pin) -> &'static str {
    match pin {
        Pin::Tip => {
            "The remote branch is not where your last fetch saw it: it moved or was deleted. Fetch, check what is there, then force push again."
        }
        Pin::Absent => {
            "The remote already has this branch, and your last fetch did not see it. Fetch, check what is on it, then force push again."
        }
    }
}

/// The help line and the decision an error notification carries; other kinds carry none.
fn recovery(
    kind: ToastKind,
    title: &str,
    body: &str,
    repo: Option<&Path>,
) -> (Option<&'static str>, Option<Offer>) {
    if kind == ToastKind::Error {
        error_help(title, body, repo).map_or((None, None), |(help, offer)| (Some(help), offer))
    } else {
        (None, None)
    }
}

/// What a toast's card says under its title.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CardText<'a> {
    body: Option<Cow<'a, str>>,
    /// Git's full output when the body says less than it (a hint, or part of it): the
    /// center's tooltip gives its first 1,200 characters and Copy all of it.
    details: Option<&'a str>,
}

/// What a notification of `kind` with `body` (and, for an error, its `help`) says under its
/// title, on its card and in the center alike: at most [`BODY_LINES`] lines and [`BODY_CHARS`]
/// characters.
fn card_text<'a>(kind: ToastKind, body: &'a str, help: Option<&'static str>) -> CardText<'a> {
    if kind != ToastKind::Error {
        let text = body.trim();
        if text.is_empty() {
            return CardText {
                body: None,
                details: None,
            };
        }
        let (shown, cut) = clamp(text);
        return CardText {
            body: Some(shown),
            details: cut.then_some(body),
        };
    }
    if help.is_some() {
        return CardText {
            body: help.map(Cow::Borrowed),
            details: Some(body),
        };
    }
    // No hint: git's own words say why, and the details hold the rest. Git opens some commands
    // with progress. A remote hook's explanation is more useful than git's generic push error.
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let find = |test: &dyn Fn(&str) -> bool| lines.iter().position(|l| test(l));
    // A push of unpublished submodule commits ends in this alone, after a paragraph that says why.
    let bare = |l: &str| l.eq_ignore_ascii_case("fatal: aborting.");
    let before_bare =
        find(&|l| bare(l)).and_then(|end| find(&|l| !l.is_empty()).filter(|s| *s < end));
    let start = before_bare
        .or_else(|| {
            find(&|l| {
                l.starts_with("fatal:")
                    || l.starts_with("remote: fatal:")
                    || l.starts_with("remote: error:")
            })
        })
        .or_else(|| find(&|l| remote_says(l)))
        .or_else(|| find(&|l| l.starts_with("error:")))
        .or_else(|| find(&|l| !l.is_empty()));
    let Some(start) = start else {
        return CardText {
            body: None,
            details: None,
        };
    };
    // The lines after it that go on with the same message: the files a refusal ending in a
    // colon names, or the rest of a remote's explanation. Git's next message starts with its
    // own prefix.
    let remote = lines[start].starts_with("remote:");
    let rest = lines[start + 1..].iter().take_while(|l| {
        if remote {
            remote_says(l)
        } else {
            !l.is_empty()
                && ![
                    "error:", "fatal:", "warning:", "hint:", "remote:", "! [", "To ",
                ]
                .iter()
                .any(|prefix| l.starts_with(prefix))
        }
    });
    let message = std::iter::once(&lines[start])
        .chain(rest)
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    let (shown, _) = clamp(&message);
    let more = shown != body.trim();
    CardText {
        body: Some(Cow::Owned(shown.into_owned())),
        details: more.then_some(body),
    }
}

/// Whether `line` is a remote's own words rather than its progress.
fn remote_says(line: &str) -> bool {
    line.strip_prefix("remote:").is_some_and(|text| {
        let text = text.trim();
        !text.is_empty()
            && ![
                "Enumerating objects:",
                "Counting objects:",
                "Compressing objects:",
                "Total ",
                "Resolving deltas:",
                "Receiving objects:",
                "Writing objects:",
            ]
            .iter()
            .any(|prefix| text.starts_with(prefix))
    })
}

/// `text` cut to [`BODY_LINES`] lines that say something and [`BODY_CHARS`] characters, and
/// whether it was. A cut inside a sentence ends in "…"; one after a whole sentence needs none.
fn clamp(text: &str) -> (Cow<'_, str>, bool) {
    let (lines, cut) = first_lines(text, BODY_LINES);
    let (shown, cut_short) = cut_chars(&lines, BODY_CHARS);
    if !cut && !cut_short {
        return (Cow::Borrowed(text), false);
    }
    let mut shown = shown.trim_end().to_owned();
    if cut_short || !shown.ends_with(['.', '!', '?']) {
        shown.push('…');
    }
    (Cow::Owned(shown), true)
}

/// Whether a card and the center show all of `text`.
pub fn fits_card(text: &str) -> bool {
    !clamp(text).1
}

/// What a notification says at `width`, and whether that leaves some of it out. Text Canopy wrote
/// itself, the `help` for an error and what a decision is about, is never cut.
fn said<'a>(
    ctx: &egui::Context,
    text: &'a str,
    (kind, help, offer): (ToastKind, Option<&'static str>, Option<&Offer>),
    width: f32,
) -> (Cow<'a, str>, bool) {
    if help.is_some() || (offer.is_some() && kind != ToastKind::Error) {
        return (Cow::Borrowed(text), false);
    }
    cut_lines(ctx, text, width)
}

/// `text` cut to the [`BODY_LINES`] lines a card draws at `width`, with what it says ending in
/// "…" when any was left out.
fn cut_lines<'a>(ctx: &egui::Context, text: &'a str, width: f32) -> (Cow<'a, str>, bool) {
    if drawn_lines(ctx, text, width) <= BODY_LINES {
        return (Cow::Borrowed(text), false);
    }
    // Down word by word: the "…" needs room too, and can itself start a line.
    let ends: Vec<usize> = text
        .char_indices()
        .filter(|(_, c)| c.is_whitespace())
        .map(|(at, _)| at)
        .collect();
    let cut = |at: usize| format!("{}…", text.get(..at).unwrap_or(text).trim_end());
    let fitting = ends.partition_point(|&at| drawn_lines(ctx, &cut(at), width) <= BODY_LINES);
    let at = fitting.checked_sub(1).and_then(|last| ends.get(last));
    let shown = at.map_or_else(
        || {
            // One endless word: by characters.
            let ends: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
            let fitting =
                ends.partition_point(|&at| drawn_lines(ctx, &cut(at), width) <= BODY_LINES);
            cut(ends[fitting.saturating_sub(1)])
        },
        |&at| cut(at),
    );
    (Cow::Owned(shown), true)
}

/// How many lines `text` takes under a notification's title at `width` ([`body_text`]).
fn drawn_lines(ctx: &egui::Context, text: &str, width: f32) -> usize {
    let font = egui::FontId::proportional(theme::metrics().meta_size);
    paragraphs(text)
        .map(|paragraph| {
            ctx.fonts_mut(|f| {
                let color = egui::Color32::PLACEHOLDER;
                f.layout(paragraph.to_owned(), font.clone(), color, width)
                    .rows
                    .len()
            })
        })
        .sum()
}

/// The paragraphs [`body_text`] sets apart.
fn paragraphs(text: &str) -> impl Iterator<Item = &str> {
    text.split("\n\n")
        .map(str::trim)
        .filter(|paragraph| !paragraph.is_empty())
}

/// The width of a card's text, in a card `width` wide.
fn text_width(width: f32) -> f32 {
    let m = theme::metrics();
    (width - m.toast_pad.sum().x - m.icon_toast - COLUMN_GAP).max(0.0)
}

/// How tall a card is that says `body` under its title, and asks for a decision or not.
fn card_height(ctx: &egui::Context, width: f32, body: Option<&str>, decision: bool) -> f32 {
    let m = theme::metrics();
    let title = ctx.fonts_mut(|f| f.row_height(&egui::FontId::new(m.body_size, theme::semibold())));
    let mut text = title;
    if let Some(body) = body {
        let line = (m.meta_size * BODY_LEADING).round();
        let lines = super::count_f32(drawn_lines(ctx, body, text_width(width)));
        let gaps = super::count_f32(paragraphs(body).count().saturating_sub(1));
        text += TITLE_GAP + lines * line + gaps * theme::SM;
    }
    if decision {
        text += TITLE_GAP + ACTIONS_GAP + m.control_sm;
    }
    m.toast_pad.sum().y + text.max(m.icon_toast)
}

/// How tall what stands for `folded` cards is: a row for each where they fit ([`names_fit`]), else the
/// "N more" button's card. With the room around either in its card.
fn fold_height(folded: usize, named: bool) -> f32 {
    let m = theme::metrics();
    let content = if named {
        m.row_height * crate::ui::count_f32(folded)
    } else {
        m.control_sm
    };
    content + 2.0 * FOLD_PAD
}
const FOLD_PAD: f32 = 3.0;

/// The first `limit` characters of `text`, back to the last space when that keeps most of
/// them, and whether any were left out.
fn cut_chars(text: &str, limit: usize) -> (&str, bool) {
    let Some((at, _)) = text.char_indices().nth(limit) else {
        return (text, false);
    };
    // Both are character boundaries: one from `char_indices`, one where a space starts.
    let kept = text.get(..at).unwrap_or(text);
    let word = kept
        .rfind(char::is_whitespace)
        .filter(|&space| space > at / 2)
        .and_then(|space| kept.get(..space))
        .unwrap_or(kept);
    (word, true)
}

/// How long a card stays, in seconds of unpaused time (the center keeps every notification).
/// Design systems settle on about 5 s for a short message and cap it at 10 to 15 s (Atlassian
/// flags 5 to 15 s, Canva 5 s up to 10, SAP Fiori 4 to 10); WCAG 2.2.1 asks that the timer stop
/// while the user attends to it, which `Toasts::show` does. So a card lasts as long as its words
/// take to read, at about four words a second after two seconds to notice it, within a range
/// per kind: an error is read more carefully, and a decision waits longest before it moves to
/// the center (and the bell's count).
const NOTICE_SECONDS: f64 = 2.0;
const SECONDS_PER_WORD: f64 = 0.25;
const INFO_SECONDS: (f64, f64) = (5.0, 10.0);
const ERROR_SECONDS: (f64, f64) = (8.0, 15.0);
const DECISION_SECONDS: f64 = 15.0;

/// How long a card with `title` and `body` (what it says, not git's raw output) stays.
fn lifetime(kind: ToastKind, decision: bool, title: &str, body: Option<&str>) -> f64 {
    if decision {
        return DECISION_SECONDS;
    }
    let words = title.split_whitespace().count() + body.map_or(0, |b| b.split_whitespace().count());
    let reading =
        NOTICE_SECONDS + SECONDS_PER_WORD * f64::from(u32::try_from(words).unwrap_or(u32::MAX));
    // What waits on the user is read as carefully as a failure.
    let (least, most) = if matches!(kind, ToastKind::Error | ToastKind::Attention) {
        ERROR_SECONDS
    } else {
        INFO_SECONDS
    };
    reading.clamp(least, most)
}

#[derive(Debug, Clone)]
struct Toast {
    id: u64,
    kind: ToastKind,
    topic: Topic,
    title: String,
    body: String,
    born: f64,
    /// Seconds of unpaused time left before it goes.
    left: f64,
    help: Option<&'static str>,
    offer: Option<Offer>,
    /// Folded behind the "N more" button on the last frame: its time does not run.
    folded: bool,
    /// Has been on screen.
    seen: bool,
}

/// How many notifications the notification center keeps.
const HISTORY: usize = 100;
/// The notification center's width and the height its list scrolls beyond.
const CENTER_WIDTH: f32 = 360.0;
const CENTER_LIST_HEIGHT: f32 = 380.0;
/// The least the list keeps when the window is shorter still.
const CENTER_LIST_MIN_HEIGHT: f32 = 80.0;

/// The height the center's list scrolls beyond: [`CENTER_LIST_HEIGHT`], or less when the window
/// is too short to keep the margin above and below the whole panel. `used` is what the panel
/// holds above the list.
fn center_list_height(ctx: &egui::Context, used: f32) -> f32 {
    let pad = f32::from(nectura_ui::points_i8(theme::metrics().card_pad));
    // The panel opens above the bell in the status bar, so the card stack's room applies.
    let room = room_above_status_bar(ctx.content_rect().height());
    (room - 2.0 * pad - used).clamp(CENTER_LIST_MIN_HEIGHT, CENTER_LIST_HEIGHT)
}

/// The height a panel above the status bar may take in a window `screen_height` tall, keeping
/// `LG` above and below it.
fn room_above_status_bar(screen_height: f32) -> f32 {
    screen_height - theme::metrics().status_bar_height - 2.0 * theme::LG
}
/// The lines of a notification's text a card and the center show; the rest is in the center's
/// tooltip and its Copy.
const BODY_LINES: usize = 4;
/// The most of the height above the status bar the stack takes, when it holds more than a card.
const STACK_SHARE: f32 = 0.3;
/// The characters of a notification's text a card and the center show, so one long line of
/// git's output cannot make a card taller than a few lines.
const BODY_CHARS: usize = 280;
/// The characters of git's output the center's tooltip shows; Copy gives all of it.
const TOOLTIP_CHARS: usize = 1200;

/// A notification as the notification center lists it.
#[derive(Debug, Clone)]
struct Entry {
    id: u64,
    kind: ToastKind,
    title: String,
    body: String,
    /// When it arrived, in Unix seconds.
    at: i64,
    /// The repository it is about, by folder name.
    source: Option<String>,
    /// What an error means, before git's own words.
    help: Option<&'static str>,
    offer: Option<Offer>,
    unread: bool,
    /// How many identical notices from the same repository, one after another, this row stands
    /// for; `at` is the latest.
    count: u32,
}

/// The stack of live toasts, and the notification center's history.
#[derive(Debug, Default)]
pub struct Toasts {
    items: Vec<Toast>,
    next: u64,
    /// Which topics show as cards (kept current by the app every frame).
    prefs: NotificationPrefs,
    /// The recent notifications, newest first.
    history: VecDeque<Entry>,
    /// Notifications that count on the bell and were seen neither as a card nor in the center.
    unread: usize,
    /// How many of the `unread` are errors: the bell turns danger while there is one.
    unread_errors: usize,
    /// Whether the notification center was open last frame (no cards show meanwhile).
    center_open: bool,
    /// Settings is open (kept current by the app every frame): a decision that only opens
    /// Settings is not offered there.
    settings_open: bool,
    /// Offers taken in the center, handed out by [`Toasts::show`].
    chosen: Vec<Offer>,
    /// The "N more" button was clicked: the bell opens the center when it is next drawn.
    open_center: bool,
    /// When the timers last ran.
    ticked: Option<f64>,
    /// A card's button had keyboard focus last frame (the timers wait, as for the pointer).
    focus_held: bool,
    /// Where each card sits, as its top's distance from the stack's bottom: the slide it is
    /// making towards its place.
    places: Vec<(u64, Slide)>,
}

/// A card's distance from the stack's bottom, easing from `from` to `to` since `start`.
#[derive(Debug, Clone, Copy)]
struct Slide {
    from: f32,
    to: f32,
    start: f64,
}

impl Slide {
    fn at(self, now: f64) -> f32 {
        let seconds = motion::time(motion::TOAST_SHIFT);
        if seconds <= 0.0 {
            return self.to;
        }
        let t = (super::to_f32(now - self.start) / seconds).clamp(0.0, 1.0);
        self.from + (self.to - self.from) * motion::EASE_OUT.at(t)
    }

    fn moving(self, now: f64) -> bool {
        (self.from - self.to).abs() > 0.01
            && super::to_f32(now - self.start) < motion::time(motion::TOAST_SHIFT)
    }
}

/// The key the notification center is kept under between runs.
pub const STORAGE_KEY: &str = "canopy-notifications-v1";

/// A notification as it is kept on disk: what the center lists, and the decision it still asks
/// for when that one survives a restart.
#[derive(Debug, Serialize, Deserialize)]
struct Saved {
    kind: SavedKind,
    title: String,
    body: String,
    at: i64,
    source: Option<String>,
    offer: Option<SavedOffer>,
    // Keep writing the old GitSettings offer tag so an older app can still read the list.
    #[serde(
        default,
        deserialize_with = "read_git_review",
        skip_serializing_if = "Option::is_none"
    )]
    git_review: Option<serde_json::Value>,
    #[serde(default)]
    unread: bool,
    #[serde(default = "one")]
    count: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedGitReview {
    global: bool,
    repository: Option<String>,
    fingerprint: String,
}

/// An absent field means a legacy notice. An explicit null is present but unusable.
/// Read raw JSON here so a malformed review cannot discard neighboring notices.
fn read_git_review<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<serde_json::Value>, D::Error> {
    serde_json::Value::deserialize(deserializer).map(Some)
}

/// The count of an entry kept before notices were grouped.
fn one() -> u32 {
    1
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
enum SavedKind {
    Info,
    Success,
    Attention,
    Error,
}

/// The decisions that still mean something after a restart: an update to review or to restart
/// into does not.
#[derive(Debug, Serialize, Deserialize)]
enum SavedOffer {
    Pull(PathBuf),
    Fetch(PathBuf),
    Accounts,
    GitSettings,
    InstallGitLfs,
    InstallOpenSsh,
    InstallGnuPg,
}

impl Toasts {
    /// The center's notifications as text to keep between runs.
    pub fn to_json(&self) -> String {
        let saved: Vec<Saved> = self
            .history
            .iter()
            .map(|e| Saved {
                kind: match e.kind {
                    ToastKind::Info => SavedKind::Info,
                    ToastKind::Success => SavedKind::Success,
                    ToastKind::Attention => SavedKind::Attention,
                    ToastKind::Error => SavedKind::Error,
                },
                title: e.title.clone(),
                body: e.body.clone(),
                at: e.at,
                source: e.source.clone(),
                count: e.count,
                unread: e.unread
                    || (matches!(
                        e.offer,
                        Some(
                            Offer::Pull(_)
                                | Offer::Fetch(_)
                                | Offer::Accounts
                                | Offer::GitSettings
                                | Offer::GitReview(_)
                                | Offer::InstallGitLfs
                                | Offer::InstallOpenSsh
                                | Offer::InstallGnuPg
                        )
                    ) && self.items.iter().any(|t| t.id == e.id)),
                offer: match &e.offer {
                    Some(Offer::Pull(path)) => Some(SavedOffer::Pull(path.clone())),
                    Some(Offer::Fetch(path)) => Some(SavedOffer::Fetch(path.clone())),
                    Some(Offer::Accounts) => Some(SavedOffer::Accounts),
                    Some(Offer::GitSettings | Offer::GitReview(_)) => Some(SavedOffer::GitSettings),
                    Some(Offer::InstallGitLfs) => Some(SavedOffer::InstallGitLfs),
                    Some(Offer::InstallOpenSsh) => Some(SavedOffer::InstallOpenSsh),
                    Some(Offer::InstallGnuPg) => Some(SavedOffer::InstallGnuPg),
                    Some(Offer::ReviewUpdate | Offer::Restart(_) | Offer::Undo { .. }) | None => {
                        None
                    }
                },
                git_review: match &e.offer {
                    Some(Offer::GitReview(review)) => Some(review.save()),
                    _ => None,
                },
            })
            .collect();
        serde_json::to_string(&saved).unwrap_or_default()
    }

    /// Puts back the center and its unread state. Legacy entries without that state are read;
    /// text that does not parse is ignored.
    pub fn restore_json(&mut self, json: &str) {
        let Ok(saved) = serde_json::from_str::<Vec<Saved>>(json) else {
            return;
        };
        self.history.clear();
        for s in saved.into_iter().take(HISTORY) {
            self.next += 1;
            self.history.push_back(Entry {
                id: self.next,
                kind: match s.kind {
                    SavedKind::Info => ToastKind::Info,
                    SavedKind::Success => ToastKind::Success,
                    SavedKind::Attention => ToastKind::Attention,
                    SavedKind::Error => ToastKind::Error,
                },
                title: s.title,
                body: s.body,
                at: s.at,
                source: s.source,
                unread: s.unread,
                count: s.count.max(1),
                help: None,
                offer: s.offer.map(|o| match o {
                    SavedOffer::Pull(path) => Offer::Pull(path),
                    SavedOffer::Fetch(path) => Offer::Fetch(path),
                    SavedOffer::Accounts => Offer::Accounts,
                    SavedOffer::GitSettings => s.git_review.map_or(Offer::GitSettings, |review| {
                        Offer::GitReview(GitReview::restore(review))
                    }),
                    SavedOffer::InstallGitLfs => Offer::InstallGitLfs,
                    SavedOffer::InstallOpenSsh => Offer::InstallOpenSsh,
                    SavedOffer::InstallGnuPg => Offer::InstallGnuPg,
                }),
            });
        }
        self.count_unread();
    }

    fn count_unread(&mut self) {
        self.unread = self.history.iter().filter(|e| e.unread).count();
        self.unread_errors = self
            .history
            .iter()
            .filter(|e| e.unread && e.kind == ToastKind::Error)
            .count();
    }

    fn mark_unread(&mut self, id: u64) {
        if let Some(entry) = self.history.iter_mut().find(|e| e.id == id) {
            entry.unread = true;
        }
        self.count_unread();
    }

    /// Whether Settings is open; hide offers that only open Settings.
    pub fn set_settings_open(&mut self, open: bool) {
        self.settings_open = open;
    }

    /// Applies new card filters immediately; hidden cards remain in the notification center.
    pub fn set_prefs(&mut self, prefs: NotificationPrefs) {
        self.prefs = prefs;
        self.items.retain(|item| prefs.shows(item.topic));
        self.places
            .retain(|(id, _)| self.items.iter().any(|item| item.id == *id));
    }

    /// How many cards are on screen and how many rows the center holds, for tests elsewhere.
    #[cfg(test)]
    pub(crate) fn counts(&self) -> (usize, usize) {
        (self.items.len(), self.history.len())
    }

    /// Notifies: into the center, and as a card when its topic shows as one.
    pub fn push(
        &mut self,
        ctx: &egui::Context,
        kind: ToastKind,
        topic: Topic,
        title: impl Into<String>,
        body: impl Into<String>,
    ) {
        self.push_for(ctx, kind, topic, title, body, None);
    }

    /// A repository notice keeps the recovery it offers (a pull) attached to that repository.
    pub fn push_for(
        &mut self,
        ctx: &egui::Context,
        kind: ToastKind,
        topic: Topic,
        title: impl Into<String>,
        body: impl Into<String>,
        repo: Option<&Path>,
    ) {
        let title = title.into();
        let body = body.into();
        let (help, offer) = recovery(kind, &title, &body, repo);
        let source = repo
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned());
        self.notify(ctx, kind, topic, title, body, help, offer, source, true);
    }

    /// A force push that Git stopped because the remote branch is not where the last fetch saw
    /// it. Nothing was pushed; fetching and looking is the way on, so the card offers the fetch.
    pub fn push_force_push_stopped(
        &mut self,
        ctx: &egui::Context,
        title: impl Into<String>,
        body: impl Into<String>,
        repo: &Path,
        pin: Pin,
    ) {
        let source = repo
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        self.notify(
            ctx,
            ToastKind::Error,
            Topic::Error,
            title.into(),
            body.into(),
            Some(stale_help(pin)),
            Some(Offer::Fetch(repo.to_path_buf())),
            source,
            true,
        );
    }

    /// Like [`Self::push_for`] for work the user did not start (an automatic fetch failing):
    /// the center and the bell hold it, and no card interrupts.
    pub fn push_quiet_for(
        &mut self,
        ctx: &egui::Context,
        kind: ToastKind,
        topic: Topic,
        title: impl Into<String>,
        body: impl Into<String>,
        repo: &Path,
    ) {
        let title = title.into();
        let body = body.into();
        let (help, offer) = recovery(kind, &title, &body, Some(repo));
        let source = repo
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        self.notify(ctx, kind, topic, title, body, help, offer, source, false);
    }

    /// Like [`Self::push_for`] for what no repository and no action of the user's caused (what a
    /// start's cleanup found): the center and the bell hold it, and no card interrupts.
    pub fn push_quiet(
        &mut self,
        ctx: &egui::Context,
        kind: ToastKind,
        topic: Topic,
        title: impl Into<String>,
        body: impl Into<String>,
    ) {
        let title = title.into();
        let body = body.into();
        let (help, offer) = recovery(kind, &title, &body, None);
        self.notify(ctx, kind, topic, title, body, help, offer, None, false);
    }

    /// [`Self::push_quiet`], and only when the center does not already hold the same words: the
    /// same finding at every start is one notice.
    pub fn push_quiet_once(
        &mut self,
        ctx: &egui::Context,
        kind: ToastKind,
        topic: Topic,
        title: &str,
        body: &str,
    ) {
        if !self.holds(title, body) {
            self.push_quiet(ctx, kind, topic, title, body);
        }
    }

    /// Like [`Self::push_quiet_for`] (an Info notice), and only when the center does not already
    /// hold the same words: the same leftover files found on every open are one notice.
    pub fn push_quiet_once_for(
        &mut self,
        ctx: &egui::Context,
        topic: Topic,
        title: &str,
        body: &str,
        repo: &Path,
    ) {
        if !self.holds(title, body) {
            self.push_quiet_for(ctx, ToastKind::Info, topic, title, body, repo);
        }
    }

    /// Whether the center holds a notice with exactly these words.
    fn holds(&self, title: &str, body: &str) -> bool {
        self.history
            .iter()
            .any(|e| e.title == title && e.body == body)
    }

    /// Notifies with a decision to make: the card shows buttons for it for a decision's time
    /// (`DECISION_SECONDS`), and the center offers it until it is made or declined.
    pub fn push_offer(
        &mut self,
        ctx: &egui::Context,
        kind: ToastKind,
        topic: Topic,
        title: impl Into<String>,
        body: impl Into<String>,
        offer: Offer,
    ) {
        self.notify(
            ctx,
            kind,
            topic,
            title.into(),
            body.into(),
            None,
            Some(offer),
            None,
            true,
        );
    }

    /// An operation that worked and can be undone: the card and the center offer that while it
    /// applies. Nothing waits on the user, so it stays no longer than another outcome and is not
    /// counted on the bell.
    #[expect(
        clippy::too_many_arguments,
        reason = "a notification about a repository, with the operation it offers to undo"
    )]
    pub fn push_undoable(
        &mut self,
        ctx: &egui::Context,
        kind: ToastKind,
        topic: Topic,
        title: String,
        body: String,
        repo: &Path,
        id: u64,
    ) {
        let source = repo
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        let offer = Offer::Undo {
            repo: repo.to_path_buf(),
            id,
        };
        self.notify(
            ctx,
            kind,
            topic,
            title,
            body,
            None,
            Some(offer),
            source,
            true,
        );
    }

    /// Takes the undo offers back that `applies` (by repository and operation) says no to.
    pub fn retain_undo(&mut self, applies: impl Fn(&Path, u64) -> bool) {
        let withdraw = |offer: &mut Option<Offer>| {
            offer.take_if(|offer| matches!(offer, Offer::Undo { repo, id } if !applies(repo, *id)));
        };
        for toast in &mut self.items {
            withdraw(&mut toast.offer);
        }
        for entry in &mut self.history {
            withdraw(&mut entry.offer);
        }
    }

    /// Takes back the Git settings notices that a new reading of `repo`'s configuration shows are
    /// out of date: those about `repo` and, when no value of its own hides a shared one (`shared`),
    /// those about the shared configuration. `now` is what the reading found, if anything; the
    /// notice that already says it stays.
    pub fn withdraw_git_reviews(&mut self, repo: &Path, shared: bool, now: Option<&GitReview>) {
        let outdated = |offer: &Option<Offer>| {
            let Some(Offer::GitReview(held)) = offer else {
                return false;
            };
            let concerned = match &held.target {
                GitReviewTarget::Global => shared,
                GitReviewTarget::Repository(_) | GitReviewTarget::RestoredRepository(_) => {
                    held.target.matches_repository(repo)
                }
                GitReviewTarget::Unavailable => false,
            };
            concerned && now.is_none_or(|now| !held.same_findings(now))
        };
        self.items.retain(|toast| !outdated(&toast.offer));
        self.history.retain(|entry| !outdated(&entry.offer));
        self.count_unread();
    }

    /// Keeps one missing-program notice while the center still holds it, including after restart.
    pub fn push_missing_tool(
        &mut self,
        ctx: &egui::Context,
        title: String,
        body: String,
        repo: &Path,
        guide: Option<canopy_core::ToolGuide>,
    ) {
        let offer = guide.map(|guide| match guide {
            canopy_core::ToolGuide::GitLfs => Offer::InstallGitLfs,
            canopy_core::ToolGuide::OpenSsh => Offer::InstallOpenSsh,
            canopy_core::ToolGuide::GnuPg => Offer::InstallGnuPg,
        });
        let source = repo
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        // The title names the program, so one notice stands for every repository that needs it.
        if self
            .history
            .iter()
            .any(|entry| entry.kind == ToastKind::Attention && entry.title == title)
        {
            return;
        }
        self.notify(
            ctx,
            ToastKind::Attention,
            Topic::Attention,
            title,
            body,
            None,
            offer,
            source,
            true,
        );
    }

    /// Like [`Self::push_offer`] (an Info notice), about `repo`, and only when the center does not already hold
    /// the same notice (one kept from an earlier run included): the same words from several
    /// repositories, as one global git setting makes, are one notice.
    pub fn push_offer_for(
        &mut self,
        ctx: &egui::Context,
        topic: Topic,
        title: &str,
        body: String,
        offer: Offer,
        repo: &Path,
    ) {
        let source = repo
            .file_name()
            .map(|name| name.to_string_lossy().into_owned());
        if let Some(held) = self.history.iter_mut().find(|e| {
            // Git summaries may hide different findings, and two repositories may
            // have the same basename. Match the complete identity for these offers.
            let same_review = match (&e.offer, &offer) {
                (Some(Offer::GitReview(left)), Offer::GitReview(right)) => {
                    left.same_findings(right)
                }
                (Some(Offer::GitReview(_)), _) | (_, Offer::GitReview(_)) => false,
                _ => true,
            };
            e.title == title && e.body == body && same_review
        }) {
            // The same words from another repository are about none of them in particular.
            if held.source != source {
                held.source = None;
            }
            return;
        }
        self.notify(
            ctx,
            ToastKind::Info,
            topic,
            title.into(),
            body,
            None,
            Some(offer),
            source,
            true,
        );
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "the one place every kind of notification comes together"
    )]
    fn notify(
        &mut self,
        ctx: &egui::Context,
        kind: ToastKind,
        topic: Topic,
        title: String,
        body: String,
        help: Option<&'static str>,
        offer: Option<Offer>,
        source: Option<String>,
        interrupts: bool,
    ) {
        let left = lifetime(
            kind,
            offer.as_ref().is_some_and(Offer::waits),
            &title,
            card_text(kind, &body, help).body.as_deref(),
        );
        // Long enough to notice a mistake and take it back.
        let left = match offer {
            Some(Offer::Undo { .. }) => left.max(INFO_SECONDS.1),
            _ => left,
        };
        self.next += 1;
        let at = jiff::Timestamp::now().as_second();
        // The same notice again, straight after itself and from the same repository (a fetch
        // that found nothing, ten times), is one row with a count and the latest time.
        // A decision collapses only into the same decision, and only for an error, which counts
        // the same failure rather than replacing a pending choice.
        let repeated = self.history.front_mut().filter(|e| {
            e.kind == kind
                && e.title == title
                && e.body == body
                && e.source == source
                && e.offer == offer
                && (offer.is_none() || kind == ToastKind::Error)
        });
        // A notice that repeats while its card is still on screen (Fetch clicked four times)
        // adds no second card: the row counts it and the card stays up for the new one's time.
        // Once the card is gone (dismissed or expired), the next occurrence, a retry for
        // example, raises one again.
        let shown = repeated
            .as_ref()
            .and_then(|e| self.items.iter_mut().find(|t| t.id == e.id));
        let again = shown.is_some();
        if let Some(t) = shown {
            t.left = t.left.max(left);
        }
        let card = interrupts && self.prefs.shows(topic) && !self.center_open && !again;
        let unread = !card && !again && topic.counts() && !self.center_open;
        if let Some(entry) = repeated {
            entry.count = entry.count.saturating_add(1);
            entry.at = at;
            if !again {
                entry.id = self.next;
            }
            entry.unread |= unread;
        } else {
            self.history.push_front(Entry {
                id: self.next,
                kind,
                title: title.clone(),
                body: body.clone(),
                at,
                source,
                help,
                offer: offer.clone(),
                unread,
                count: 1,
            });
        }
        self.history.truncate(HISTORY);
        self.count_unread();
        if !card {
            tracing::debug!(title = %title, ?topic, "notification kept for the center");
            ctx.request_repaint();
            return;
        }
        self.items.push(Toast {
            id: self.next,
            kind,
            topic,
            title,
            body,
            born: ctx.input(|i| i.time),
            left,
            help,
            offer,
            folded: false,
            seen: false,
        });
        if self.items.len() > 5 {
            // Evict an older card, never the one that just arrived. Prefer an older routine
            // card to an error or what waits on the user, and those to an unanswered decision.
            let older = &self.items[..self.items.len() - 1];
            let waits = |t: &Toast| t.offer.as_ref().is_some_and(Offer::waits);
            let oldest = older
                .iter()
                .position(|t| {
                    !waits(t) && !matches!(t.kind, ToastKind::Error | ToastKind::Attention)
                })
                .or_else(|| older.iter().position(|t| !waits(t)))
                .unwrap_or(0);
            let gone = self.items.remove(oldest);
            if gone.offer.as_ref().is_some_and(Offer::waits) {
                // Not made: it waits in the center, counted on the bell as when it runs out.
                tracing::warn!(title = %gone.title, "a sixth decision pushed out the oldest card");
                self.mark_unread(gone.id);
            } else if !gone.seen && gone.topic.counts() {
                // Never on screen: the bell counts it, as it would without a card.
                self.mark_unread(gone.id);
            }
        }
        ctx.request_repaint();
    }

    /// Draws the toasts and expires old ones; returns the offers taken on a card or in the
    /// notification center.
    pub fn show(&mut self, ctx: &egui::Context) -> Vec<Offer> {
        let chosen = std::mem::take(&mut self.chosen);
        let mut actions = self.show_cards(ctx);
        actions.extend(chosen);
        actions
    }

    fn show_cards(&mut self, ctx: &egui::Context) -> Vec<Offer> {
        // The bell takes this in the frame after the click, or nobody does: the center never
        // opens later by itself.
        self.open_center = false;
        // Taken every frame, cards or not: a view asks again each frame its row shows.
        let clear = ctx
            .data_mut(|d| d.remove_temp::<KeepClear>(keep_clear_id()))
            .unwrap_or_default();
        let now = ctx.input(|i| i.time);
        // The timers wait while the pointer is on the stack or the window is in the background.
        let hovered = ctx.input(|i| i.pointer.hover_pos()).is_some_and(|at| {
            ctx.memory(|m| m.area_rect(Id::new("notifications")))
                .is_some_and(|r| r.contains(at))
        });
        let focused = ctx.input(|i| i.viewport().focused).unwrap_or(true);
        let paused = hovered || self.focus_held || !focused;
        let elapsed = self.ticked.map_or(0.0, |t| (now - t).max(0.0));
        self.ticked = Some(now);
        if !paused {
            for t in self.items.iter_mut().filter(|t| !t.folded) {
                t.left -= elapsed;
            }
        }
        // A decision nobody made waits in the center, counted on the bell.
        let undecided: Vec<_> = self
            .items
            .iter()
            .filter(|t| t.left <= 0.0 && t.offer.as_ref().is_some_and(Offer::waits))
            .map(|t| t.id)
            .collect();
        for id in undecided {
            self.mark_unread(id);
        }
        self.items.retain(|t| t.left > 0.0);
        self.focus_held = false;
        if self.items.is_empty() {
            self.places.clear();
            return Vec::new();
        }
        let mut actions = Vec::new();
        let m = theme::metrics();
        let screen = ctx.content_rect();
        let mut dismiss = None;
        let mut taken = None;
        let mut cards = Vec::with_capacity(self.items.len());
        // Bottom-right, 16 from the window's right edge and above the status bar, and above a
        // view's row of actions the stack would cover.
        let width = m
            .toast_width
            .min((screen.width() - 2.0 * theme::XL).max(0.0));
        let mut corner = screen.right_bottom() - vec2(theme::LG, m.status_bar_height + theme::LG);
        // Where the stack would be, as tall as it was last frame.
        let height = ctx
            .memory(|mem| mem.area_rect(Id::new("notifications")))
            .map_or(0.0, |r| r.height());
        let columns = egui::Rangef::new(corner.x - width, corner.x);
        let rows = egui::Rangef::new(corner.y - height, corner.y);
        for row in clear.0 {
            if row.x_range().intersection(columns).span() > 0.0
                && row.y_range().intersection(rows).span() >= 0.0
            {
                corner.y = corner.y.min(row.min.y - theme::LG);
            }
        }
        let lift = screen.right_bottom().y - m.status_bar_height - theme::LG - corner.y;
        // What each card says, newest first, and how many of them fit.
        let settings_open = self.settings_open;
        let asks = |t: &Toast| {
            t.offer
                .as_ref()
                .is_some_and(|o| !(settings_open && o.opens_git_settings()))
        };
        let texts: Vec<Option<String>> = self
            .items
            .iter()
            .map(|t| {
                let text = card_text(t.kind, &t.body, t.help).body?;
                let about = (t.kind, t.help, t.offer.as_ref());
                Some(said(ctx, &text, about, text_width(width)).0.into_owned())
            })
            .collect();
        // The cards with something to do come first, each part newest first.
        let mut order: Vec<usize> = (0..self.items.len()).rev().collect();
        order.sort_by_key(|&index| !asks(&self.items[index]));
        let heights: Vec<f32> = order
            .iter()
            .map(|&index| {
                let t = &self.items[index];
                card_height(ctx, width, texts[index].as_deref(), asks(t))
            })
            .collect();
        let cap = (room_above_status_bar(screen.height()) - lift) * STACK_SHARE;
        let named = names_fit(&heights, cap);
        let shown = cards_that_fit(heights.into_iter(), cap, named);
        let (shown, folded) = order.split_at(shown);
        for (index, t) in self.items.iter_mut().enumerate() {
            t.folded = folded.contains(&index);
            t.seen |= !t.folded;
        }
        let failures = folded
            .iter()
            .any(|&index| self.items[index].kind == ToastKind::Error);
        let mut open_center = false;
        egui::Area::new(Id::new("notifications"))
            .order(Order::Tooltip)
            .pivot(Align2::RIGHT_BOTTOM)
            .fixed_pos(corner)
            .interactable(true)
            .show(ctx, |ui| {
                ui.set_width(width);
                // An Area begins with its previous frame's size. Do not feed that shrunken
                // height back into the scroll viewport: arrivals and disclosures must grow.
                let max_height = (room_above_status_bar(screen.height()) - lift).max(0.0);
                ui.set_max_height(max_height);
                ui.spacing_mut().item_spacing.y = theme::SM;
                ui.spacing_mut().scroll = theme::solid_scroll();
                egui::ScrollArea::vertical()
                    .id_salt("notification-stack")
                    .auto_shrink([false, true])
                    .min_scrolled_height(0.0)
                    .max_height(max_height)
                    .show(ui, |ui| {
                        for (index, t) in shown.iter().map(|&index| (index, &self.items[index])) {
                            let offer = t.offer.as_ref().filter(|_| asks(t));
                            // Toasts that arrived together enter one after another.
                            let stagger = self.items[..index]
                                .iter()
                                .rev()
                                .take_while(|o| t.born - o.born < f64::from(motion::TOAST_STAGGER))
                                .count();
                            let tone = card_tone(t.kind);
                            let mut card =
                                ToastCard::new(Id::new(("notification", t.id)), tone, &t.title)
                                    .born(t.born)
                                    .stagger(u8::try_from(stagger).unwrap_or(u8::MAX))
                                    .clickable(offer.is_none());
                            if let Some(body) = texts[index].as_deref() {
                                card = card.body(body);
                            }
                            if let Some(offer) = offer {
                                card = card.choice(offer.choice());
                            }
                            let layer = ui.layer_id();
                            let start = overlay::next_shape(ctx, layer);
                            let shown = ui.push_id(t.id, |ui| card.show(ui));
                            let out = shown.inner;
                            cards.push((
                                t.id,
                                layer,
                                start,
                                overlay::next_shape(ctx, layer),
                                shown.response.rect,
                            ));
                            // Declined, the decision stays in the center for later.
                            self.focus_held |= out.focused;
                            if out.declined || out.clicked {
                                dismiss = Some(t.id);
                            }
                            if out.confirmed
                                && let Some(offer) = offer
                            {
                                actions.push(offer.clone());
                                dismiss = Some(t.id);
                                taken = Some(t.id);
                            }
                        }
                        if named && !folded.is_empty() {
                            let rows = folded.iter().map(|&index| &self.items[index]);
                            let (clicked, focused) = fold_rows(ui, rows);
                            open_center = clicked;
                            self.focus_held |= focused;
                        } else if !folded.is_empty() {
                            let button = fold_button(ui, folded.len(), failures);
                            open_center = button.clicked();
                            self.focus_held |= button.has_focus();
                        }
                    });
            });
        if open_center {
            self.open_center = true;
            ctx.request_repaint();
        }
        self.slide(ctx, now, corner.y, &cards);
        if let Some(id) = dismiss {
            self.items.retain(|t| t.id != id);
        }
        if let Some(id) = taken {
            self.history.retain(|e| e.id != id);
        }
        // Wake when the next toast expires; nothing repaints in between, and nothing expires
        // while paused (leaving the stack or focusing the window repaints).
        if !paused
            && let Some(next) = self
                .items
                .iter()
                .filter(|t| !t.folded)
                .map(|t| t.left)
                .filter(|left| left.is_finite())
                .reduce(f64::min)
        {
            ctx.request_repaint_after(Duration::from_secs_f64(next.max(0.0)));
        }
        actions
    }

    /// Moves each card from where it was towards where the stack, which ends at `bottom`, now puts
    /// it: a card whose
    /// neighbour left (or arrived beneath it) slides into its new place instead of jumping.
    fn slide(
        &mut self,
        ctx: &egui::Context,
        now: f64,
        bottom: f32,
        cards: &[(
            u64,
            egui::LayerId,
            egui::layers::ShapeIdx,
            egui::layers::ShapeIdx,
            egui::Rect,
        )],
    ) {
        let mut places = Vec::with_capacity(cards.len());
        let mut moving = false;
        for &(id, layer, start, end, rect) in cards {
            let to = bottom - rect.top();
            let slide = match self.places.iter().find(|(i, _)| *i == id) {
                Some((_, s)) if (s.to - to).abs() > 0.5 => Slide {
                    from: s.at(now),
                    to,
                    start: now,
                },
                Some((_, s)) => Slide { to, ..*s },
                // A new card enters by itself (from the right); it does not slide.
                None => Slide {
                    from: to,
                    to,
                    start: now,
                },
            };
            let shown = slide.at(now);
            if (shown - to).abs() > 0.01 {
                // Further from the bottom than its place: drawn higher, by the difference.
                overlay::transform_range(
                    ctx,
                    layer,
                    start,
                    end,
                    TSTransform::from_translation(vec2(0.0, to - shown)),
                );
            }
            moving |= slide.moving(now);
            places.push((id, slide));
        }
        self.places = places;
        if moving {
            ctx.request_repaint();
        }
    }
}

/// How many of the cards, `heights` tall from the first, the stack shows within `cap`: always
/// the first, then each that leaves room for what stands for the others ([`fold_height`]) while
/// any is left out.
fn cards_that_fit(heights: impl ExactSizeIterator<Item = f32>, cap: f32, named: bool) -> usize {
    let count = heights.len();
    let mut used = 0.0;
    for (index, height) in heights.enumerate() {
        used += height + if index > 0 { theme::SM } else { 0.0 };
        let fold = if index + 1 < count {
            theme::SM + fold_height(count - index - 1, named)
        } else {
            0.0
        };
        if index > 0 && used + fold > cap {
            return index;
        }
    }
    count
}

/// Whether the first card and a row for each of the others stay within `cap`. More of them are
/// counted, not named: a card and its rows would cover the work under them.
fn names_fit(heights: &[f32], cap: f32) -> bool {
    heights.split_first().is_none_or(|(first, rest)| {
        rest.is_empty() || first + theme::SM + fold_height(rest.len(), true) <= cap
    })
}

/// The cards that do not fit, by name under the ones that do: each opens the notification center,
/// which has what it says. Returns whether one was clicked and whether one has the focus.
fn fold_rows<'a>(ui: &mut Ui, folded: impl Iterator<Item = &'a Toast>) -> (bool, bool) {
    let p = theme::palette(ui.ctx());
    let m = theme::metrics();
    let (mut clicked, mut focused) = (false, false);
    let pad = egui::Margin::same(super::points_i8(FOLD_PAD));
    overlay::floating(ui, overlay::Layer::Toast, pad, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        for t in folded {
            let (glyph, color) = center_glyph(t.kind, p);
            let row = ListRow::new(("notification-folded", t.id))
                .label(t.title.as_str())
                .tooltip("Open the notification center")
                .indent(m.icon_md + theme::SM)
                .show_with(ui, |row, painter| {
                    painter.text(
                        egui::pos2(row.content.left(), row.rect.center().y),
                        Align2::LEFT_CENTER,
                        glyph,
                        egui::FontId::proportional(m.icon_md),
                        color,
                    );
                });
            clicked |= row.clicked();
            focused |= row.has_focus();
        }
    });
    (clicked, focused)
}

/// What stands for the cards that do not fit in a window too short to name them: it opens the
/// notification center, which has them all. The danger glyph says that a failure is among them.
fn fold_button(ui: &mut Ui, folded: usize, failures: bool) -> egui::Response {
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        let pad = egui::Margin::same(super::points_i8(FOLD_PAD));
        overlay::floating(ui, overlay::Layer::Toast, pad, |ui| {
            let mut button = Button::new(format!("{} more", number_format::count(ui, folded)))
                .ghost()
                .size(Size::Sm)
                .tooltip("Open the notification center")
                .id_salt("notifications-more");
            button = if failures {
                button.icon(icon::WARNING_CIRCLE).icon_tone(Tone::Danger)
            } else {
                button.icon(icon::BELL)
            };
            button.show(ui)
        })
        .inner
    })
    .inner
}

/// What the bell's badge keeps to the edge of the window and the bar's seam.
const BADGE_CLEAR: f32 = 3.0;

/// Where the bell's badge goes: over the button's top right corner, clear of the edges of `clip`.
fn badge_origin(button: egui::Rect, size: egui::Vec2, clip: egui::Rect) -> egui::Pos2 {
    let at = button.right_top() + vec2(-size.x * 0.4, -size.y * 0.3);
    egui::pos2(
        at.x.min(clip.right() - size.x - BADGE_CLEAR)
            .max(clip.left()),
        at.y.max(clip.top() + BADGE_CLEAR)
            .min(clip.bottom() - size.y),
    )
}

impl Toasts {
    /// The status bar's bell, with the count of unseen notifications that need the user, and the
    /// notification center it opens. Returns whether the user asked for the notification
    /// settings.
    pub fn bell(&mut self, ui: &mut Ui) -> KitResponse<bool> {
        let unread = self.unread;
        let (glyph, name) = match (self.prefs.cards, unread) {
            (false, 0) => (icon::BELL_SLASH, "Notifications (cards off)".to_owned()),
            (false, n) => (
                icon::BELL_SLASH,
                format!("Notifications (cards off), {n} unread"),
            ),
            (true, 0) => (icon::BELL, "Notifications".to_owned()),
            (true, n) => (icon::BELL, format!("Notifications, {n} unread")),
        };
        let response = IconButton::new(glyph, name)
            .size(Size::Xs)
            .active(self.center_open)
            .id_salt("notification-center")
            .show(ui);
        if let Some(badge) = self.bell_badge() {
            let size = badge.measure(ui);
            let at = badge_origin(response.rect, size, ui.clip_rect());
            badge.paint(ui, egui::Rect::from_min_size(at, size));
        }
        let mut settings = false;
        let popover = Popover::new("notification-center", &response)
            .gap(theme::MD)
            .width(CENTER_WIDTH);
        let popover_id = popover.id();
        if std::mem::take(&mut self.open_center) {
            egui::Popup::open_id(ui.ctx(), popover_id);
        }
        let chosen = self.chosen.len();
        let shown = popover.show(|ui| settings = self.center(ui));
        // What these open (Settings, a pull) takes over; the center would linger behind it.
        let leave = settings || self.chosen.len() > chosen;
        if leave {
            egui::Popup::close_id(ui.ctx(), popover_id);
        }
        self.center_open = shown.is_some() && !leave;
        if self.center_open {
            for entry in &mut self.history {
                entry.unread = false;
            }
            self.count_unread();
            // What is open in the center needs no card as well.
            self.items.clear();
        }
        KitResponse {
            response,
            value: settings,
        }
    }

    /// The bell's count: `danger` when one of the unread notifications is an error, else the
    /// accent.
    fn bell_badge(&self) -> Option<Badge> {
        if self.unread == 0 {
            return None;
        }
        let meaning = if self.unread_errors > 0 {
            Meaning::UnreadErrors
        } else {
            Meaning::Unread
        };
        Some(
            meaning
                .badge(super::kit::chip::count_text(self.unread))
                .mono()
                .strong(),
        )
    }

    /// The notification center's content; returns whether the settings link was clicked.
    fn center(&mut self, ui: &mut Ui) -> bool {
        let p = theme::palette(ui.ctx());
        let m = theme::metrics();
        let mut settings = false;
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Notifications")
                    .size(m.body_size)
                    .family(theme::semibold())
                    .color(p.text),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if IconButton::new(icon::GEAR_SIX, "Notification settings")
                    .size(Size::Xs)
                    .show(ui)
                    .clicked()
                {
                    settings = true;
                }
                if !self.history.is_empty()
                    && Button::new("Clear all")
                        .ghost()
                        .size(Size::Xs)
                        .show(ui)
                        .clicked()
                {
                    self.history.clear();
                }
            });
        });
        ui.add_space(theme::SM);
        if self.history.is_empty() {
            ui.add_space(theme::LG);
            ui.vertical_centered(|ui| {
                crate::views::commit_detail::without_icons(
                    ui.label(
                        RichText::new(icon::BELL)
                            .size(m.icon_lg)
                            .color(p.text_faint),
                    ),
                );
                ui.add_space(theme::XS);
                ui.label(
                    RichText::new("No notifications yet")
                        .size(m.meta_size)
                        .color(p.text_dim),
                );
            });
            ui.add_space(theme::LG);
            return settings;
        }
        let now = jiff::Timestamp::now().as_second();
        let mut gone = None;
        let ground = theme::surfaces(ui.ctx()).overlay;
        let divider = theme::mix(ground, p.text, 0.08);
        // The bar keeps its own room beside the rows, so it never covers a dismiss button.
        ui.spacing_mut().scroll = theme::solid_scroll();
        let used = ui.cursor().top() - ui.min_rect().top();
        let list_height = center_list_height(ui.ctx(), used);
        let list = egui::ScrollArea::vertical()
            .id_salt("notification-center-list")
            .max_height(list_height)
            .min_scrolled_height(list_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let settings_open = self.settings_open;
                for (index, e) in self.history.iter().enumerate() {
                    if index > 0 {
                        // The same quiet hairline in every theme, contrast included: rows part
                        // by space first, the line only steadies the eye.
                        ui.add_space(theme::SM);
                        let (line, _) = ui.allocate_exact_size(
                            vec2(ui.available_width(), 1.0),
                            egui::Sense::hover(),
                        );
                        ui.painter().hline(
                            line.x_range(),
                            line.center().y,
                            egui::Stroke::new(1.0, divider),
                        );
                        ui.add_space(theme::SM);
                    }
                    let (glyph, color) = center_glyph(e.kind, p);
                    ui.push_id(e.id, |ui| {
                        ui.horizontal_top(|ui| {
                            ui.spacing_mut().item_spacing.x = COLUMN_GAP;
                            // The card's glyph, centred on the title's line once it is laid out.
                            let (slot, _) = ui.allocate_exact_size(
                                vec2(m.icon_toast, m.icon_toast),
                                egui::Sense::hover(),
                            );
                            let painter = ui.painter().clone();
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = TITLE_GAP;
                                // Rows as tall as their content, so the body follows the title
                                // as on a card.
                                ui.spacing_mut().interact_size.y = 0.0;
                                let mut job = egui::text::LayoutJob::default();
                                job.append(
                                    &e.title,
                                    0.0,
                                    egui::TextFormat::simple(
                                        egui::FontId::new(m.body_size, theme::semibold()),
                                        p.text,
                                    ),
                                );
                                if e.count > 1 {
                                    // How many times it came, in the dim
                                    // text after the title.
                                    job.append(
                                        &format!(
                                            "  {}×",
                                            number_format::in_view(ui).integer(i128::from(e.count)),
                                        ),
                                        0.0,
                                        egui::TextFormat::simple(
                                            egui::FontId::proportional(m.meta_size),
                                            p.text_faint,
                                        ),
                                    );
                                }
                                let when = super::widgets::relative_time(e.at, now);
                                let when = match &e.source {
                                    Some(source) => format!("{source}  ·  {when}"),
                                    None => when,
                                };
                                let time = |ui: &mut Ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&when)
                                                .size(m.meta_size)
                                                .color(p.text_faint),
                                        )
                                        .wrap(),
                                    )
                                    .kit_tooltip(super::widgets::full_date(
                                        e.at,
                                        local_offset_minutes(e.at),
                                    ))
                                    .show();
                                };
                                let mut inline = false;
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::TOP),
                                    |ui| {
                                        if IconButton::new(icon::X, "Dismiss notification")
                                            .size(Size::Xs)
                                            .id_salt(("dismiss", e.id))
                                            .show(ui)
                                            .clicked()
                                        {
                                            gone = Some(e.id);
                                        }
                                        // Keep the repository and time together below a long title.
                                        let available = ui.available_width();
                                        let title = painter.layout_job(job.clone());
                                        let stamp = painter.layout_no_wrap(
                                            when.clone(),
                                            egui::FontId::proportional(m.meta_size),
                                            p.text_faint,
                                        );
                                        inline = e.source.is_none()
                                            && title.size().x + stamp.size().x + COLUMN_GAP
                                                <= available;
                                        if inline {
                                            time(ui);
                                        }
                                        let label = ui
                                            .allocate_ui_with_layout(
                                                vec2(ui.available_width(), 0.0),
                                                egui::Layout::top_down(egui::Align::Min),
                                                |ui| ui.add(egui::Label::new(job).wrap()),
                                            )
                                            .inner;
                                        painter.text(
                                            egui::pos2(
                                                slot.center().x,
                                                label.rect.top()
                                                    + title
                                                        .rows
                                                        .first()
                                                        .map_or(m.body_size * 0.5, |r| {
                                                            r.rect().center().y
                                                        }),
                                            ),
                                            Align2::CENTER_CENTER,
                                            glyph,
                                            egui::FontId::proportional(m.icon_toast),
                                            color,
                                        );
                                    },
                                );
                                if !inline {
                                    time(ui);
                                }
                                let body = e.body.trim();
                                // What the card says (a hint before git's own words), the full
                                // output in the tooltip.
                                let text = card_text(e.kind, &e.body, e.help);
                                if let Some(whole) = text.body.as_deref() {
                                    let about = (e.kind, e.help, e.offer.as_ref());
                                    let (shown, cut) =
                                        said(ui.ctx(), whole, about, ui.available_width());
                                    let label = body_text(ui, &shown);
                                    if cut || text.details.is_some() {
                                        // Copy gives all of it; the tooltip a screenful.
                                        let (tip, cut) = cut_chars(body, TOOLTIP_CHARS);
                                        let tip = if cut {
                                            format!("{tip}…")
                                        } else {
                                            tip.to_owned()
                                        };
                                        label.kit_tooltip(tip).show();
                                    }
                                }
                                // Only what can be done about it: the decision it asks for, and a
                                // failure's output to take elsewhere. Clear all empties the rest.
                                let copy = e.kind == ToastKind::Error;
                                let offer = e
                                    .offer
                                    .as_ref()
                                    .filter(|o| !(settings_open && o.opens_git_settings()));
                                if offer.is_none() && !copy {
                                    return;
                                }
                                ui.add_space(ACTIONS_GAP - TITLE_GAP);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = theme::XS;
                                    if let Some(offer) = offer {
                                        let choice = offer.choice();
                                        let mut confirm =
                                            Button::new(choice.confirm).primary().size(Size::Xs);
                                        if let Some(g) = choice.glyph {
                                            confirm = confirm.icon(g);
                                        }
                                        if confirm.show(ui).clicked() {
                                            self.chosen.push(offer.clone());
                                            gone = Some(e.id);
                                        }
                                        if Button::new(choice.decline)
                                            .ghost()
                                            .size(Size::Xs)
                                            .show(ui)
                                            .clicked()
                                        {
                                            gone = Some(e.id);
                                        }
                                    } else {
                                        // A ghost button's label, not its padding, lines up with
                                        // the text above.
                                        ui.add_space(-m.button_pad_x_sm);
                                    }
                                    if copy
                                        && Button::new("Copy")
                                            .ghost()
                                            .size(Size::Xs)
                                            .icon(icon::COPY)
                                            .show(ui)
                                            .clicked()
                                    {
                                        let text = if body.is_empty() {
                                            e.title.clone()
                                        } else {
                                            format!("{}\n{body}", e.title)
                                        };
                                        ui.ctx().copy_text(text);
                                    }
                                });
                            });
                        });
                    });
                }
            });
        // A row cut by the list's edge fades out, so it reads as "scroll for more".
        paint::scroll_fade(ui, &list, ground);
        if let Some(id) = gone {
            self.history.retain(|e| e.id != id);
        }
        settings
    }
}

/// The first `limit` lines of `text` that say something, with the blank lines between them,
/// and whether more followed.
fn first_lines(text: &str, limit: usize) -> (String, bool) {
    let mut kept = Vec::new();
    let mut said = 0;
    for line in text.lines() {
        if !line.trim().is_empty() {
            if said == limit {
                return (kept.join("\n").trim_end().to_owned(), true);
            }
            said += 1;
        }
        kept.push(line);
    }
    (kept.join("\n"), false)
}

/// The local zone's offset from UTC at `seconds`, in minutes.
fn local_offset_minutes(seconds: i64) -> i32 {
    jiff::Timestamp::from_second(seconds).map_or(0, |d| {
        jiff::tz::TimeZone::system().to_offset(d).seconds() / 60
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_center_cuts_a_body_by_the_lines_that_say_something() {
        assert_eq!(first_lines("a\nb", 4), ("a\nb".to_owned(), false));
        assert_eq!(
            first_lines("a\n\nb\n\nc", 3),
            ("a\n\nb\n\nc".to_owned(), false),
            "blank lines between paragraphs do not count"
        );
        assert_eq!(
            first_lines("a\n\nb\n\nc\n\nd", 3),
            ("a\n\nb\n\nc".to_owned(), true)
        );
        assert_eq!(first_lines("a\nb\nc", 2), ("a\nb".to_owned(), true));
    }

    /// #253: git's own refusals come from its credential helper, askpass or ssh, which
    /// Settings → Accounts does not set up, so they offer nothing; only the hosting API's refusal
    /// of the CLI sign-in opens Accounts.
    #[test]
    fn a_refused_git_sign_in_does_not_offer_accounts() {
        for raw in [
            "fatal: Authentication failed for 'https://github.com/o/r.git/'",
            "remote: Invalid username or token. Password authentication is not supported for Git \
             operations.\nfatal: Authentication failed for 'https://github.com/o/r.git/'",
            "remote: HTTP Basic: Access denied. If a password was provided for Git authentication, \
             the password was incorrect or you're required to use a token instead of a password.",
        ] {
            for title in ["Could not push", "Could not fetch", "Could not pull"] {
                let (help, offer) =
                    error_help(title, raw, Some(Path::new("/work/mote"))).expect("an explanation");
                assert_eq!(help, GIT_SIGN_IN_REFUSED, "{title}: {raw}");
                assert_eq!(offer, None, "{title}: {raw}");
            }
        }
        // The hosting API's refusal as `canopy_hosting::Error::Unauthorized` words it, around
        // GitHub's and GitLab's own messages and a scope refusal.
        for server in [
            "Bad credentials",
            "401 Unauthorized",
            "invalid_token: Token was revoked. You have to re-authorize from the user.",
            "Resource not accessible by personal access token",
        ] {
            let api = canopy_hosting::Error::Unauthorized(server.into()).to_string();
            let (help, offer) = error_help("Could not create the pull request", &api, None)
                .expect("an explanation");
            assert_eq!(
                help, "The host did not accept the GitHub or GitLab CLI's sign-in.",
                "{api}"
            );
            assert_eq!(offer, Some(Offer::Accounts), "{api}");
        }
    }

    /// A force push stopped as stale says what to do, offers the fetch, keeps git's text, and
    /// tells a branch that was never fetched from one that moved.
    #[test]
    fn a_stopped_force_push_offers_the_fetch_and_keeps_git_s_text() {
        let raw = " ! [rejected]        HEAD -> main (stale info)\nerror: failed to push some refs";
        let repo = Path::new("/work/mote");
        let ctx = egui::Context::default();
        let mut helps = Vec::new();
        for pin in [Pin::Tip, Pin::Absent] {
            let mut toasts = Toasts::default();
            toasts.push_force_push_stopped(&ctx, "Force push stopped", raw, repo, pin);
            let row = &toasts.history[0];
            assert_eq!(row.title, "Force push stopped");
            assert_eq!(row.offer, Some(Offer::Fetch(repo.to_path_buf())), "{pin:?}");
            assert!(
                row.body.contains("stale info"),
                "git's own text stays: {}",
                row.body
            );
            assert_eq!(toasts.items.len(), 1, "a card, not only a row");
            helps.push(row.help.expect("a hint"));
        }
        assert!(helps[0].starts_with("The remote branch is not where your last fetch saw it"));
        assert!(
            helps[1].starts_with(
                "The remote already has this branch, and your last fetch did not see it"
            ),
            "{}",
            helps[1]
        );
        assert_eq!(Offer::Fetch(repo.to_path_buf()).choice().confirm, "Fetch");
        assert_eq!(Offer::Fetch(repo.to_path_buf()).choice().decline, "Not now");
        assert_eq!(
            error_help("Could not force push", raw, Some(repo)),
            None,
            "only the stopped push, which knows what it was pinned to, explains it"
        );
    }

    /// The fetch a stopped force push offers survives a restart like the pull offer does.
    #[test]
    fn the_fetch_offer_of_a_stopped_force_push_survives_a_restart() {
        let ctx = egui::Context::default();
        let repo = Path::new("/work/mote");
        let mut toasts = Toasts::default();
        toasts.push_force_push_stopped(&ctx, "Force push stopped", "(stale info)", repo, Pin::Tip);
        let mut restored = Toasts::default();
        restored.restore_json(&toasts.to_json());
        assert_eq!(
            restored.history[0].offer,
            Some(Offer::Fetch(repo.to_path_buf()))
        );
        assert!(restored.history[0].unread, "the decision is still waiting");
    }

    #[test]
    fn ssh_publickey_failure_does_not_guess_why_sign_in_stopped() {
        let body = "git fetch failed: git@fixture.invalid: Permission denied (publickey).\nfatal: Could not read from remote repository.";
        let (help, offer) = error_help("Could not fetch", body, None).expect("a plain explanation");
        assert_eq!(
            card_text(ToastKind::Error, body, Some(help)),
            CardText {
                body: Some(Cow::Borrowed(
                    "SSH sign-in did not complete. Try again, or check that your SSH key has access to this repository."
                )),
                details: Some(body),
            }
        );
        assert!(offer.is_none());
    }

    /// Declining the host question, or a host whose key changed, ends in git's "Could not read from
    /// remote repository"; the notice says which it was.
    #[test]
    fn a_host_key_that_was_not_accepted_is_named_as_the_reason() {
        let end = "Host key verification failed.\nfatal: Could not read from remote repository.";
        let (help, offer) = error_help("Could not fetch", end, None).expect("declined");
        assert_eq!(
            help,
            "The host's SSH key was not trusted, so Canopy did not connect."
        );
        assert!(offer.is_none());
        let changed = format!("@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @\n{end}");
        let (help, _) = error_help("Could not fetch", &changed, None).expect("changed");
        assert_eq!(
            help,
            "The host's SSH key is not the one you trusted before. Ask its owner before you connect."
        );
    }

    #[test]
    fn cancelling_a_sign_in_prompt_is_not_reported_as_git_failing() {
        let raw =
            "git fetch failed: error: unable to read askpass response from '/opt/canopy/canopy'";
        let (help, offer) = error_help("Could not fetch", raw, None).expect("a plain explanation");
        assert_eq!(help, "Sign-in was cancelled.");
        assert!(offer.is_none());
    }

    #[test]
    fn topic_filters_apply_to_each_category_and_live_cards() {
        let ctx = egui::Context::default();
        for enabled_topic in Topic::ALL {
            let mut prefs = NotificationPrefs {
                cards: true,
                errors: false,
                attention: false,
                updates: false,
                finished: false,
                confirmations: false,
            };
            *prefs.topic_mut(enabled_topic) = true;
            let mut toasts = Toasts::default();
            toasts.set_prefs(prefs);
            for topic in Topic::ALL {
                let kind = if topic == Topic::Error {
                    ToastKind::Error
                } else {
                    ToastKind::Success
                };
                toasts.push(&ctx, kind, topic, topic.label(), "completed");
            }
            assert_eq!(toasts.items.len(), 1, "only {enabled_topic:?} shows a card");
            assert_eq!(toasts.items[0].topic, enabled_topic);
            assert_eq!(
                toasts.history.len(),
                Topic::ALL.len(),
                "all topics remain in the center"
            );

            *prefs.topic_mut(enabled_topic) = false;
            toasts.set_prefs(prefs);
            assert!(
                toasts.items.is_empty(),
                "switching off {enabled_topic:?} hides its card"
            );
            assert_eq!(toasts.history.len(), Topic::ALL.len());
        }
    }

    /// #234: every way to notify goes through the card filter; with cards off none raises one,
    /// and each still reaches the center.
    #[test]
    fn every_entry_point_follows_the_card_filter() {
        let ctx = egui::Context::default();
        let repo = Path::new("/work/mote");
        let off = NotificationPrefs {
            cards: false,
            ..NotificationPrefs::default()
        };
        let mut toasts = Toasts::default();
        toasts.set_prefs(off);
        for topic in Topic::ALL {
            toasts.push(&ctx, ToastKind::Error, topic, "a", "x");
            toasts.push_for(&ctx, ToastKind::Error, topic, "b", "x", Some(repo));
            toasts.push_quiet_for(&ctx, ToastKind::Error, topic, "c", "x", repo);
            toasts.push_offer(&ctx, ToastKind::Info, topic, "d", "x", Offer::Accounts);
            toasts.push_offer_for(&ctx, topic, "e", "x".into(), Offer::GitSettings, repo);
        }
        assert!(toasts.items.is_empty(), "no entry point skips the filter");
        assert!(!toasts.history.is_empty());

        let mut toasts = Toasts::default();
        toasts.set_prefs(NotificationPrefs::default());
        toasts.push_quiet_for(&ctx, ToastKind::Error, Topic::Error, "c", "x", repo);
        assert!(
            toasts.items.is_empty(),
            "quiet raises none, even when shown"
        );
    }

    #[test]
    fn successful_fetch_respects_disabled_finished_operations() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        toasts.set_prefs(NotificationPrefs::default());
        // The same completed-operation topic is used by foreground and background fetches.
        for title in ["Fetched", "Background fetch complete"] {
            toasts.push(
                &ctx,
                ToastKind::Success,
                Topic::Finished,
                title,
                "up to date",
            );
        }
        assert!(
            toasts.items.is_empty(),
            "finished-operation cards are disabled by default"
        );
        assert_eq!(
            toasts.history.len(),
            2,
            "the notification center retains both results"
        );
    }

    /// The same leftover files found each time a repository opens are one row in the center,
    /// quiet (no card), and a different finding is another row.
    #[test]
    fn a_quiet_notice_found_again_is_one_row() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        let repo = Path::new("/r/app");
        toasts.push_quiet_once_for(&ctx, Topic::Attention, "Files left", "/r/.a.tmp", repo);
        toasts.push_quiet_once_for(&ctx, Topic::Attention, "Files left", "/r/.a.tmp", repo);
        toasts.push_quiet_once_for(
            &ctx,
            Topic::Attention,
            "Files left",
            "/r/.a.tmp",
            Path::new("/r/other"),
        );
        assert_eq!(toasts.counts(), (0, 1), "no card, one row");
        toasts.push_quiet_once_for(&ctx, Topic::Attention, "Files left", "/r/.b.tmp", repo);
        assert_eq!(toasts.counts(), (0, 2));
        assert_eq!(toasts.history[0].kind, ToastKind::Info);
        assert_eq!(toasts.history[0].source.as_deref(), Some("app"));
        toasts.push_quiet_once(&ctx, ToastKind::Error, Topic::Error, "Update", "refused");
        toasts.push_quiet_once(&ctx, ToastKind::Error, Topic::Error, "Update", "refused");
        assert_eq!(toasts.counts(), (0, 3));
        assert_eq!(toasts.history[0].source, None);
    }

    /// REVIEW-KIT-5: a sixth notification pushes out the oldest one that is not an error; an
    /// unread error stays.
    #[test]
    fn a_sixth_notification_leaves_the_errors_alone() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        toasts.push(
            &ctx,
            ToastKind::Error,
            Topic::Error,
            "Push failed",
            "fatal: refused",
        );
        for i in 0..4 {
            toasts.push(
                &ctx,
                ToastKind::Success,
                Topic::Update,
                format!("Done {i}"),
                "",
            );
        }
        toasts.push(&ctx, ToastKind::Info, Topic::Update, "Fetched", "");
        let titles: Vec<&str> = toasts.items.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(
            titles,
            ["Push failed", "Done 1", "Done 2", "Done 3", "Fetched"]
        );
    }

    /// Six decisions at once: the oldest card goes, and like one that ran out it waits in the
    /// center and counts on the bell.
    #[test]
    fn a_decision_pushed_out_counts_on_the_bell() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        for i in 0..6 {
            toasts.push_offer(
                &ctx,
                ToastKind::Info,
                Topic::Update,
                format!("Decide {i}"),
                "",
                Offer::ReviewUpdate,
            );
        }
        assert_eq!(toasts.items.len(), 5);
        assert_eq!(toasts.items[0].title, "Decide 1");
        assert_eq!(toasts.unread, 1);
    }

    /// A decision still waiting outlasts errors too: with nothing routine left to push out, the
    /// oldest error goes.
    #[test]
    fn a_sixth_notification_leaves_a_pending_decision_alone() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        toasts.push_offer(
            &ctx,
            ToastKind::Info,
            Topic::Update,
            "Canopy 9 is out",
            "",
            Offer::ReviewUpdate,
        );
        for i in 0..5 {
            toasts.push(
                &ctx,
                ToastKind::Error,
                Topic::Error,
                format!("Fetch failed {i}"),
                "no",
            );
        }
        let titles: Vec<&str> = toasts.items.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Canopy 9 is out",
                "Fetch failed 1",
                "Fetch failed 2",
                "Fetch failed 3",
                "Fetch failed 4"
            ]
        );
    }

    /// REVIEW-KIT-7: an error Canopy has no hint for still shows git's own words on the card,
    /// with the whole output in the center's tooltip when there is more. #268: the words go on
    /// past the colon to the file the refusal is about.
    #[test]
    fn an_error_without_a_hint_shows_gits_message() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        let first =
            "error: Your local changes to the following files would be overwritten by checkout:";
        let stderr =
            format!("{first}\n\tsrc/main.rs\nPlease commit your changes or stash them.\nAborting");
        toasts.push(
            &ctx,
            ToastKind::Error,
            Topic::Error,
            "Checkout failed",
            stderr.clone(),
        );
        let one = "fatal: couldn't find remote ref nope";
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Fetch failed", one);
        let rejected = "! [rejected] main -> main (fetch first)";
        toasts.push(
            &ctx,
            ToastKind::Error,
            Topic::Error,
            "Push failed",
            rejected,
        );
        let text: Vec<CardText<'_>> = toasts
            .items
            .iter()
            .map(|t| card_text(t.kind, &t.body, t.help))
            .collect();
        assert_eq!(
            text[0],
            CardText {
                body: Some(
                    format!(
                        "{first}\nsrc/main.rs\nPlease commit your changes or stash them.\nAborting"
                    )
                    .into()
                ),
                details: Some(stderr.as_str()),
            }
        );
        assert_eq!(
            text[1],
            CardText {
                body: Some(one.into()),
                details: None,
            },
            "one line has nothing more to show"
        );
        assert_eq!(
            text[2].body.as_deref(),
            toasts.items[2].help,
            "a hint still leads"
        );
        assert_eq!(text[2].details, Some(rejected));
    }

    #[test]
    fn a_new_routine_card_does_not_evict_itself_when_five_errors_are_visible() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        toasts.set_prefs(NotificationPrefs {
            confirmations: true,
            ..Default::default()
        });
        for index in 0..5 {
            toasts.push(
                &ctx,
                ToastKind::Error,
                Topic::Error,
                format!("Error {index}"),
                "failure",
            );
        }
        toasts.push(&ctx, ToastKind::Success, Topic::Update, "Pushed", "main");
        assert_eq!(toasts.items.len(), 5);
        assert_eq!(
            toasts.items.last().map(|t| t.title.as_str()),
            Some("Pushed")
        );
        assert!(!toasts.items.iter().any(|t| t.title == "Error 0"));
        assert_eq!(
            toasts
                .items
                .iter()
                .filter(|t| t.kind == ToastKind::Error)
                .count(),
            4
        );

        toasts.push(&ctx, ToastKind::Info, Topic::Confirmation, "Copied", "SHA");
        assert_eq!(
            toasts.items.last().map(|t| t.title.as_str()),
            Some("Copied")
        );
        assert_eq!(toasts.items.len(), 5);
        assert!(!toasts.items.iter().any(|t| t.title == "Pushed"));
    }

    #[test]
    fn five_error_notifications_fit_and_none_is_lost_at_max_zoom() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut toasts = Toasts::default();
        for index in 1..=5 {
            toasts.push(
                &ctx,
                ToastKind::Error,
                Topic::Error,
                format!("Push failed {index}"),
                "fetch first",
            );
        }
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(450.0, 280.0));
        let mut seen = std::collections::HashSet::new();
        for frame in 0..60 {
            let events = vec![egui::Event::PointerMoved(egui::pos2(400.0, 180.0))];
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(0.4 + f64::from(frame) * 0.01),
                    events,
                    ..Default::default()
                },
                |_| {
                    toasts.show(&ctx);
                },
            );
            output.textures_delta.clear();
            let bounds = ctx
                .memory(|memory| memory.area_rect(Id::new("notifications")))
                .expect("notification stack");
            assert!(screen.contains_rect(bounds), "{bounds:?}");
            for shape in &output.shapes {
                if let egui::Shape::Text(text) = &shape.shape
                    && (text.galley.text().starts_with("Push failed ")
                        || text.galley.text().ends_with(" more"))
                    && shape
                        .clip_rect
                        .intersects(text.galley.rect.translate(text.pos.to_vec2()))
                {
                    seen.insert(text.galley.text().to_owned());
                }
            }
            let cards = visible_cards(&output);
            if frame >= 2 {
                assert!(!cards.is_empty(), "notifications must be painted");
            }
            assert!(
                cards.iter().all(|rect| screen.contains_rect(*rect)),
                "{cards:?}"
            );
            for (index, rectangle) in cards.iter().enumerate() {
                assert!(
                    cards[index + 1..]
                        .iter()
                        .all(|other| !rectangle.intersects(*other)),
                    "{cards:?}"
                );
            }
            output.drop_without_applying_deltas();
        }
        assert_eq!(toasts.items.len(), 5, "overflow must not drop errors");
        // A window this short has room for one: the others are behind the button under it, and in
        // the notification center it opens.
        assert_eq!(seen, ["Push failed 5", "4 more"].map(str::to_owned).into());
        assert_eq!(toasts.history.len(), 5);
    }

    fn visible_cards(output: &egui::FullOutput) -> Vec<egui::Rect> {
        fn collect(shape: &egui::Shape, clip: egui::Rect, cards: &mut Vec<egui::Rect>) {
            match shape {
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, clip, cards);
                    }
                }
                egui::Shape::Rect(rect)
                    if rect.corner_radius == CornerRadius::same(theme::metrics().radius_lg)
                        && rect.stroke.width > 0.0 =>
                {
                    let visible = rect.rect.intersect(clip);
                    if visible.is_positive() {
                        cards.push(visible);
                    }
                }
                _ => {}
            }
        }
        let mut cards = Vec::new();
        for shape in &output.shapes {
            collect(&shape.shape, shape.clip_rect, &mut cards);
        }
        cards
    }

    #[test]
    fn clicking_a_success_notification_dismisses_it() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut toasts = Toasts::default();
        toasts.push(
            &ctx,
            ToastKind::Success,
            Topic::Update,
            "Committed",
            "Finished safely",
        );
        let mut pointer = egui::Pos2::ZERO;
        for frame in 0..6 {
            let mut events = vec![egui::Event::PointerMoved(pointer)];
            if matches!(frame, 3 | 4) {
                events.push(egui::Event::PointerButton {
                    pos: pointer,
                    button: egui::PointerButton::Primary,
                    pressed: frame == 3,
                    modifiers: egui::Modifiers::default(),
                });
            }
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1024.0, 640.0),
                    )),
                    time: Some(0.4 + f64::from(frame) * 0.01),
                    events,
                    ..Default::default()
                },
                |_| {
                    toasts.show(&ctx);
                },
            );
            output.textures_delta.clear();
            if frame == 2 {
                pointer = output
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.text() == "Finished safely" => {
                            Some(text.visual_bounding_rect().center())
                        }
                        _ => None,
                    })
                    .expect("success message");
            }
        }
        assert!(
            toasts.items.is_empty(),
            "clicking a non-error card must dismiss it"
        );
    }

    /// One frame of the bell and the cards in a window of `size`.
    fn frame_with_bell(
        ctx: &egui::Context,
        toasts: &mut Toasts,
        size: egui::Vec2,
        time: f64,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ui| {
                let at = egui::pos2(size.x - 24.0, size.y - 24.0);
                let bell = egui::Rect::from_min_size(at, vec2(24.0, 24.0));
                toasts.bell(&mut ui.new_child(egui::UiBuilder::new().max_rect(bell)));
                toasts.show(ctx);
            },
        );
        output.textures_delta.clear();
        output
    }

    fn long_errors(ctx: &egui::Context, count: usize) -> Toasts {
        let mut toasts = Toasts::default();
        for i in 0..count {
            toasts.push(
                ctx,
                ToastKind::Error,
                Topic::Error,
                format!("Push failed {i}"),
                format!(
                    "error: {i} {}",
                    "the server refused this for a reason ".repeat(20)
                ),
            );
        }
        toasts
    }

    fn themed() -> egui::Context {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        ctx
    }

    /// Three errors covered a third of a small window: the newest shows, the rest are a row each,
    /// with its title, or a button where there is no room for that. Either opens the notification
    /// center, where every one of them is.
    #[test]
    fn older_cards_fold_into_rows_that_open_the_center() {
        for (size, count, folded) in [
            (vec2(900.0, 560.0), 3, "2 more"),
            (vec2(1440.0, 900.0), 3, "Push failed 1"),
            (vec2(1440.0, 900.0), 5, "Push failed 3"),
            (vec2(1440.0, 1100.0), 3, "Push failed 0"),
            (vec2(1280.0, 490.0), 5, "4 more"),
            (vec2(450.0, 280.0), 3, "2 more"),
        ] {
            let ctx = themed();
            let mut toasts = long_errors(&ctx, count);
            let mut output = frame_with_bell(&ctx, &mut toasts, size, 1.0, Vec::new());
            for n in 1..4 {
                output.drop_without_applying_deltas();
                let time = 1.0 + f64::from(n) * 0.1;
                output = frame_with_bell(&ctx, &mut toasts, size, time, Vec::new());
            }
            let stack = ctx
                .memory(|m| m.area_rect(Id::new("notifications")))
                .expect("the stack");
            let share = stack.height() / size.y;
            let named = !folded.ends_with("more");
            // A card has the height it needs; the button beside it is one row.
            assert!(
                share <= if named { 0.3 } else { 0.34 } || size.y < 400.0,
                "{share} of {size:?}"
            );
            assert!(
                text_at(&output, &format!("Push failed {}", count - 1)).is_some(),
                "the newest leads"
            );
            assert_eq!(
                text_at(&output, "Push failed 0").is_some(),
                named,
                "the oldest is named where there is room"
            );
            assert!(toasts.items[0].folded, "the oldest folds first");
            let button = text_at(&output, folded).expect("the folded card");
            assert_eq!(toasts.items.len(), count, "folded is not gone");
            for events in [
                crate::ui::kit::testkit::press(button),
                crate::ui::kit::testkit::release(button),
                Vec::new(),
                Vec::new(),
            ] {
                output.drop_without_applying_deltas();
                output = frame_with_bell(&ctx, &mut toasts, size, 1.6, events);
            }
            assert!(toasts.center_open, "the button opens the center");
            assert_eq!(toasts.history.len(), count);
            assert!(text_at(&output, "Notifications").is_some());
            output.drop_without_applying_deltas();
        }
    }

    /// The height a card is expected to have, which decides how many fit, is the one it gets.
    #[test]
    fn a_cards_expected_height_is_its_real_one() {
        for density in [theme::Density::Comfortable, theme::Density::Dense] {
            let ctx = crate::ui::kit::testkit::ctx_with(
                theme::ThemeId::Midnight,
                theme::Style::Standard,
                density,
            );
            let long = "a few words ".repeat(12);
            for (body, decision) in [
                (None, false),
                (Some("One line."), false),
                (Some(long.as_str()), false),
                (Some("One.\n\nTwo.\n\nThree."), false),
                (Some("One line."), true),
                (None, true),
            ] {
                let width = theme::metrics().toast_width;
                let mut drawn = 0.0;
                let mut expected = 0.0;
                ctx.run_ui(egui::RawInput::default(), |ui| {
                    ui.set_width(width);
                    let mut card = ToastCard::new(Id::new("card"), Tone::Danger, "Push failed");
                    if let Some(body) = body {
                        card = card.body(body);
                    }
                    if decision {
                        card = card.choice(Offer::ReviewUpdate.choice());
                    }
                    drawn = ui.scope(|ui| card.show(ui)).response.rect.height();
                    expected = card_height(&ctx, width, body, decision);
                })
                .drop_without_applying_deltas();
                assert!(
                    (drawn - expected).abs() < 1.0,
                    "{body:?} {decision} {density:?}: {expected} expected, {drawn} drawn"
                );
            }
        }
    }

    /// A line is one the card draws, not one git wrote: a long one wraps, and counts for each.
    #[test]
    fn the_line_limit_counts_wrapped_lines() {
        let ctx = themed();
        let mut toasts = long_errors(&ctx, 1);
        let size = vec2(900.0, 560.0);
        frame_with_bell(&ctx, &mut toasts, size, 1.0, Vec::new()).drop_without_applying_deltas();
        let output = frame_with_bell(&ctx, &mut toasts, size, 1.4, Vec::new());
        let body = output
            .shapes
            .iter()
            .find_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text().starts_with("error: 0") => {
                    Some(std::sync::Arc::clone(&t.galley))
                }
                _ => None,
            })
            .expect("the message");
        assert_eq!(body.rows.len(), BODY_LINES, "{:?}", body.text());
        assert!(body.text().ends_with('…'), "{:?}", body.text());
        let said = card_text(ToastKind::Error, &toasts.items[0].body, None);
        assert!(said.details.is_some(), "the center has all of it");
        output.drop_without_applying_deltas();
    }

    /// A card nobody has seen does not run out, and one pushed out unseen counts on the bell.
    #[test]
    fn a_folded_failure_waits_to_be_seen() {
        let ctx = themed();
        let mut toasts = long_errors(&ctx, 3);
        // Too short to name the folded cards, so a title on screen is a card's.
        let size = vec2(900.0, 440.0);
        let mut seen = std::collections::BTreeSet::new();
        for step in 0..500 {
            let time = 1.0 + f64::from(step) * 0.1;
            let output = frame_with_bell(&ctx, &mut toasts, size, time, Vec::new());
            for i in 0..3 {
                if text_at(&output, &format!("Push failed {i}")).is_some() {
                    seen.insert(i);
                }
            }
            output.drop_without_applying_deltas();
        }
        assert_eq!(seen.len(), 3, "each had its time on screen: {seen:?}");
        assert!(toasts.items.is_empty());

        let mut toasts = long_errors(&ctx, 7);
        assert_eq!(toasts.items.len(), 5);
        assert_eq!(toasts.unread, 2, "two failures were pushed out unseen");
        assert_eq!(toasts.history.len(), 7);
        frame_with_bell(&ctx, &mut toasts, size, 60.0, Vec::new()).drop_without_applying_deltas();
    }

    #[test]
    fn notification_stack_fits_the_viewport() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut toasts = Toasts::default();
        toasts.push(
            &ctx,
            ToastKind::Error,
            Topic::Error,
            "Push failed",
            "fetch first",
        );
        toasts.push(
            &ctx,
            ToastKind::Success,
            Topic::Update,
            "Committed",
            "Update README",
        );
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1024.0, 640.0));
        for frame in 0..20 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(0.4 + f64::from(frame) * 0.01),
                    ..Default::default()
                },
                |_| {
                    toasts.show(&ctx);
                },
            );
            output.textures_delta.clear();
            let bounds = ctx
                .memory(|memory| memory.area_rect(Id::new("notifications")))
                .expect("notification stack");
            assert!(screen.contains_rect(bounds), "frame {frame}: {bounds:?}");
            if frame >= 2 {
                let cards = visible_cards(&output);
                assert_eq!(cards.len(), 2);
                assert!(cards.iter().all(|rect| screen.contains_rect(*rect)));
                assert!(!cards[0].intersects(cards[1]), "notifications overlap");
            }
        }
    }

    /// Runs one frame at `time` with the pointer at `pointer` and the window focused or not.
    fn frame_at(
        ctx: &egui::Context,
        toasts: &mut Toasts,
        time: f64,
        pointer: Option<egui::Pos2>,
        focused: bool,
    ) -> egui::FullOutput {
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(1024.0, 640.0),
            )),
            time: Some(time),
            events: pointer
                .map_or(egui::Event::PointerGone, egui::Event::PointerMoved)
                .into_iter_one(),
            ..Default::default()
        };
        raw.viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .focused = Some(focused);
        let mut output = ctx.run_ui(raw, |_| {
            toasts.show(ctx);
        });
        output.textures_delta.clear();
        output
    }

    /// One frame at `time` in which a view keeps the cards clear of `row`, when given.
    fn frame_keeping_clear(
        ctx: &egui::Context,
        toasts: &mut Toasts,
        time: f64,
        row: Option<egui::Rect>,
    ) -> egui::Rect {
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(1024.0, 640.0),
            )),
            time: Some(time),
            ..Default::default()
        };
        ctx.run_ui(raw, |_| {
            if let Some(row) = row {
                keep_clear(ctx, row);
            }
            toasts.show(ctx);
        })
        .textures_delta
        .clear();
        ctx.memory(|m| m.area_rect(Id::new("notifications")))
            .expect("the stack")
    }

    /// #253: a row of actions at the bottom of a view (the resolver's Save as resolved) stays
    /// clickable while a card shows: the stack rises above it, only while the row is there and
    /// only when it would cover it.
    #[test]
    fn cards_rise_above_the_row_of_actions_they_would_cover() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut toasts = Toasts::default();
        toasts.push(
            &ctx,
            ToastKind::Attention,
            Topic::Attention,
            "Cherry-picking stopped on conflicts",
            "Resolve each conflicted file in Changes.",
        );
        let mut time = 0.0;
        let mut at = |toasts: &mut Toasts, row| {
            time += 0.1;
            frame_keeping_clear(&ctx, toasts, time, row);
            frame_keeping_clear(&ctx, toasts, time + 0.05, row)
        };
        let corner = at(&mut toasts, None);
        let row = egui::Rect::from_min_max(egui::pos2(300.0, 560.0), egui::pos2(1024.0, 616.0));
        assert!(corner.intersects(row), "the case this is about: {corner:?}");
        let lifted = at(&mut toasts, Some(row));
        assert!(
            lifted.max.y <= row.min.y - theme::SM,
            "{lifted:?} covers {row:?}"
        );
        assert!((lifted.max.x - corner.max.x).abs() < 0.5, "same side");
        // A row beside the stack or above it, not under it, leaves it in the corner.
        let beside = egui::Rect::from_min_max(egui::pos2(0.0, 560.0), egui::pos2(300.0, 616.0));
        let above = egui::Rect::from_min_max(egui::pos2(300.0, 40.0), egui::pos2(1024.0, 96.0));
        for row in [beside, above] {
            assert!(!corner.intersects(row));
            let kept = at(&mut toasts, Some(row));
            assert!(
                (kept.max.y - corner.max.y).abs() < 0.5,
                "{kept:?} moved for {row:?}"
            );
        }
        // The row is asked for every frame: once its view is gone, the corner is back.
        let back = at(&mut toasts, None);
        assert!(
            (back.max.y - corner.max.y).abs() < 0.5,
            "{back:?} stayed up"
        );
    }

    /// A row kept clear while no card shows is let go the same frame, so rows never pile up.
    #[test]
    fn rows_kept_clear_without_cards_do_not_pile_up() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        let row = egui::Rect::from_min_max(egui::pos2(0.0, 560.0), egui::pos2(1024.0, 616.0));
        for frame in 0..3 {
            ctx.run_ui(egui::RawInput::default(), |_| {
                keep_clear(&ctx, row);
                toasts.show(&ctx);
            })
            .drop_without_applying_deltas();
            assert!(
                ctx.data(|d| d.get_temp::<KeepClear>(keep_clear_id()))
                    .is_none(),
                "frame {frame}"
            );
        }
    }

    /// #253: what waits on the user (a conflict to resolve) does not look like a failure: its
    /// card and its row in the center take the warning tone and glyph, and a screen reader hears
    /// it politely rather than as an alert.
    #[test]
    fn attention_notices_look_unlike_errors() {
        assert_eq!(card_tone(ToastKind::Attention), Tone::Warning);
        assert_eq!(card_tone(ToastKind::Error), Tone::Danger);
        let p = theme::ThemeId::Midnight.palette();
        let attention = center_glyph(ToastKind::Attention, p);
        let error = center_glyph(ToastKind::Error, p);
        assert_eq!(attention, (icon::WARNING, p.warning));
        assert_ne!(attention.0, error.0);
        assert_ne!(attention.1, error.1);
        // It waits like an error does, longer than a routine notice...
        assert_eq!(
            lifetime(ToastKind::Attention, false, "a", None),
            ERROR_SECONDS.0
        );
        // ...but offers no copy of git's output, and git's hints do not apply to its words.
        assert_eq!(
            recovery(
                ToastKind::Attention,
                "Push failed",
                "! [rejected] main -> main (fetch first)",
                None
            ),
            (None, None)
        );
    }

    trait IntoIterOne {
        fn into_iter_one(self) -> Vec<egui::Event>;
    }

    impl IntoIterOne for egui::Event {
        fn into_iter_one(self) -> Vec<egui::Event> {
            vec![self]
        }
    }

    #[test]
    fn timers_wait_while_the_stack_is_hovered_or_the_window_is_away() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut toasts = Toasts::default();
        let _ = frame_at(&ctx, &mut toasts, 0.0, None, true);
        toasts.push(
            &ctx,
            ToastKind::Success,
            Topic::Update,
            "Pushed",
            "main to origin",
        );
        let _ = frame_at(&ctx, &mut toasts, 0.1, None, true);
        let card = ctx
            .memory(|m| m.area_rect(Id::new("notifications")))
            .expect("stack");
        // Ten seconds with the pointer on the card: still there.
        for n in 1..=100 {
            let _ = frame_at(
                &ctx,
                &mut toasts,
                0.1 + f64::from(n) * 0.1,
                Some(card.center()),
                true,
            );
        }
        assert_eq!(toasts.items.len(), 1, "hovering keeps it");
        // Ten more seconds in the background: still there.
        for n in 1..=100 {
            let _ = frame_at(&ctx, &mut toasts, 10.1 + f64::from(n) * 0.1, None, false);
        }
        assert_eq!(toasts.items.len(), 1, "an unfocused window keeps it");
        // Its five seconds (four words: the shortest a card stays) run only now.
        let _ = frame_at(&ctx, &mut toasts, 20.2, None, true);
        let _ = frame_at(&ctx, &mut toasts, 24.9, None, true);
        assert_eq!(toasts.items.len(), 1, "not before its time");
        let _ = frame_at(&ctx, &mut toasts, 25.4, None, true);
        assert!(toasts.items.is_empty(), "gone after five unpaused seconds");
    }

    #[test]
    fn a_card_stays_as_long_as_its_words_take_within_its_kinds_range() {
        let many = ["word"; 60].join(" ");
        let cases = [
            ("short info", ToastKind::Info, false, "Copied", None, 5.0),
            (
                "short success",
                ToastKind::Success,
                false,
                "Pushed",
                None,
                5.0,
            ),
            (
                "twelve words",
                ToastKind::Success,
                false,
                "Pulled main",
                Some("ten more words to read here so it takes longer"),
                5.0,
            ),
            (
                "twenty words",
                ToastKind::Info,
                false,
                "a b c d e",
                Some("f g h i j k l m n o p q r s t"),
                7.0,
            ),
            (
                "long info",
                ToastKind::Info,
                false,
                "Note",
                Some(&many),
                10.0,
            ),
            (
                "short error",
                ToastKind::Error,
                false,
                "Fetch failed",
                None,
                8.0,
            ),
            (
                "long error",
                ToastKind::Error,
                false,
                "Failed",
                Some(&many),
                15.0,
            ),
            ("decision", ToastKind::Info, true, "Update", None, 15.0),
            (
                "long decision",
                ToastKind::Error,
                true,
                "x",
                Some(&many),
                15.0,
            ),
        ];
        for (name, kind, decision, title, body, expected) in cases {
            let got = lifetime(kind, decision, title, body);
            assert!((got - expected).abs() < 1e-9, "{name}: {got} s");
        }
    }

    /// An undo offer is taken back once it no longer applies, waits on nobody and is not kept
    /// between runs.
    #[test]
    fn an_undo_offer_goes_when_it_no_longer_applies() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut toasts = Toasts::default();
        toasts.set_prefs(NotificationPrefs {
            finished: true,
            ..Default::default()
        });
        let _ = frame_at(&ctx, &mut toasts, 0.0, None, true);
        let repo = Path::new("/work/mote");
        for (id, title) in [(1, "Committed"), (2, "Merged topic")] {
            toasts.push_undoable(
                &ctx,
                ToastKind::Success,
                Topic::Finished,
                title.into(),
                String::new(),
                repo,
                id,
            );
        }
        let offered = |toasts: &Toasts| {
            let cards: Vec<bool> = toasts.items.iter().map(|t| t.offer.is_some()).collect();
            let rows: Vec<bool> = toasts.history.iter().map(|e| e.offer.is_some()).collect();
            (cards, rows)
        };
        assert_eq!(offered(&toasts), (vec![true, true], vec![true, true]));
        toasts.retain_undo(|at, id| at == repo && id == 2);
        assert_eq!(offered(&toasts), (vec![false, true], vec![true, false]));
        let mut restored = Toasts::default();
        restored.restore_json(&toasts.to_json());
        assert!(restored.history.iter().all(|entry| entry.offer.is_none()));
        for n in 1..=120 {
            let _ = frame_at(&ctx, &mut toasts, f64::from(n) * 0.1, None, true);
        }
        assert!(toasts.items.is_empty(), "both cards ran out");
        assert_eq!(toasts.unread, 0, "nothing waits on the user");
    }

    /// A decision whose card ran out was not made: it waits in the center and the bell counts
    /// it. A routine card that ran out was seen and counts for nothing.
    #[test]
    fn a_decision_nobody_made_counts_on_the_bell() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut toasts = Toasts::default();
        let _ = frame_at(&ctx, &mut toasts, 0.0, None, true);
        toasts.push_offer(
            &ctx,
            ToastKind::Info,
            Topic::Update,
            "Canopy 9 is out",
            "",
            Offer::ReviewUpdate,
        );
        toasts.push(&ctx, ToastKind::Info, Topic::Update, "Up to date", "");
        for n in 1..=170 {
            let _ = frame_at(&ctx, &mut toasts, f64::from(n) * 0.1, None, true);
        }
        assert!(toasts.items.is_empty(), "both cards ran out");
        assert_eq!(toasts.unread, 1, "only the decision counts");
        assert_eq!(
            toasts.history.front().map(|e| e.offer.clone()),
            Some(None),
            "the newest entry is the routine one"
        );
        assert_eq!(toasts.history[1].offer, Some(Offer::ReviewUpdate));
    }

    /// Runs one frame at `time` that clicks the text `label` where the last frame drew it, and
    /// returns the offers taken and where `label` is drawn now.
    fn click_text(
        ctx: &egui::Context,
        toasts: &mut Toasts,
        time: f64,
        at: Option<egui::Pos2>,
    ) -> (Vec<Offer>, egui::FullOutput) {
        let mut events = Vec::new();
        if let Some(at) = at {
            events.push(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                events.push(egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                });
            }
        }
        let mut offers = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1024.0, 640.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            },
            |_| offers = toasts.show(ctx),
        );
        output.textures_delta.clear();
        (offers, output)
    }

    fn text_at(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
        output.shapes.iter().find_map(|c| match &c.shape {
            egui::Shape::Text(t) if t.galley.text() == label => {
                Some(t.visual_bounding_rect().center())
            }
            _ => None,
        })
    }

    /// Taking a card's offer hands it to the app and clears it from the center too; declining
    /// it only closes the card, and the center still offers it.
    #[test]
    fn a_cards_choice_is_taken_or_left_for_the_center() {
        for (button, taken) in [("Review update", true), ("Later", false)] {
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
            motion::set_reduced(true);
            let mut toasts = Toasts::default();
            toasts.push_offer(
                &ctx,
                ToastKind::Info,
                Topic::Update,
                "Canopy 9 is out",
                "See what's new.",
                Offer::ReviewUpdate,
            );
            let mut at = None;
            for n in 0..3 {
                let (_, out) = click_text(&ctx, &mut toasts, 0.1 * f64::from(n), None);
                at = text_at(&out, button).or(at);
            }
            let (offers, _) = click_text(&ctx, &mut toasts, 0.4, at);
            motion::set_reduced(false);
            assert!(toasts.items.is_empty(), "{button}: the card closed");
            if taken {
                assert_eq!(offers, [Offer::ReviewUpdate], "{button}");
                assert!(toasts.history.is_empty(), "{button}: done, not kept");
            } else {
                assert!(offers.is_empty(), "{button}");
                assert_eq!(
                    toasts.history.front().and_then(|e| e.offer.clone()),
                    Some(Offer::ReviewUpdate),
                    "{button}: still offered in the center"
                );
            }
        }
    }

    /// Settings is where "Open Git settings" leads: its card offers nothing there, and offers it
    /// again elsewhere.
    #[test]
    fn the_git_settings_offer_is_not_made_inside_settings() {
        for (open, offered) in [(true, false), (false, true)] {
            let ctx = egui::Context::default();
            crate::ui::fonts::install(&ctx);
            theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
            motion::set_reduced(true);
            let mut toasts = Toasts::default();
            toasts.set_settings_open(open);
            toasts.push_offer(
                &ctx,
                ToastKind::Info,
                Topic::Attention,
                "Git settings differ from the recommendation",
                "Prune: fetch.prune = false.",
                Offer::GitSettings,
            );
            let mut shown = false;
            for n in 0..3 {
                let (_, out) = click_text(&ctx, &mut toasts, 0.1 * f64::from(n), None);
                shown |= text_at(&out, "Open Git settings").is_some();
            }
            motion::set_reduced(false);
            assert_eq!(shown, offered, "settings open: {open}");
        }
    }

    /// The center's rows carry buttons only for what can be done: a decision's own two, a
    /// failure's Copy, and none on a plain row. Taking the decision there hands it to the app.
    #[test]
    fn the_center_offers_a_decision_with_its_own_buttons() {
        use egui::accesskit::Role;

        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        motion::set_reduced(true);
        let mut toasts = Toasts::default();
        toasts.set_prefs(NotificationPrefs {
            cards: false,
            ..Default::default()
        });
        toasts.push(&ctx, ToastKind::Success, Topic::Finished, "Pushed", "main");
        let frame = |toasts: &mut Toasts, events: Vec<egui::Event>| {
            let mut buttons = Vec::new();
            for _ in 0..3 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        events: events.clone(),
                        ..Default::default()
                    },
                    |ui| {
                        let _ = toasts.center(ui);
                    },
                );
                out.textures_delta.clear();
                buttons = out
                    .platform_output
                    .accesskit_update
                    .map_or(Vec::new(), |u| {
                        u.nodes
                            .into_iter()
                            .filter(|(_, n)| n.role() == Role::Button)
                            .filter_map(|(_, n)| Some((n.label()?.to_owned(), n.bounds()?)))
                            .collect::<Vec<_>>()
                    });
            }
            buttons
        };
        let names = |b: &[(String, egui::accesskit::Rect)]| {
            let mut n: Vec<String> = b.iter().map(|(l, _)| l.clone()).collect();
            n.sort();
            n
        };
        let header = ["Clear all", "Dismiss notification", "Notification settings"];
        assert_eq!(names(&frame(&mut toasts, Vec::new())), header);
        toasts.push_offer(
            &ctx,
            ToastKind::Info,
            Topic::Attention,
            "Canopy 9 is installed",
            "",
            Offer::Restart(PathBuf::from("canopy")),
        );
        let buttons = frame(&mut toasts, Vec::new());
        assert_eq!(
            names(&buttons),
            [
                "Clear all",
                "Dismiss notification",
                "Dismiss notification",
                "Later",
                "Notification settings",
                "Restart now"
            ]
        );
        let (_, b) = buttons
            .iter()
            .find(|(l, _)| l == "Restart now")
            .expect("Restart now");
        let at = egui::pos2(
            crate::ui::to_f32(f64::midpoint(b.x0, b.x1)),
            crate::ui::to_f32(f64::midpoint(b.y0, b.y1)),
        );
        let mut click = vec![egui::Event::PointerMoved(at)];
        for pressed in [true, false] {
            click.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            });
        }
        let mut out = ctx.run_ui(
            egui::RawInput {
                events: click,
                ..Default::default()
            },
            |ui| {
                let _ = toasts.center(ui);
            },
        );
        out.textures_delta.clear();
        motion::set_reduced(false);
        assert_eq!(toasts.show(&ctx), [Offer::Restart(PathBuf::from("canopy"))]);
        assert_eq!(
            toasts
                .history
                .iter()
                .map(|e| e.title.as_str())
                .collect::<Vec<_>>(),
            ["Pushed"],
            "taken, it leaves the center"
        );
    }

    #[test]
    fn the_center_keeps_its_margin_at_the_smallest_window_size() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut toasts = Toasts::default();
        for i in 0..7 {
            toasts.push_quiet(
                &ctx,
                ToastKind::Info,
                Topic::Attention,
                format!("Finding {i}"),
                "A body that says something about it.",
            );
        }
        // 900x560 at zoom 2.
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(450.0, 280.0));
        let mut panel = egui::Rect::NOTHING;
        for _ in 0..3 {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    let _ = toasts.center(ui);
                    panel = ui.min_rect();
                },
            );
            out.textures_delta.clear();
        }
        let pad = f32::from(nectura_ui::points_i8(theme::metrics().card_pad));
        assert!(
            panel.height() + 2.0 * pad
                <= screen.height() - theme::metrics().status_bar_height - 2.0 * theme::LG,
            "the panel ({} + padding) leaves no margin in {}",
            panel.height(),
            screen.height()
        );
    }

    #[test]
    fn cards_above_a_dismissed_one_slide_into_its_place() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        motion::set_reduced(false);
        let mut toasts = Toasts::default();
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Older", "first");
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Newer", "second");
        let top_of = |out: &egui::FullOutput| {
            out.shapes.iter().find_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.galley.text() == "Newer" => Some(t.pos.y),
                _ => None,
            })
        };
        let mut before = None;
        for n in 0..40 {
            let out = frame_at(&ctx, &mut toasts, 1.0 + f64::from(n) * 0.05, None, true);
            before = top_of(&out).or(before);
        }
        let before = before.expect("newer card");
        // The older card (below) goes; the newer one moves down to the bottom, gradually.
        let older = toasts
            .items
            .iter()
            .find(|t| t.title == "Older")
            .map(|t| t.id);
        toasts.items.retain(|t| Some(t.id) != older);
        let mut path = Vec::new();
        for n in 0..12 {
            let out = frame_at(&ctx, &mut toasts, 3.0 + f64::from(n) * 0.04, None, true);
            path.push(top_of(&out).expect("newer card"));
        }
        let last = *path.last().expect("frames");
        assert!(last > before + 20.0, "it moved down: {before} -> {path:?}");
        assert!(
            path.iter().any(|y| *y > before + 1.0 && *y < last - 1.0),
            "it slid rather than jumped: {before} -> {path:?}"
        );
    }

    fn titles(toasts: &Toasts) -> (Vec<&str>, Vec<&str>) {
        (
            toasts.items.iter().map(|t| t.title.as_str()).collect(),
            toasts.history.iter().map(|e| e.title.as_str()).collect(),
        )
    }

    #[test]
    fn the_bell_count_is_danger_when_an_unread_notification_is_an_error() {
        let ctx = egui::Context::default();
        let p = theme::palette(&ctx);
        let mut toasts = Toasts::default();
        toasts.set_prefs(NotificationPrefs {
            errors: false,
            attention: false,
            ..Default::default()
        });
        assert!(toasts.bell_badge().is_none(), "nothing unread, no badge");
        toasts.push(&ctx, ToastKind::Info, Topic::Attention, "Decide", "");
        let (fill, ink) = toasts.bell_badge().expect("one unread").colors(p);
        assert_eq!((fill, ink), (p.s().primary, p.on_accent), "an accent count");
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Could not pull", "no");
        let (fill, ink) = toasts.bell_badge().expect("two unread").colors(p);
        assert_eq!((fill, ink), (p.s().danger_solid, p.on_danger), "an error");
        // A newer notification that is not counted does not hide the error.
        toasts.push(&ctx, ToastKind::Success, Topic::Finished, "Pushed", "");
        let (fill, _) = toasts.bell_badge().expect("still unread").colors(p);
        assert_eq!(
            fill,
            p.s().danger_solid,
            "an error under a newer notification"
        );
    }

    #[test]
    fn the_bell_badge_stays_inside_the_bar_that_clips_it() {
        let button = egui::Rect::from_min_size(egui::pos2(780.0, 580.0), vec2(16.0, 16.0));
        let size = vec2(14.0, 14.0);
        let bar = egui::Rect::from_min_max(egui::pos2(0.0, 577.0), egui::pos2(800.0, 600.0));
        let at = badge_origin(button, size, bar);
        assert!(
            bar.contains_rect(egui::Rect::from_min_size(at, size)),
            "{at:?}"
        );
        let roomy = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(900.0, 700.0));
        let at = badge_origin(button, size, roomy);
        assert_eq!(at, button.right_top() + vec2(-size.x * 0.4, -size.y * 0.3));
    }

    #[test]
    fn by_default_only_notifications_that_need_the_user_show_as_cards() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        toasts.push(&ctx, ToastKind::Success, Topic::Finished, "Pushed", "");
        toasts.push(&ctx, ToastKind::Info, Topic::Confirmation, "Copied", "abc");
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Fetch failed", "no");
        toasts.push(&ctx, ToastKind::Info, Topic::Attention, "SSH", "touch it");
        toasts.push(&ctx, ToastKind::Info, Topic::Update, "Canopy 9 is out", "");
        let (cards, center) = titles(&toasts);
        assert_eq!(cards, ["Fetch failed", "SSH", "Canopy 9 is out"]);
        assert_eq!(
            center,
            ["Canopy 9 is out", "SSH", "Fetch failed", "Copied", "Pushed"],
            "the center lists every notification, newest first"
        );
        assert_eq!(toasts.unread, 0, "every one that needs the user was a card");
    }

    #[test]
    fn with_cards_off_nothing_pops_up_and_the_bell_counts_what_needs_the_user() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        toasts.set_prefs(NotificationPrefs {
            cards: false,
            finished: true,
            ..Default::default()
        });
        toasts.push(&ctx, ToastKind::Success, Topic::Finished, "Pushed", "");
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Fetch failed", "no");
        toasts.push(&ctx, ToastKind::Info, Topic::Attention, "SSH", "touch it");
        let (cards, center) = titles(&toasts);
        assert_eq!(cards, Vec::<&str>::new());
        assert_eq!(center.len(), 3);
        assert_eq!(toasts.unread, 2, "a finished push asks for no attention");
    }

    #[test]
    fn a_topic_switched_off_still_reaches_the_center() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        toasts.set_prefs(NotificationPrefs {
            errors: false,
            ..Default::default()
        });
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Fetch failed", "no");
        let (cards, center) = titles(&toasts);
        assert_eq!(cards, Vec::<&str>::new());
        assert_eq!(center, ["Fetch failed"]);
        assert_eq!(toasts.unread, 1);
    }

    #[test]
    fn the_center_keeps_the_newest_hundred() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        for i in 0..HISTORY + 5 {
            toasts.push(
                &ctx,
                ToastKind::Info,
                Topic::Confirmation,
                format!("n{i}"),
                "",
            );
        }
        assert_eq!(toasts.history.len(), HISTORY);
        assert_eq!(
            toasts.history.front().map(|e| e.title.as_str()),
            Some(format!("n{}", HISTORY + 4).as_str())
        );
    }

    #[test]
    fn the_center_survives_a_restart_without_what_cannot() {
        let ctx = egui::Context::default();
        let mut before = Toasts::default();
        before.push_for(
            &ctx,
            ToastKind::Error,
            Topic::Error,
            "Fetch failed",
            "no route",
            Some(Path::new("/work/canopy")),
        );
        before.push_offer(
            &ctx,
            ToastKind::Info,
            Topic::Attention,
            "Git decides",
            "pull.rebase is set",
            Offer::GitSettings,
        );
        before.push_offer(
            &ctx,
            ToastKind::Info,
            Topic::Update,
            "Canopy 9 is out",
            "",
            Offer::ReviewUpdate,
        );
        let mut after = Toasts::default();
        after.restore_json(&before.to_json());
        let kept: Vec<_> = after
            .history
            .iter()
            .map(|e| (e.title.as_str(), e.source.as_deref(), e.offer.clone()))
            .collect();
        assert_eq!(
            kept,
            [
                ("Canopy 9 is out", None, None),
                ("Git decides", None, Some(Offer::GitSettings)),
                ("Fetch failed", Some("canopy"), None),
            ],
            "the update to review is gone, the rest is back, newest first"
        );
        assert_eq!(
            after.unread, 1,
            "the unanswered Git settings offer still needs attention"
        );
        after.restore_json("not json");
        assert_eq!(after.history.len(), 3, "unreadable text is ignored");
    }

    #[test]
    fn stock_tool_guides_are_kept_in_the_center_without_opening_them() {
        use canopy_core::ToolGuide;

        let ctx = egui::Context::default();
        for (program, guide, offer) in [
            ("git-lfs", ToolGuide::GitLfs, Offer::InstallGitLfs),
            ("ssh", ToolGuide::OpenSsh, Offer::InstallOpenSsh),
            ("gpg", ToolGuide::GnuPg, Offer::InstallGnuPg),
        ] {
            let mut before = Toasts::default();
            before.push_missing_tool(
                &ctx,
                format!("{program} is not installed"),
                "Required by this repository.".into(),
                Path::new("workspace/showcase"),
                Some(guide),
            );
            let mut after = Toasts::default();
            after.restore_json(&before.to_json());
            assert!(after.items.is_empty(), "a restart does not replay cards");
            assert_eq!(after.unread, 1);
            assert_eq!(after.history[0].offer, Some(offer));
            assert_eq!(after.history[0].kind, ToastKind::Attention);
            assert_eq!(after.history[0].source.as_deref(), Some("showcase"));
            after.push_missing_tool(
                &ctx,
                format!("{program} is not installed"),
                "Also required by this repository.".into(),
                Path::new("workspace/another"),
                Some(guide),
            );
            assert!(
                after.items.is_empty(),
                "a later check does not replay the card"
            );
            assert_eq!(after.history.len(), 1);
            assert_eq!(after.unread, 1);
        }
    }

    #[test]
    fn restored_missing_tool_notices_do_not_hide_a_different_signer() {
        let ctx = egui::Context::default();
        let repo = Path::new("workspace/showcase");
        let check = |toasts: &mut Toasts, program: &str, guide| {
            toasts.push_missing_tool(
                &ctx,
                format!("{program} is not installed"),
                "This repository is configured to sign commits or tags.".into(),
                repo,
                guide,
            );
        };
        let gnu = Some(canopy_core::ToolGuide::GnuPg);
        let mut before = Toasts::default();
        check(&mut before, "custom-signer", None);
        check(&mut before, "gpg", gnu);
        let mut after = Toasts::default();
        after.restore_json(&before.to_json());
        check(&mut after, "custom-signer", None);
        check(&mut after, "gpg", gnu);
        assert_eq!(after.counts(), (0, 2));
        check(&mut after, "gpgsm", gnu);
        assert_eq!(
            after.counts(),
            (1, 3),
            "gpgsm shares the guide, not the notice"
        );
        assert!(after.history.iter().any(|entry| {
            entry.title == "custom-signer is not installed" && entry.offer.is_none()
        }));
    }

    #[test]
    fn unread_notifications_and_error_severity_survive_restart() {
        let ctx = egui::Context::default();
        let mut before = Toasts::default();
        before.set_prefs(NotificationPrefs {
            cards: false,
            ..Default::default()
        });
        before.push(&ctx, ToastKind::Error, Topic::Error, "failure", "why");
        before.push(&ctx, ToastKind::Info, Topic::Attention, "attention", "why");
        before.push(&ctx, ToastKind::Success, Topic::Finished, "finished", "");
        let mut after = Toasts::default();
        after.restore_json(&before.to_json());
        assert_eq!(after.unread, 2);
        assert_eq!(after.unread_errors, 1);
        assert!(after.items.is_empty(), "a restart does not replay cards");
        let read = Toasts::default();
        let mut empty = Toasts::default();
        empty.restore_json(&read.to_json());
        assert_eq!(empty.unread, 0);
    }

    fn push_review(toasts: &mut Toasts, repo: &Path, global: bool, omitted: &str) {
        let findings = vec!["Visible part".to_owned(), omitted.to_owned()];
        toasts.push_offer_for(
            &egui::Context::default(),
            Topic::Attention,
            "Git settings differ",
            "Visible part".into(),
            Offer::GitReview(GitReview::new(repo, global, &findings)),
            repo,
        );
    }

    #[test]
    fn a_scoped_git_review_dedupes_only_the_same_path_and_full_findings() {
        let mut toasts = Toasts::default();
        let first = Path::new("left").join("canopy");
        let second = Path::new("right").join("canopy");
        push_review(&mut toasts, &first, false, "A");
        push_review(&mut toasts, &first, false, "A");
        assert_eq!(toasts.history.len(), 1);
        push_review(&mut toasts, &second, false, "A");
        push_review(&mut toasts, &first, false, "B");
        assert_eq!(toasts.history.len(), 3);
        assert!(
            toasts
                .history
                .iter()
                .all(|e| e.source.as_deref() == Some("canopy"))
        );
    }

    #[test]
    fn identical_global_git_reviews_are_still_combined() {
        let mut toasts = Toasts::default();
        push_review(&mut toasts, Path::new("first"), true, "A");
        push_review(&mut toasts, Path::new("second"), true, "A");
        assert_eq!(toasts.history.len(), 1);
        assert_eq!(toasts.history[0].source, None);
        push_review(&mut toasts, Path::new("second"), true, "B");
        assert_eq!(toasts.history.len(), 2);
    }

    #[test]
    fn scoped_git_review_round_trips_without_a_new_saved_offer_tag() {
        #[derive(Deserialize)]
        struct Legacy {
            offer: Option<SavedOffer>,
        }

        let dir = tempfile::tempdir().unwrap();
        let mut toasts = Toasts::default();
        push_review(&mut toasts, dir.path(), false, "A hidden finding");
        let json = toasts.to_json();
        assert!(!json.contains("A hidden finding"));
        let legacy: Vec<Legacy> = serde_json::from_str(&json).unwrap();
        assert!(matches!(legacy[0].offer, Some(SavedOffer::GitSettings)));
        let mut restored = Toasts::default();
        restored.restore_json(&json);
        let Some(Offer::GitReview(restored_review)) = &restored.history[0].offer else {
            panic!("expected scoped Git review")
        };
        assert!(restored_review.target.matches_repository(dir.path()));
        assert!(
            !restored_review
                .target
                .matches_repository(&dir.path().join("other"))
        );
        assert!(
            !json.contains(dir.path().to_str().unwrap()),
            "do not store the navigation path"
        );
        push_review(&mut restored, dir.path(), false, "A hidden finding");
        assert_eq!(
            restored.history.len(),
            1,
            "keep deduplication across restart"
        );
    }

    #[test]
    fn legacy_pathless_git_settings_still_restore_as_a_generic_offer() {
        let json = r#"[{"kind":"Info","title":"Git settings differ","body":"Old notice",
                        "at":0,"source":"canopy","offer":"GitSettings"}]"#;
        let mut toasts = Toasts::default();
        toasts.restore_json(json);
        assert_eq!(toasts.history[0].offer, Some(Offer::GitSettings));
    }

    #[test]
    fn a_saved_scoped_review_never_falls_back_to_global_for_a_bad_path() {
        let mut toasts = Toasts::default();
        push_review(&mut toasts, Path::new("relative/canopy"), false, "A");
        let mut restored = Toasts::default();
        restored.restore_json(&toasts.to_json());
        assert!(matches!(
            &restored.history[0].offer,
            Some(Offer::GitReview(GitReview {
                target: GitReviewTarget::Unavailable,
                ..
            }))
        ));
    }

    #[test]
    fn malformed_review_metadata_leaves_neighbors_intact_and_fails_closed() {
        let entry = |title: &str| {
            serde_json::json!({
                "kind": "Info", "title": title, "body": "Review", "at": 0,
                "source": "canopy", "offer": "GitSettings",
            })
        };
        for bad in [
            serde_json::Value::Null,
            serde_json::json!("bad"),
            serde_json::json!({"global": true, "fingerprint": 7}),
            serde_json::json!({"global": false, "repo": "/should/not/be/loaded", "fingerprint": "x"}),
        ] {
            let mut corrupt = entry("Scoped");
            corrupt["git_review"] = bad;
            let mixed = serde_json::json!([entry("First"), corrupt, entry("Last")]);
            let mut toasts = Toasts::default();
            toasts.restore_json(&mixed.to_string());
            assert_eq!(toasts.history.len(), 3);
            assert_eq!(toasts.history[0].title, "First");
            assert_eq!(toasts.history[2].title, "Last");
            assert_eq!(toasts.history[0].offer, Some(Offer::GitSettings));
            assert_eq!(toasts.history[2].offer, Some(Offer::GitSettings));
            assert!(matches!(
                toasts.history[1].offer,
                Some(Offer::GitReview(GitReview {
                    target: GitReviewTarget::Unavailable,
                    ..
                }))
            ));
        }
    }

    #[test]
    fn a_notice_with_the_same_words_is_kept_once() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        let push = |toasts: &mut Toasts, body: &str, repo: &str| {
            toasts.push_offer_for(
                &ctx,
                Topic::Attention,
                "Git settings differ",
                body.into(),
                Offer::GitSettings,
                Path::new(repo),
            );
        };
        push(&mut toasts, "Prune: x", "/work/canopy");
        push(&mut toasts, "Prune: x", "/work/canopy");
        push(&mut toasts, "Prune: x", "/work/other");
        assert_eq!(
            toasts.history.len(),
            1,
            "one global setting is one notice, not one per repository"
        );
        assert_eq!(
            toasts.history[0].source, None,
            "and it is about none of them in particular"
        );
        push(&mut toasts, "Prune: y", "/work/other");
        assert_eq!(
            toasts.history.len(),
            2,
            "different words are another notice"
        );
    }

    fn fetched(toasts: &mut Toasts, ctx: &egui::Context, repo: &str, body: &str) {
        toasts.push_for(
            ctx,
            ToastKind::Success,
            Topic::Finished,
            "Fetched",
            body,
            Some(Path::new(repo)),
        );
    }

    /// Fetch clicked four times with Finished cards on: one card that stays up for the latest,
    /// not four stacked over the diff; the center counts all four.
    #[test]
    fn a_repeated_success_is_one_card() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        toasts.set_prefs(NotificationPrefs {
            finished: true,
            ..NotificationPrefs::default()
        });
        for _ in 0..4 {
            fetched(
                &mut toasts,
                &ctx,
                "/work/mote",
                "Nothing new on any remote.",
            );
        }
        assert_eq!(toasts.items.len(), 1, "four identical notices, one card");
        assert_eq!(toasts.history[0].count, 4, "the center counts them");
        assert_eq!(
            toasts.items[0].id, toasts.history[0].id,
            "the card is the row's"
        );
        toasts.items[0].left = 0.5;
        fetched(
            &mut toasts,
            &ctx,
            "/work/mote",
            "Nothing new on any remote.",
        );
        assert!(toasts.items[0].left > 0.5, "a repeat keeps the card up");
        toasts.items.clear();
        fetched(
            &mut toasts,
            &ctx,
            "/work/mote",
            "Nothing new on any remote.",
        );
        assert_eq!(
            toasts.items.len(),
            1,
            "once it is gone, the next one shows again"
        );
    }

    /// #234: a failure that repeats raises one card, not one per attempt; other words, or a
    /// success between, raise a new one. A quiet notice never raises a card but still counts on
    /// the bell.
    #[test]
    fn a_repeated_failure_is_one_card_and_a_quiet_one_none() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        let repo = Path::new("/work/mote");
        let fail = |toasts: &mut Toasts, body: &str| {
            toasts.push_for(
                &ctx,
                ToastKind::Error,
                Topic::Error,
                "Could not fetch",
                body,
                Some(repo),
            );
        };
        for _ in 0..5 {
            fail(&mut toasts, "could not resolve host");
        }
        assert_eq!(toasts.items.len(), 1, "five identical failures, one card");
        assert_eq!(toasts.history[0].count, 5, "the center counts them");
        fail(&mut toasts, "connection refused");
        assert_eq!(toasts.items.len(), 2, "other words, a new card");
        toasts.push_for(
            &ctx,
            ToastKind::Success,
            Topic::Finished,
            "Fetched",
            "",
            Some(repo),
        );
        fail(&mut toasts, "connection refused");
        assert_eq!(toasts.items.len(), 3, "after a success, a new card");

        let mut toasts = Toasts::default();
        toasts.push_quiet_for(
            &ctx,
            ToastKind::Error,
            Topic::Error,
            "Could not fetch",
            "could not resolve host",
            repo,
        );
        assert!(toasts.items.is_empty(), "no card");
        assert_eq!(toasts.history.len(), 1, "kept in the center");
        assert_eq!(toasts.unread, 1, "and counted on the bell");
    }

    /// #234: a retry after the card is gone raises a card again, a repeat while it shows does
    /// not mark the row unread, and a failure with a decision on it collapses like any other.
    #[test]
    fn a_repeat_is_quiet_only_while_its_card_shows() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        let repo = Path::new("/work/mote");
        let fail = |toasts: &mut Toasts| {
            toasts.push_for(
                &ctx,
                ToastKind::Error,
                Topic::Error,
                "Could not push",
                " ! [rejected]        main -> main (fetch first)",
                Some(repo),
            );
        };
        fail(&mut toasts);
        fail(&mut toasts);
        assert_eq!(toasts.items.len(), 1, "an offer does not stop the collapse");
        assert_eq!(toasts.history.len(), 1);
        assert_eq!(toasts.history[0].count, 2);
        assert_eq!(
            toasts.history[0].offer,
            Some(Offer::Pull(repo.to_path_buf()))
        );
        assert_eq!(toasts.unread, 0, "the card on screen is the notice");

        toasts.items.clear();
        fail(&mut toasts);
        assert_eq!(toasts.items.len(), 1, "dismissed, the retry shows a card");
        assert_eq!(toasts.history.len(), 1, "still one row");
        assert_eq!(toasts.history[0].count, 3);
        assert_eq!(
            toasts.items[0].id, toasts.history[0].id,
            "the card is the row's"
        );
    }

    /// #234: a failure that raises no card keeps what a card would have said about it.
    #[test]
    fn a_quiet_failure_keeps_its_help_and_offer() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        toasts.push_quiet_for(
            &ctx,
            ToastKind::Error,
            Topic::Error,
            "Could not fetch",
            "fatal: Authentication failed for 'https://example.test/r.git'",
            Path::new("/work/mote"),
        );
        assert!(toasts.items.is_empty());
        assert_eq!(toasts.history[0].offer, None);
        assert_eq!(toasts.history[0].help, Some(GIT_SIGN_IN_REFUSED));

        let repo = Path::new("/work/mote");
        toasts.push_quiet_for(
            &ctx,
            ToastKind::Error,
            Topic::Error,
            "Could not push",
            " ! [rejected]        main -> main (fetch first)",
            repo,
        );
        assert!(toasts.items.is_empty());
        let row = toasts
            .history
            .iter()
            .find(|r| r.title == "Could not push")
            .expect("the push row");
        assert_eq!(row.offer, Some(Offer::Pull(repo.to_path_buf())));
        assert!(row.help.is_some());
    }

    /// #137: the same notice again straight after itself, from one repository, is one row with
    /// a count and the latest time; another repository, other words or an interruption start a
    /// new row.
    #[test]
    fn repeated_identical_notices_from_one_repository_are_one_row() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        for _ in 0..10 {
            fetched(
                &mut toasts,
                &ctx,
                "/work/mote",
                "Nothing new on any remote.",
            );
        }
        assert_eq!(toasts.history.len(), 1, "ten fetches, one row");
        assert_eq!(toasts.history[0].count, 10);
        let first_id = toasts.history[0].id;
        toasts.history[0].at -= 100;
        fetched(
            &mut toasts,
            &ctx,
            "/work/mote",
            "Nothing new on any remote.",
        );
        assert_eq!(toasts.history[0].count, 11);
        assert!(
            toasts.history[0].at > jiff::Timestamp::now().as_second() - 50,
            "the latest time"
        );
        assert_ne!(toasts.history[0].id, first_id);

        fetched(
            &mut toasts,
            &ctx,
            "/work/other",
            "Nothing new on any remote.",
        );
        fetched(
            &mut toasts,
            &ctx,
            "/work/mote",
            "Nothing new on any remote.",
        );
        fetched(&mut toasts, &ctx, "/work/mote", "2 new commits on origin.");
        assert_eq!(
            toasts.history.iter().map(|e| e.count).collect::<Vec<_>>(),
            [1, 1, 1, 11],
            "another repository, then the first again, then other words: each its own row"
        );
        // Errors are grouped the same way, and the group survives a restart.
        for _ in 0..3 {
            toasts.push(
                &ctx,
                ToastKind::Error,
                Topic::Error,
                "Push failed",
                "denied",
            );
        }
        assert_eq!(toasts.history[0].count, 3);
        let mut restored = Toasts::default();
        restored.restore_json(&toasts.to_json());
        assert_eq!(
            restored.history.iter().map(|e| e.count).collect::<Vec<_>>(),
            [3, 1, 1, 1, 11]
        );
    }

    #[test]
    fn notification_center_repeat_count_follows_number_format() {
        use crate::number_format::{self, NumberFormat};

        let ctx = crate::ui::kit::testkit::ctx();
        let mut toasts = Toasts::default();
        toasts.set_prefs(NotificationPrefs {
            cards: false,
            ..Default::default()
        });
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Single notice", "");
        for _ in 0..1_234 {
            toasts.push(&ctx, ToastKind::Error, Topic::Error, "Repeated notice", "");
        }

        let mut restored = Toasts::default();
        restored.restore_json(&toasts.to_json());
        assert_eq!(
            restored.history.iter().map(|e| e.count).collect::<Vec<_>>(),
            [1_234, 1]
        );
        for (format, exact) in [
            (None, "Repeated notice  1,234×"),
            (Some(NumberFormat::Plain), "Repeated notice  1234×"),
            (Some(NumberFormat::Comma), "Repeated notice  1,234×"),
            (Some(NumberFormat::Dot), "Repeated notice  1.234×"),
        ] {
            if let Some(format) = format {
                number_format::set_for_frame(&ctx, format);
            }
            let titles = notification_texts(&ctx, |ui| {
                ui.set_max_width(CENTER_WIDTH);
                let _ = restored.center(ui);
            });
            assert_eq!(
                titles
                    .iter()
                    .filter(|t| t.starts_with("Repeated notice") || t.starts_with("Single notice"))
                    .map(String::as_str)
                    .collect::<Vec<_>>(),
                [exact, "Single notice"],
                "{format:?}"
            );
        }
        assert_eq!(restored.history[0].count, 1_234);
    }

    #[test]
    fn notification_bell_keeps_its_visual_cap_in_every_number_format() {
        use crate::number_format::{self, NumberFormat};

        let ctx = crate::ui::kit::testkit::ctx();
        let mut toasts = Toasts::default();
        toasts.set_prefs(NotificationPrefs {
            cards: false,
            ..Default::default()
        });
        for i in 0..HISTORY + 5 {
            toasts.push(
                &ctx,
                ToastKind::Error,
                Topic::Error,
                format!("Notice {i}"),
                "",
            );
        }
        assert_eq!(toasts.history.len(), HISTORY);
        assert_eq!(toasts.unread, HISTORY, "one unread per retained notice");
        for format in NumberFormat::ALL {
            number_format::set_for_frame(&ctx, format);
            let texts = notification_texts(&ctx, |ui| {
                let _ = toasts.bell(ui);
            });
            assert!(texts.iter().any(|t| t == "99+"), "{format:?}: {texts:?}");
        }
    }

    fn notification_texts(ctx: &egui::Context, mut show: impl FnMut(&mut Ui)) -> Vec<String> {
        // Give the scroll area a settled layout before inspecting its painted labels.
        let mut texts = Vec::new();
        for _ in 0..3 {
            texts = crate::ui::kit::testkit::frame(ctx, Vec::new(), &mut show)
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
        }
        texts
    }

    /// A center kept before notices were grouped has no `count` (nor `unread`): each entry is
    /// one notice and read, and a stored count of zero is never shown.
    #[test]
    fn an_entry_kept_before_grouping_restores_as_one_notice() {
        let json = r#"[
            {"kind":"Success","title":"Fetched","body":"Nothing new on any remote.",
             "at":1700000000,"source":"/work/mote","offer":null},
            {"kind":"Error","title":"Push failed","body":"denied","at":1700000100,
             "source":null,"offer":null,"unread":true,"count":0}
        ]"#;
        let mut toasts = Toasts::default();
        toasts.restore_json(json);
        assert_eq!(
            toasts
                .history
                .iter()
                .map(|e| (e.title.as_str(), e.count, e.unread))
                .collect::<Vec<_>>(),
            [("Fetched", 1, false), ("Push failed", 1, true)]
        );
        assert_eq!(toasts.unread, 1);
    }

    /// A decision is never folded into the notice before it.
    #[test]
    fn a_decision_is_not_grouped() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        for _ in 0..2 {
            toasts.push_offer(
                &ctx,
                ToastKind::Info,
                Topic::Attention,
                "Pull?",
                "behind",
                Offer::Accounts,
            );
        }
        assert_eq!(toasts.history.len(), 2);
    }

    /// #137: the list's scroll bar has its own room: no row's dismiss button reaches into it, at
    /// any width, and the count shows after the title.
    #[test]
    fn the_scroll_bar_stays_clear_of_the_dismiss_buttons() {
        for width in [CENTER_WIDTH, 260.0] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            crate::ui::fonts::install(&ctx);
            let mut toasts = Toasts::default();
            for i in 0..50 {
                toasts.push_for(
                    &ctx,
                    ToastKind::Success,
                    Topic::Finished,
                    format!("Fetched {i}"),
                    "Nothing new on any remote.",
                    Some(Path::new("/work/mote")),
                );
            }
            for _ in 0..3 {
                fetched(&mut toasts, &ctx, "/work/mote", "again");
            }
            let mut right = 0.0_f32;
            let mut dismiss = Vec::new();
            let mut texts = Vec::new();
            for _ in 0..3 {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            vec2(width, 700.0),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        right = ui.max_rect().right();
                        let _ = toasts.center(ui);
                    },
                );
                out.textures_delta.clear();
                dismiss = out
                    .platform_output
                    .accesskit_update
                    .into_iter()
                    .flat_map(|u| u.nodes)
                    .filter(|(_, n)| n.label() == Some("Dismiss notification"))
                    .filter_map(|(_, n)| n.bounds())
                    .collect();
                texts = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                        _ => None,
                    })
                    .collect();
            }
            assert!(!dismiss.is_empty(), "no dismiss buttons at {width}");
            let bar = theme::solid_scroll().floating_allocated_width;
            for b in &dismiss {
                assert!(
                    crate::ui::to_f32(b.x1) <= right - bar + 0.5,
                    "a dismiss button ends at {} but the bar starts at {} (width {width})",
                    b.x1,
                    right - bar
                );
            }
            assert!(
                texts.iter().any(|t| t == "  3\u{d7}")
                    || texts.iter().any(|t| t.contains("3\u{d7}")),
                "the count shows: {texts:?}"
            );
        }
    }

    /// The bell opens the center, which marks everything read and lists the notifications; while
    /// it is open, new ones go to the list rather than a card.
    #[test]
    fn opening_the_bell_lists_notifications_and_clears_the_count() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        motion::set_reduced(true);
        let mut toasts = Toasts::default();
        toasts.set_prefs(NotificationPrefs {
            cards: false,
            ..Default::default()
        });
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Fetch failed", "no");
        let frame = |toasts: &mut Toasts, events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(800.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Max), |ui| {
                        let _ = toasts.bell(ui);
                    });
                },
            );
            out.textures_delta.clear();
            out.platform_output
                .accesskit_update
                .map(|u| u.nodes.into_iter().map(|(_, n)| n).collect::<Vec<_>>())
                .unwrap_or_default()
        };
        let nodes = frame(&mut toasts, Vec::new());
        let bell = nodes
            .iter()
            .find(|n| n.label() == Some("Notifications (cards off), 1 unread"))
            .expect("the bell names the unread count");
        let b = bell.bounds().expect("bounds");
        let at = egui::pos2(
            crate::ui::to_f32(f64::midpoint(b.x0, b.x1)),
            crate::ui::to_f32(f64::midpoint(b.y0, b.y1)),
        );
        let mut click = vec![egui::Event::PointerMoved(at)];
        for pressed in [true, false] {
            click.push(egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::default(),
            });
        }
        let _ = frame(&mut toasts, click);
        let nodes = frame(&mut toasts, Vec::new());
        motion::set_reduced(false);
        assert!(toasts.center_open, "the click opened the center");
        assert_eq!(toasts.unread, 0);
        assert!(
            nodes
                .iter()
                .any(|n| n.label().or(n.value()) == Some("Fetch failed")),
            "the center lists it"
        );
        toasts.set_prefs(NotificationPrefs::default());
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Push failed", "no");
        assert!(toasts.items.is_empty(), "no card while the center is open");
        assert_eq!(toasts.history.len(), 2);
    }

    #[test]
    fn a_notification_without_a_repository_keeps_time_beside_a_short_title() {
        use crate::ui::kit::testkit;
        for (title, inline) in [
            ("Update failed", true),
            (
                "Could not install the downloaded update in the current installation folder",
                false,
            ),
        ] {
            let ctx = testkit::ctx();
            let mut toasts = Toasts::default();
            toasts.push(&ctx, ToastKind::Error, Topic::Error, title, "denied");
            let shapes = testkit::frame(&ctx, Vec::new(), |ui| {
                ui.set_max_width(CENTER_WIDTH);
                toasts.center(ui);
            });
            let bounds = |text: &str| {
                shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text() == text => {
                            Some(t.visual_bounding_rect())
                        }
                        _ => None,
                    })
                    .unwrap()
            };
            let title = bounds(title);
            let time = bounds("just now");
            assert!(!title.intersects(time));
            if inline {
                assert!(title.y_range().contains(time.center().y) && title.right() <= time.left());
            } else {
                assert!(time.top() >= title.bottom());
            }
        }
    }

    #[test]
    fn a_long_notification_title_leaves_room_for_its_source_and_time() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        let mut toasts = Toasts::default();
        let title = "Push failed for the feature branch with a long descriptive name";
        toasts.push_for(
            &ctx,
            ToastKind::Error,
            Topic::Error,
            title,
            "denied",
            Some(Path::new("/work/repository")),
        );
        let mut rects = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.set_max_width(CENTER_WIDTH);
                let _ = toasts.center(ui);
            });
            out.textures_delta.clear();
            rects = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t)
                        if t.galley.text() == title
                            || t.galley.text().starts_with("repository  ") =>
                    {
                        Some((t.galley.text().to_owned(), t.visual_bounding_rect()))
                    }
                    _ => None,
                })
                .collect();
        }
        assert_eq!(rects.len(), 2, "{rects:?}");
        assert!(!rects[0].1.intersects(rects[1].1), "{rects:?}");
        assert!(
            rects.iter().all(|(_, r)| r.right() <= CENTER_WIDTH),
            "{rects:?}"
        );
    }

    /// Git ends a push that records unpublished submodule commits with a bare "Aborting"; the
    /// paragraph before it names the submodule.
    #[test]
    fn a_failure_card_says_what_came_before_a_bare_aborting() {
        let raw = "The following submodule paths contain changes that can\nnot be found on any remote:\n  vendor/lib\n\nPlease try\n\n\tgit push --recurse-submodules=on-demand\n\nor cd to the path and use\n\n\tgit push\n\nto push them to a remote.\n\nfatal: Aborting.\nfatal: the remote end hung up unexpectedly";
        let said = card_text(ToastKind::Error, raw, None);
        assert_eq!(
            said.body.as_deref(),
            Some(
                "The following submodule paths contain changes that can\nnot be found on any remote:\nvendor/lib"
            )
        );
        assert_eq!(said.details, Some(raw));
        let alone = card_text(ToastKind::Error, "fatal: Aborting.", None);
        assert_eq!(alone.body.as_deref(), Some("fatal: Aborting."));
    }

    #[test]
    fn a_failure_card_gives_the_remote_hook_reason_before_generic_push_errors() {
        let raw = "Enumerating objects: 27, done.\nremote: Counting objects: 100% (27/27), done.\nremote: error: Changes must be made through a pull request.\n! [remote rejected] main -> main (pre-receive hook declined)\nerror: failed to push some refs";
        let said = card_text(ToastKind::Error, raw, None);
        assert_eq!(
            said.body.as_deref(),
            Some("remote: error: Changes must be made through a pull request.")
        );
        assert_eq!(said.details, Some(raw));
        let raw = "Enumerating objects: 27, done.\nremote: Push denied by policy\nerror: failed to push some refs";
        assert_eq!(
            card_text(ToastKind::Error, raw, None).body.as_deref(),
            Some("remote: Push denied by policy")
        );
    }

    #[test]
    fn a_failure_card_gives_gits_fatal_line_not_its_progress_line() {
        let raw = "git submodule failed: Cloning into 'libs/three'...\n\
                   fatal: unable to access 'https://127.0.0.1:9/o/r.git/': Failed to connect";
        let said = card_text(ToastKind::Error, raw, None);
        assert_eq!(
            said.body.as_deref(),
            Some("fatal: unable to access 'https://127.0.0.1:9/o/r.git/': Failed to connect")
        );
        assert_eq!(said.details, Some(raw), "the tooltip keeps all of it");

        // #268: the lines that continue git's message are part of it.
        let plain = card_text(ToastKind::Error, "something went wrong\nand more", None);
        assert_eq!(
            plain.body.as_deref(),
            Some("something went wrong\nand more")
        );
    }

    /// #268: a refusal that ends in a colon goes on to say what it is about (the files), and
    /// the card shows that part too, a few lines of it.
    #[test]
    fn a_failure_card_keeps_the_lines_after_gits_colon() {
        let raw = "git merge failed: error: Your local changes to the following files would be overwritten by merge:\n\tstaged.txt\nPlease commit your changes or stash them before you merge.\nAborting";
        let said = card_text(ToastKind::Error, raw, None);
        assert_eq!(
            said.body.as_deref(),
            Some(
                "git merge failed: error: Your local changes to the following files would be overwritten by merge:\nstaged.txt\nPlease commit your changes or stash them before you merge.\nAborting"
            )
        );
        let many = format!(
            "error: Your local changes to the following files would be overwritten by merge:\n{}\nAborting",
            (1..=9)
                .map(|n| format!("\tfile{n}.txt"))
                .collect::<Vec<_>>()
                .join("\n")
        );
        let said = card_text(ToastKind::Error, &many, None);
        assert_eq!(
            said.body.as_deref(),
            Some(
                "error: Your local changes to the following files would be overwritten by merge:\nfile1.txt\nfile2.txt\nfile3.txt…"
            )
        );
        assert_eq!(
            said.details,
            Some(many.as_str()),
            "the rest is in the details"
        );
        let two = "error: Your local changes to the following files would be overwritten by merge:\n\ta.txt\n\tb.txt\nPlease commit your changes or stash them before you merge.\nAborting";
        assert_eq!(
            card_text(ToastKind::Error, two, None).body.as_deref(),
            Some(
                "error: Your local changes to the following files would be overwritten by merge:\na.txt\nb.txt\nPlease commit your changes or stash them before you merge."
            ),
            "a cut after a whole sentence gets no ellipsis"
        );
        // A remote's reason is followed by git's own lines about the refused ref; those are not
        // part of it.
        let raw = "remote: error: Changes must be made through a pull request.\nremote: error: See the branch rules.\n! [remote rejected] main -> main (pre-receive hook declined)\nerror: failed to push some refs";
        assert_eq!(
            card_text(ToastKind::Error, raw, None).body.as_deref(),
            Some(
                "remote: error: Changes must be made through a pull request.\nremote: error: See the branch rules."
            )
        );
    }

    /// #268: git's identity refusal is a page of instructions for a terminal, ending in its
    /// reason; the card says what is missing and opens the settings that set it.
    #[test]
    fn a_failure_for_a_missing_identity_says_where_to_set_it() {
        let ctx = egui::Context::default();
        let mut toasts = Toasts::default();
        let raw = "git merge failed: Committer identity unknown\n\n*** Please tell me who you are.\n\nRun\n\n  git config --global user.email \"you@example.com\"\n  git config --global user.name \"Your Name\"\n\nto set your account's default identity.\nOmit --global to set the identity only in this repository.\n\nfatal: unable to auto-detect email address (got 'ada@pc.(none)')";
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Merge failed", raw);
        let t = &toasts.items[0];
        assert_eq!(t.offer, Some(Offer::GitSettings));
        let said = card_text(t.kind, &t.body, t.help);
        assert_eq!(said.body.as_deref(), t.help);
        assert!(
            said.body
                .as_deref()
                .is_some_and(|b| b.contains("name and email")),
            "{said:?}"
        );
        assert_eq!(said.details, Some(raw));
    }

    /// #268: one very long line is cut to a few lines.
    #[test]
    fn a_failure_card_cuts_a_very_long_line() {
        let raw = format!("error: {}", "word ".repeat(700));
        let said = card_text(ToastKind::Error, &raw, None);
        let body = said.body.expect("a body");
        assert!(body.chars().count() <= BODY_CHARS + 1, "{}", body.len());
        assert!(body.ends_with('…'), "{body}");
        assert_eq!(said.details, Some(raw.as_str()));

        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        let mut toasts = Toasts::default();
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Merge failed", &raw);
        frame_keeping_clear(&ctx, &mut toasts, 0.1, None);
        let stack = frame_keeping_clear(&ctx, &mut toasts, 0.15, None);
        assert!(stack.height() < 200.0, "{stack:?}");
    }

    /// The center says what the card says: a known git failure as its hint, git's own output in
    /// the tooltip and the copy, not as the text.
    #[test]
    fn the_center_explains_a_failure_like_its_card() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        motion::set_reduced(true);
        let mut toasts = Toasts::default();
        let raw = "! [rejected]        main -> main (fetch first)\nerror: failed to push some refs";
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Push failed", raw);
        let e = &toasts.history[0];
        let hint = card_text(e.kind, &e.body, e.help)
            .body
            .expect("a hint")
            .into_owned();
        assert_ne!(hint, raw.lines().next().unwrap_or_default());
        let mut labels = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let _ = toasts.center(ui);
            });
            out.textures_delta.clear();
            labels = out
                .platform_output
                .accesskit_update
                .map(|u| {
                    u.nodes
                        .into_iter()
                        .filter_map(|(_, n)| n.label().or(n.value()).map(str::to_owned))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
        }
        motion::set_reduced(false);
        assert!(labels.contains(&hint), "{labels:?}");
        assert!(
            !labels.iter().any(|l| l.contains("[rejected]")),
            "{labels:?}"
        );
    }

    #[test]
    fn only_a_failure_in_the_center_offers_copy() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        motion::set_reduced(true);
        let mut toasts = Toasts::default();
        toasts.push(&ctx, ToastKind::Success, Topic::Finished, "Pushed", "main");
        toasts.push(&ctx, ToastKind::Info, Topic::Confirmation, "Copied", "abc");
        let copies = |toasts: &mut Toasts| {
            let mut n = 0;
            for _ in 0..3 {
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    let _ = toasts.center(ui);
                });
                out.textures_delta.clear();
                n = out.platform_output.accesskit_update.map_or(0, |u| {
                    u.nodes
                        .iter()
                        .filter(|(_, n)| n.label() == Some("Copy"))
                        .count()
                });
            }
            n
        };
        assert_eq!(copies(&mut toasts), 0);
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Fetch failed", "no");
        assert_eq!(copies(&mut toasts), 1);
        motion::set_reduced(false);
    }

    #[test]
    fn the_center_closes_when_its_settings_link_opens_settings() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        crate::ui::fonts::install(&ctx);
        motion::set_reduced(true);
        let mut toasts = Toasts::default();
        toasts.push(&ctx, ToastKind::Error, Topic::Error, "Fetch failed", "no");
        let frame = |toasts: &mut Toasts, events: Vec<egui::Event>| {
            let mut settings = false;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(800.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Max), |ui| {
                        settings = toasts.bell(ui).value;
                    });
                },
            );
            out.textures_delta.clear();
            let nodes = out
                .platform_output
                .accesskit_update
                .map(|u| u.nodes.into_iter().map(|(_, n)| n).collect::<Vec<_>>())
                .unwrap_or_default();
            (nodes, settings)
        };
        let click = |nodes: &[egui::accesskit::Node], label: &str| {
            let b = nodes
                .iter()
                .find(|n| n.label() == Some(label))
                .and_then(egui::accesskit::Node::bounds)
                .unwrap_or_else(|| panic!("{label} is drawn"));
            let at = egui::pos2(
                crate::ui::to_f32(f64::midpoint(b.x0, b.x1)),
                crate::ui::to_f32(f64::midpoint(b.y0, b.y1)),
            );
            let mut events = vec![egui::Event::PointerMoved(at)];
            for pressed in [true, false] {
                events.push(egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::default(),
                });
            }
            events
        };
        let (nodes, _) = frame(&mut toasts, Vec::new());
        let (_, _) = frame(&mut toasts, click(&nodes, "Notifications"));
        let (nodes, _) = frame(&mut toasts, Vec::new());
        assert!(toasts.center_open, "the click opened the center");
        let (_, settings) = frame(&mut toasts, click(&nodes, "Notification settings"));
        let (nodes, _) = frame(&mut toasts, Vec::new());
        motion::set_reduced(false);
        assert!(settings, "the link asks for Settings");
        assert!(!toasts.center_open, "the center closed for it");
        assert!(
            !nodes
                .iter()
                .any(|n| n.label() == Some("Notification settings")),
            "and is no longer drawn"
        );
    }
}
