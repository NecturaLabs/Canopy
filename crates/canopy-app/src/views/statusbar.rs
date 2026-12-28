//! The status bar: branch, sync state, repository state and the running job.

use egui::{FontId, Layout, Rect, RichText, Ui, UiBuilder};
use egui_phosphor::regular as icon;

use crate::action::Action;
use crate::tab::RepoTab;
use crate::ui::kit::chip::Chip;
use crate::ui::kit::overlay::TooltipExt;
use crate::ui::kit::progress::Spinner;
use crate::ui::kit::{Size, menu};
use crate::ui::meaning::Meaning;
use crate::ui::theme::{self, palette};
use crate::ui::toast::Toasts;
use crate::ui::widgets::{elide_middle, text_width};
use crate::updater::{InstallState, UpdateState};
use crate::views::commit_detail::without_icons;
use crate::views::dialogs::Dialog;
use crate::views::settings_screen::Section;
use crate::worker::Op;

/// One side of a branch's count against its upstream, with its arrow; nothing when there is none.
fn sync_count(arrow: char, n: usize, shown: &str) -> String {
    if n > 0 {
        format!("{arrow}{shown}")
    } else {
        String::new()
    }
}

/// Room between the status bar's items, and at its ends.
const ITEM_GAP: f32 = 14.0;
const END_PAD: f32 = 10.0;
/// The most of the bar the branch name takes, as a share of its width and in points; a longer
/// one is cut in its middle.
const BRANCH_SHARE: f32 = 0.32;
const BRANCH_MAX: f32 = 320.0;
/// The same for the upstream's name in the sync state.
const UPSTREAM_SHARE: f32 = 0.24;
const UPSTREAM_MAX: f32 = 240.0;

/// `before`, `name` and `after` on one line no wider than `max` in `font`, `name` cut in its
/// middle when the whole would be wider; and whether it was cut.
fn fit(ui: &Ui, font: &FontId, max: f32, before: &str, name: &str, after: &str) -> (String, bool) {
    let room = max - text_width(ui, before, font) - text_width(ui, after, font);
    let shown = elide_middle(ui, name, font, room.max(0.0));
    let cut = shown != name;
    (format!("{before}{shown}{after}"), cut)
}

/// A clickable chip that keeps the spoken name it had as a framed button, which says what a click
/// does more plainly than the chip's text.
fn chip(ui: &mut Ui, chip: Chip, spoken: &str) -> egui::Response {
    let response = chip.show(ui);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, spoken));
    response
}

/// A label whose spoken name is `spoken` rather than its text, which may be cut or carry
/// icons.
fn spoken_label(ui: &mut Ui, text: impl Into<egui::WidgetText>, spoken: &str) -> egui::Response {
    let response = ui.label(text);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, spoken));
    response
}

/// The running-job spinner.
fn spinner(ui: &mut Ui, what: &str) {
    Spinner::new().size(Size::Xs).label(what).show(ui);
}

/// Draws the status bar.
pub fn show(
    ui: &mut Ui,
    tab: Option<&RepoTab>,
    git_version: &str,
    update: &UpdateState,
    install: &InstallState,
    notifications: &mut Toasts,
    actions: &mut Vec<Action>,
) {
    ui.horizontal_centered(|ui| {
        // The right-hand cluster (the bell, an update) always keeps its room: the left side gets
        // what it left last frame and is clipped there, so a long name can never push it off.
        let bar = ui.max_rect();
        let right_id = ui.id().with("status-right-width");
        let right_width: f32 = ui.ctx().data(|d| d.get_temp(right_id)).unwrap_or(0.0);
        let left_rect = Rect::from_min_max(
            bar.min,
            egui::pos2(
                (bar.max.x - right_width - ITEM_GAP).max(bar.min.x),
                bar.max.y,
            ),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(left_rect)
                .layout(Layout::left_to_right(egui::Align::Center)),
            |ui| {
                ui.shrink_clip_rect(left_rect);
                left(ui, tab, bar.width(), actions);
            },
        );
        let right = ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
            right_cluster(ui, git_version, update, install, notifications, actions);
        });
        let width = bar.max.x - right.response.rect.min.x;
        if (width - right_width).abs() > 0.5 {
            ui.ctx().data_mut(|d| d.insert_temp(right_id, width));
            ui.ctx()
                .request_discard("the status bar's right-hand cluster changed width");
        }
    });
}

/// The status bar's left side: branch, sync state, repository state and the running job, with
/// names capped to their share of the bar's `bar_width`.
fn left(ui: &mut Ui, tab: Option<&RepoTab>, bar_width: f32, actions: &mut Vec<Action>) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let font = FontId::proportional(m.meta_size);
    let branch_max = (bar_width * BRANCH_SHARE).min(BRANCH_MAX);
    let upstream_max = (bar_width * UPSTREAM_SHARE).min(UPSTREAM_MAX);
    ui.add_space(END_PAD);
    ui.spacing_mut().item_spacing.x = ITEM_GAP;
    let small = |t: String, c| RichText::new(t).size(m.meta_size).color(c);
    if let Some(tab) = tab {
        if let Some(s) = &tab.snap {
            let name = s.head.label();
            let before = format!("{}  ", icon::GIT_BRANCH);
            let after = if s.head.branch.is_some() && s.head.oid.is_none() {
                " (no commits yet)"
            } else {
                ""
            };
            let (shown, cut) = fit(ui, &font, branch_max, &before, &name, after);
            let spoken = format!("{name}{after}");
            let label = spoken_label(ui, small(shown, p.text_dim), &spoken);
            if cut {
                label.kit_tooltip(name.as_str()).show();
            }
            if let Some(b) = s.current_branch() {
                whole(ui, "sync", |ui| match &b.upstream {
                    Some(u) if b.ahead == 0 && b.behind == 0 => {
                        let before = format!("{}  Up to date with ", icon::CHECK);
                        let (shown, cut) = fit(ui, &font, upstream_max, &before, u, "");
                        let spoken = format!("Up to date with {u}");
                        let label = spoken_label(ui, small(shown, p.text_faint), &spoken);
                        if cut {
                            label.kit_tooltip(spoken.as_str()).show();
                        }
                    }
                    Some(u) => {
                        let ahead = crate::number_format::count(ui, b.ahead);
                        let behind = crate::number_format::count(ui, b.behind);
                        let spoken = format!("{ahead} ahead, {behind} behind {u}");
                        let up = sync_count('↑', b.ahead, &ahead);
                        let down = sync_count('↓', b.behind, &behind);
                        let gap = if up.is_empty() || down.is_empty() {
                            ""
                        } else {
                            " "
                        };
                        let before = format!("{up}{gap}{down}  ");
                        let (shown, cut) = fit(ui, &font, upstream_max, &before, u, "");
                        // The counts have the colours they have on Push and Pull; the upstream is
                        // no link and does not look like one.
                        let rest = shown
                            .strip_prefix(&format!("{up}{gap}{down}"))
                            .unwrap_or(&shown)
                            .to_owned();
                        let mut text = egui::text::LayoutJob::default();
                        for (part, color) in [
                            (up, Meaning::Ahead.color(p)),
                            (format!("{gap}{down}"), Meaning::Behind.color(p)),
                            (rest, p.text_dim),
                        ] {
                            text.append(&part, 0.0, egui::TextFormat::simple(font.clone(), color));
                        }
                        let label = spoken_label(ui, text, &spoken);
                        if cut {
                            label.kit_tooltip(spoken.as_str()).show();
                        }
                    }
                    None if s.remotes.is_empty() => {
                        without_icons(ui.label(small(
                            format!("{}  Local only", icon::HARD_DRIVES),
                            p.text_faint,
                        )))
                        .kit_tooltip("This repository has no remote")
                        .extra(true)
                        .show();
                    }
                    None => {
                        let (text, tip, name) = unpublished(s, b);
                        let before = format!("{}  ", icon::CLOUD_SLASH);
                        let shown = match name
                            .as_deref()
                            .and_then(|n| text.split_once(n).map(|(head, tail)| (n, head, tail)))
                        {
                            Some((n, head, tail)) => {
                                let lead = format!("{before}{head}");
                                fit(ui, &font, upstream_max, &lead, n, tail).0
                            }
                            None => format!("{before}{text}"),
                        };
                        spoken_label(ui, small(shown, p.text_faint), &text)
                            .kit_tooltip(tip)
                            .extra(true)
                            .show();
                    }
                });
            }
            if s.state != canopy_core::RepoState::Clean {
                whole(ui, "state", |ui| {
                    without_icons(ui.label(small(
                        format!("{}  {}", icon::WARNING, s.state.label()),
                        p.warning,
                    )));
                });
            }
            let n = s.status.changed();
            if n > 0 {
                whole(ui, "changed", |ui| {
                    let changed = crate::number_format::count(ui, n);
                    without_icons(ui.label(small(
                        format!("{}  {changed} changed", icon::PENCIL_SIMPLE_LINE),
                        p.text_faint,
                    )));
                });
            }
        }
        whole(ui, "job", |ui| {
            if let Some(job) = &tab.running {
                spinner(ui, job);
                let mut t = job.clone();
                if let Some(pr) = &tab.progress {
                    t.push_str("  ·  ");
                    t.push_str(pr);
                }
                ui.label(small(t, p.accent));
            } else if let Some(line) = &tab.progress {
                // A download for a read in a partial clone, outside any operation.
                spinner(ui, "files");
                ui.label(small(line.clone(), p.accent));
            }
        });
        let missing = tab.lfs.not_downloaded();
        if missing > 0 && tab.running.is_none() {
            whole(ui, "lfs", |ui| {
                let label = format!(
                    "{missing} LFS file{} not downloaded  ·  Download",
                    if missing == 1 { "" } else { "s" }
                );
                let reason = tab.lfs.unavailable();
                let resp = chip(
                    ui,
                    Meaning::NeedsAttention
                        .chip(label.clone())
                        .icon(icon::CLOUD_SLASH)
                        .id_salt("status-lfs")
                        .tooltip(reason.clone().unwrap_or_else(|| {
                            "These files hold only a pointer. Click to download their content \
                         (git lfs pull)."
                                .to_owned()
                        })),
                    &label,
                );
                if resp.clicked() {
                    // Without git-lfs the dialog says why and what to install.
                    actions.push(if reason.is_some() {
                        Action::Lfs(crate::views::dialogs::LfsPage::Files)
                    } else {
                        Action::Op(Op::LfsPull)
                    });
                }
            });
        }
        if let Some(remote) = &tab.downloads_refused {
            whole(ui, "trust", |ui| {
                let resp = chip(
                    ui,
                    Meaning::NeedsAttention
                        .chip("Downloads off  ·  Trust…")
                        .icon(icon::SHIELD_WARNING)
                        .id_salt("status-trust")
                        .tooltip(format!(
                            "This partial clone needs files from {remote}. Canopy downloads them \
                         only for a trusted repository. Click to choose."
                        )),
                    "Downloads off, trust this repository",
                );
                if resp.clicked() {
                    actions.push(Action::OpenDialog(Dialog::Trust {
                        repo: tab.trust_folders.first().unwrap_or(&tab.path).clone(),
                        folders: tab.trust_folders.clone(),
                    }));
                }
            });
        }
    } else {
        without_icons(ui.label(small(
            format!("{}  No repository open", icon::FOLDER_OPEN),
            p.text_dim,
        )));
    }
}

/// Draws one item of the status bar's left side only when it fits whole in what is left of the
/// bar, so a narrow window leaves an item out rather than cutting it mid-word. The item's width
/// is the one it had when last drawn; a changed width is drawn again in a discarded pass.
fn whole(ui: &mut Ui, key: &str, add: impl FnOnce(&mut Ui)) {
    let id = ui.id().with(("status-item", key));
    let known: Option<f32> = ui.ctx().data(|d| d.get_temp(id));
    let room = ui.available_width();
    if known.is_some_and(|width| width > room) {
        return;
    }
    let width = ui.scope(add).response.rect.width();
    if known != Some(width) {
        ui.ctx().data_mut(|d| d.insert_temp(id, width));
        if width > room {
            ui.ctx().request_discard("a status bar item did not fit");
        }
    }
}

/// The bell at the bar's right end, in a layout from right to left. It is there whatever else the
/// bar says: the notification center opens from it.
pub fn bell(ui: &mut Ui, notifications: &mut Toasts, actions: &mut Vec<Action>) {
    ui.add_space(END_PAD);
    if notifications.bell(ui).value {
        actions.push(Action::SettingsGroup(
            Section::Notifications,
            "Notifications",
        ));
    }
}

/// The status bar's right-hand cluster, laid out right to left: the bell, then an update or a
/// missing git.
fn right_cluster(
    ui: &mut Ui,
    git_version: &str,
    update: &UpdateState,
    install: &InstallState,
    notifications: &mut Toasts,
    actions: &mut Vec<Action>,
) {
    let p = palette(ui.ctx());
    let m = theme::metrics();
    let small = |t: String, c| RichText::new(t).size(m.meta_size).color(c);
    ui.spacing_mut().item_spacing.x = ITEM_GAP;
    bell(ui, notifications, actions);
    if let InstallState::Running { build, .. } = install {
        let name = crate::build_info::name(build);
        ui.label(small(format!("Updating to {name}…"), p.accent));
        spinner(ui, "the update");
    } else if let InstallState::Done {
        installed: crate::selfupdate::Installed { exe: Some(exe), .. },
        ..
    } = install
    {
        let resp = chip(
            ui,
            Meaning::Update
                .chip("Restart to finish updating")
                .icon(icon::ARROW_CLOCKWISE)
                .id_salt("status-restart")
                .tooltip("Close Canopy and start the new build"),
            "Restart to finish updating",
        );
        if resp.clicked() {
            actions.push(Action::RestartInto(exe.clone()));
        }
    } else if let UpdateState::Available(a) = update {
        let v = a.label();
        let label = format!("Canopy {v} is available");
        let resp = chip(
            ui,
            Meaning::Update
                .chip(label.clone())
                .icon(icon::ARROW_CIRCLE_UP)
                .id_salt("status-update")
                .tooltip("See what's new and download it"),
            &label,
        );
        let page = a.page();
        menu::context(&resp, |m| {
            if m.item(icon::ARROW_SQUARE_OUT, "Release notes and downloads")
                .show(m.ui)
                .clicked()
            {
                actions.push(Action::OpenUrl(page.clone()));
            }
            if m.item(icon::X, "Skip this version").show(m.ui).clicked() {
                actions.push(Action::SkipVersion(a.skip_key()));
            }
        });
        if resp.clicked() {
            actions.push(Action::ShowUpdate);
        }
    }
    // The version itself is in About; here only its absence, which breaks every change.
    if !git_version.is_empty() && !git_version.starts_with("git version ") {
        without_icons(ui.label(small(format!("{}  {git_version}", icon::WARNING), p.danger)))
            .kit_tooltip("Install Git and make sure it is on your PATH")
            .show();
    }
}

/// The remote branch with the name of `branch`, which has no upstream, as `remote/branch`, and
/// whether it is at the same commit. Where several remotes have one, it is the one a push goes to.
pub(crate) fn untracked_remote(
    snap: &canopy_core::RepoSnapshot,
    branch: &canopy_core::BranchInfo,
) -> Option<(String, bool)> {
    let to = pushes_to(snap);
    let there = snap
        .remote_branches
        .iter()
        .filter(|r| r.branch == branch.name)
        .min_by_key(|r| Some(r.remote.as_str()) != to)?;
    let same = branch.target.is_some() && branch.target == there.target;
    Some((format!("{}/{}", there.remote, there.branch), same))
}

/// Where a push without an upstream goes (`Repo::push`): `origin`, else the only remote.
fn pushes_to(snap: &canopy_core::RepoSnapshot) -> Option<&str> {
    match snap.remotes.as_slice() {
        remotes if remotes.iter().any(|r| r.name == "origin") => Some("origin"),
        [only] => Some(only.name.as_str()),
        _ => None,
    }
}

/// Whether pushing `branch`, which has no upstream, puts it on a remote that lacks it: Push then
/// says Publish.
pub(crate) fn push_publishes(
    snap: &canopy_core::RepoSnapshot,
    branch: &canopy_core::BranchInfo,
) -> bool {
    // With several remotes and none called origin, a push without an upstream is refused.
    let Some(to) = pushes_to(snap) else {
        return false;
    };
    branch.upstream.is_none()
        && !snap
            .remote_branches
            .iter()
            .any(|r| r.branch == branch.name && r.remote == to)
}

/// What the status bar says about a branch with no upstream, and a tooltip for it: that it is
/// not published, or, when a remote branch of the same name exists, that it is there but not
/// tracked.
fn unpublished(
    snap: &canopy_core::RepoSnapshot,
    branch: &canopy_core::BranchInfo,
) -> (String, String, Option<String>) {
    let pushes_to = pushes_to(snap);
    let Some((name, same)) = untracked_remote(snap, branch) else {
        let tip = if pushes_to.is_some() || snap.remotes.is_empty() {
            "No remote has this branch. Publish pushes it."
        } else {
            "No remote has this branch. With several remotes and no origin, Push cannot choose one: \
             set it with git push -u."
        };
        return ("Not published".to_owned(), tip.to_owned(), None);
    };
    let there = name.strip_suffix(&format!("/{}", branch.name));
    let text = format!("Not tracking {name}");
    let tip = if same && pushes_to == there {
        format!(
            "This branch has no upstream. Push sets {name}, at the same commit, as its upstream."
        )
    } else if let Some(remote) = pushes_to.filter(|r| Some(*r) != there) {
        format!(
            "This branch has no upstream, and {name} is not where Publish pushes: it \
             creates {remote}/{} and sets that as its upstream.",
            branch.name
        )
    } else if pushes_to.is_none() {
        format!(
            "This branch has no upstream, and {name} exists. With several remotes and no origin, \
             Push cannot choose one: set it with git push -u."
        )
    } else {
        format!("This branch has no upstream, and {name} is at another commit.")
    };
    (text, tip, Some(name))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// Push says Publish only where the push goes through: with several remotes and none called
    /// origin git has nowhere to send a branch without an upstream.
    #[test]
    fn publish_is_offered_only_where_a_push_has_somewhere_to_go() {
        let branch = canopy_core::BranchInfo {
            name: "topic".into(),
            target: None,
            is_head: true,
            upstream: None,
            ahead: 0,
            behind: 0,
            worktree: None,
        };
        for (remotes, publishes) in [
            (&["origin"][..], true),
            (&["fork"], true),
            (&["fork", "origin"], true),
            (&["fork", "upstream"], false),
            (&[], false),
        ] {
            let snap = canopy_core::RepoSnapshot {
                remotes: remotes
                    .iter()
                    .map(|name| canopy_core::RemoteInfo {
                        name: (*name).into(),
                        url: None,
                        default_branch: None,
                    })
                    .collect(),
                ..Default::default()
            };
            assert_eq!(push_publishes(&snap, &branch), publishes, "{remotes:?}");
            let refused = unpublished(&snap, &branch).1.contains("cannot choose");
            assert_eq!(refused, remotes.len() > 1 && !publishes, "{remotes:?}");
        }
    }

    /// A branch with no upstream is "not published" only when no remote has it.
    #[test]
    fn an_untracked_branch_says_whether_a_remote_has_it() {
        let oid = |hex: &str| canopy_core::Oid::from_str(hex).expect("an id");
        let (a, b) = (
            oid("1111111111111111111111111111111111111111"),
            oid("2222222222222222222222222222222222222222"),
        );
        let branch = canopy_core::BranchInfo {
            name: "feature/graph".into(),
            target: Some(a),
            is_head: true,
            upstream: None,
            ahead: 0,
            behind: 0,
            worktree: None,
        };
        let remote = |remote: &str, branch: &str, target| canopy_core::RemoteBranchInfo {
            remote: remote.into(),
            branch: branch.into(),
            target: Some(target),
        };
        let mut snap = canopy_core::RepoSnapshot::default();
        assert_eq!(unpublished(&snap, &branch).0, "Not published");
        snap.remote_branches = vec![remote("origin", "main", a)];
        assert_eq!(unpublished(&snap, &branch).0, "Not published");
        snap.remote_branches = vec![remote("origin", "feature/graph", a)];
        assert_eq!(
            unpublished(&snap, &branch).0,
            "Not tracking origin/feature/graph"
        );
        let there = |same| Some(("origin/feature/graph".to_owned(), same));
        assert_eq!(untracked_remote(&snap, &branch), there(true));
        snap.remote_branches = vec![remote("origin", "feature/graph", b)];
        assert_eq!(untracked_remote(&snap, &branch), there(false));
        assert_eq!(
            unpublished(&snap, &branch).0,
            "Not tracking origin/feature/graph"
        );
    }

    /// Push says Publish only where it puts the branch on a remote that lacks it.
    #[test]
    fn push_says_publish_only_when_it_publishes() {
        let branch = |upstream: Option<&str>| canopy_core::BranchInfo {
            name: "topic".into(),
            target: None,
            is_head: true,
            upstream: upstream.map(str::to_owned),
            ahead: 0,
            behind: 0,
            worktree: None,
        };
        let publishes = |remotes: &[&str], there: &[&str], upstream| {
            let snap = canopy_core::RepoSnapshot {
                remotes: remotes
                    .iter()
                    .map(|name| canopy_core::RemoteInfo {
                        name: (*name).into(),
                        url: None,
                        default_branch: None,
                    })
                    .collect(),
                remote_branches: there
                    .iter()
                    .map(|remote| canopy_core::RemoteBranchInfo {
                        remote: (*remote).into(),
                        branch: "topic".into(),
                        target: None,
                    })
                    .collect(),
                ..Default::default()
            };
            push_publishes(&snap, &branch(upstream))
        };
        assert!(publishes(&["origin"], &[], None));
        assert!(!publishes(&["origin"], &["origin"], None), "already there");
        assert!(!publishes(&["origin"], &[], Some("origin/topic")));
        assert!(
            publishes(&["origin", "fork"], &["fork"], None),
            "it goes to origin, which lacks it"
        );
        assert!(!publishes(&["a", "b"], &["b"], None), "nowhere to go");
        assert!(!publishes(&[], &[], None), "no remote");
    }

    /// The tooltip promises an upstream only where a push without one would really set it: to
    /// `origin`, else the only remote, and not at all with several remotes and no `origin`.
    #[test]
    fn the_untracked_tooltip_promises_only_what_the_push_does() {
        let oid =
            canopy_core::Oid::from_str("1111111111111111111111111111111111111111").expect("an id");
        let branch = canopy_core::BranchInfo {
            name: "feature/graph".into(),
            target: Some(oid),
            is_head: true,
            upstream: None,
            ahead: 0,
            behind: 0,
            worktree: None,
        };
        let tip = |remotes: &[&str], branch_on: &str| {
            let snap = canopy_core::RepoSnapshot {
                remotes: remotes
                    .iter()
                    .map(|name| canopy_core::RemoteInfo {
                        name: (*name).into(),
                        url: None,
                        default_branch: None,
                    })
                    .collect(),
                remote_branches: vec![canopy_core::RemoteBranchInfo {
                    remote: branch_on.into(),
                    branch: "feature/graph".into(),
                    target: Some(oid),
                }],
                ..Default::default()
            };
            unpublished(&snap, &branch).1
        };
        let promise = "Push sets fork/feature/graph";
        assert!(tip(&["fork"], "fork").contains(promise), "the only remote");
        let several = tip(&["origin", "fork"], "fork");
        assert!(!several.contains(promise), "{several}");
        assert!(several.contains("origin/feature/graph"), "{several}");
        let none = tip(&["upstream", "fork"], "fork");
        assert!(!none.contains(promise), "{none}");
        assert!(none.contains("git push -u"), "{none}");
        assert!(
            tip(&["origin", "fork"], "origin").contains("Push sets origin/feature/graph"),
            "origin is where it goes"
        );
    }

    /// A11Y-16 (adopts the a11y draft `a11y_5`): no icon glyph is part of a spoken name in the
    /// status bar, and the sync state reads as words.
    #[test]
    fn the_status_bar_speaks_no_icon_glyphs() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        ctx.enable_accesskit();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let mut snap = canopy_core::RepoSnapshot {
            state: canopy_core::RepoState::Merge,
            ..Default::default()
        };
        snap.head.branch = Some("main".into());
        snap.branches.push(canopy_core::BranchInfo {
            name: "main".into(),
            is_head: true,
            upstream: Some("origin/main".into()),
            ahead: 2,
            behind: 1,
            target: None,
            worktree: None,
        });
        tab.snap = Some(Arc::new(snap));
        let mut spoken = Vec::new();
        for _ in 0..2 {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                show(
                    ui,
                    Some(&tab),
                    "git: command not found",
                    &UpdateState::default(),
                    &InstallState::default(),
                    &mut Toasts::default(),
                    &mut Vec::new(),
                );
            });
            out.textures_delta.clear();
            spoken = out
                .platform_output
                .accesskit_update
                .map(|u| {
                    u.nodes
                        .iter()
                        .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
        }
        let glyphs: Vec<_> = spoken
            .iter()
            .filter(|l| l.chars().any(|c| ('\u{e000}'..='\u{f8ff}').contains(&c)))
            .collect();
        assert!(glyphs.is_empty(), "labels with icon glyphs: {glyphs:?}");
        for wanted in ["main", "2 ahead, 1 behind origin/main", "Merging"] {
            assert!(
                spoken.iter().any(|l| l.starts_with(wanted)),
                "{wanted:?} not in {spoken:?}"
            );
        }
    }

    /// Only the side there is something on is counted.
    #[test]
    fn the_sync_count_leaves_a_zero_side_out() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        for (ahead, behind, wanted) in [
            (0, 2, "↓2  origin/main"),
            (3, 0, "↑3  origin/main"),
            (3, 2, "↑3 ↓2  origin/main"),
        ] {
            let mut snap = canopy_core::RepoSnapshot::default();
            snap.head.branch = Some("main".into());
            snap.branches.push(canopy_core::BranchInfo {
                name: "main".into(),
                is_head: true,
                upstream: Some("origin/main".into()),
                ahead,
                behind,
                target: None,
                worktree: None,
            });
            let tab = crate::app::test_tab(snap);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                show(
                    ui,
                    Some(&tab),
                    "git version 2.53.0",
                    &UpdateState::default(),
                    &InstallState::default(),
                    &mut Toasts::default(),
                    &mut Vec::new(),
                );
            });
            out.textures_delta.clear();
            let painted: Vec<String> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            assert!(
                painted.iter().any(|t| t == wanted),
                "{wanted} not in {painted:?}"
            );
        }
    }
    #[test]
    fn number_format_applies_to_the_status_bars_spoken_sync_count() {
        let ctx = crate::ui::kit::testkit::ctx();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            "fixture".into(),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let mut snapshot = canopy_core::RepoSnapshot::default();
        snapshot.head.branch = Some("main".into());
        snapshot.branches.push(canopy_core::BranchInfo {
            name: "main".into(),
            is_head: true,
            upstream: Some("origin/main".into()),
            ahead: 1_234,
            behind: 5_678,
            target: None,
            worktree: None,
        });
        tab.snap = Some(Arc::new(snapshot));
        crate::number_format::set_for_frame(&ctx, crate::number_format::NumberFormat::Dot);

        let nodes = crate::ui::kit::testkit::spoken(&ctx, |ui| {
            show(
                ui,
                Some(&tab),
                "git",
                &UpdateState::default(),
                &InstallState::default(),
                &mut Toasts::default(),
                &mut Vec::new(),
            );
        });
        assert!(
            nodes
                .iter()
                .any(|node| node.value.as_deref() == Some("1.234 ahead, 5.678 behind origin/main")),
            "{nodes:?}"
        );
    }

    /// A branch name too long for the bar is cut in its middle to its share of the bar, and the
    /// rest of the bar, the bell included, stays on screen (audit F1).
    #[test]
    fn a_long_branch_name_never_pushes_the_bell_off_the_bar() {
        let ctx = egui::Context::default();
        crate::ui::fonts::install(&ctx);
        theme::apply(&ctx, theme::ThemeId::Midnight, theme::Appearance::STILL);
        ctx.enable_accesskit();
        let (worker, _, _) = crate::worker::Worker::detached();
        let mut tab = RepoTab::with_worker(
            std::path::PathBuf::from("fixture"),
            100,
            crate::settings::DiffPrefs::default(),
            worker,
        );
        let long = format!("feature/{}-end", "very-long-branch-name-".repeat(6));
        assert!(long.chars().count() > 140);
        let mut snap = canopy_core::RepoSnapshot::default();
        snap.head.branch = Some(long.clone());
        snap.remotes.push(canopy_core::RemoteInfo {
            name: "origin".into(),
            url: None,
            default_branch: None,
        });
        snap.branches.push(canopy_core::BranchInfo {
            name: long.clone(),
            is_head: true,
            upstream: None,
            ahead: 0,
            behind: 0,
            target: None,
            worktree: None,
        });
        snap.status.unstaged = (0..3)
            .map(|i| canopy_core::FileEntry {
                path: format!("file{i}.txt"),
                old_path: None,
                kind: canopy_core::ChangeKind::Modified,
                additions: 0,
                deletions: 0,
                lfs: false,
                old_mode: None,
                new_mode: None,
            })
            .collect();
        tab.snap = Some(Arc::new(snap));
        for width in [900.0, 640.0, 420.0] {
            let nodes = bar_nodes(&ctx, &tab, width);
            let find = |name: &str| {
                nodes
                    .iter()
                    .find(|(l, _)| l.starts_with(name))
                    .map_or_else(|| panic!("{name:?} not in {nodes:?}"), |(_, b)| *b)
            };
            let bell = find("Notifications");
            assert!(
                bell.x0 >= 0.0 && bell.x1 <= f64::from(width),
                "{width}: bell at {bell:?}"
            );
            let branch = find(&long);
            assert!(
                branch.x1 - branch.x0 <= f64::from(BRANCH_MAX),
                "branch {branch:?}"
            );
            // Every other item is drawn whole before the bell, or left out; none is cut.
            for (name, at) in nodes
                .iter()
                .filter(|(l, _)| !l.starts_with("Notifications"))
            {
                assert!(
                    at.x1 <= bell.x0,
                    "{width}: {name:?} at {at:?} runs into {bell:?}"
                );
            }
            if width >= 900.0 {
                find("Not published");
                find("3 changed");
            }
        }
    }

    /// The status bar laid out `width` points wide, settled over a few frames: its spoken names
    /// with their bounds.
    fn bar_nodes(
        ctx: &egui::Context,
        tab: &RepoTab,
        width: f32,
    ) -> Vec<(String, egui::accesskit::Rect)> {
        let bar = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 28.0));
        let mut nodes = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(bar),
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                show(
                    ui,
                    Some(tab),
                    "git version 2.50.0",
                    &UpdateState::default(),
                    &InstallState::default(),
                    &mut Toasts::default(),
                    &mut Vec::new(),
                );
            });
            out.textures_delta.clear();
            nodes = out
                .platform_output
                .accesskit_update
                .map(|u| {
                    u.nodes
                        .iter()
                        .filter_map(|(_, n)| {
                            Some((n.label().or_else(|| n.value())?.to_owned(), n.bounds()?))
                        })
                        .collect()
                })
                .unwrap_or_default();
        }
        nodes
    }
}
