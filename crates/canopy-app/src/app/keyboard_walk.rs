//! The keyboard walk: the real app on a real repository, driven by Tab and the arrows alone.
//!
//! Each test opens views and overlays the way `--screenshot --overlay NAME` does, presses Tab
//! until focus comes round, walks each list with the arrows, and fails on a control the pointer
//! can click and the keyboard cannot reach, on a Tab stop with no name or no visible focus, and
//! on focus leaving an open overlay.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use eframe::App as _;
use egui::accesskit::{Action as NodeAction, Node, NodeId, Role};
use egui::{Key, Modifiers, Rect, vec2};

use super::*;
use crate::ui::kit::testkit;

/// How long an overlay may take to load on a busy machine.
const LOADING: Duration = Duration::from_secs(60);
/// More Tab stops than any screen has.
const MOST_STOPS: usize = 600;
/// How far back a walk starts from where focus is.
const STOPS_BEFORE: usize = 4;
/// How far to go on once everything in view had focus: controls below the fold scroll into view.
const MORE_STOPS: usize = 12;
/// More rows than any list of the fixture has.
const MOST_ROWS: usize = 80;

/// The app on screen, with the nodes of its last frame.
struct Stage {
    ctx: egui::Context,
    app: CanopyApp,
    frame: eframe::Frame,
    size: egui::Vec2,
    time: f64,
    nodes: HashMap<NodeId, Node>,
    parents: HashMap<NodeId, NodeId>,
    shapes: Vec<egui::epaint::ClippedShape>,
    /// Every place focus was, in order.
    trail: Vec<String>,
}

impl Stage {
    /// `overlay` open over `view` of `repo`, once everything on it has loaded.
    fn open(repo: Option<&Path>, view: View, overlay: Option<&str>, size: egui::Vec2) -> Self {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let launch = Launch {
            paths: repo.map(Path::to_path_buf).into_iter().collect(),
            screenshot: Some(PathBuf::from("unused.png")),
            // A menu overlay opens in the view that has it.
            view: overlay.is_none().then_some(view),
            overlay: overlay.map(str::to_owned),
            motion: Some(crate::ui::motion::MotionPref::Reduced),
            ..Launch::default()
        };
        let app = CanopyApp::new(&eframe::CreationContext::_new_kittest(ctx.clone()), launch);
        let mut stage = Self {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            size,
            time: 1.0,
            nodes: HashMap::new(),
            parents: HashMap::new(),
            shapes: Vec::new(),
            trail: Vec::new(),
        };
        let deadline = Instant::now() + LOADING;
        loop {
            stage.step(Vec::new());
            if stage
                .app
                .screenshot
                .as_ref()
                .is_some_and(|shot| shot.ready_frames > 3)
            {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "{overlay:?} over {view:?} did not load"
            );
            std::thread::sleep(Duration::from_millis(3));
        }
        // The stage stays as it was set; no picture is taken.
        if let Some(shot) = &mut stage.app.screenshot {
            shot.requested = true;
            shot.menu = None;
            shot.popup = None;
        }
        stage
    }

    fn step(&mut self, events: Vec<egui::Event>) {
        self.time += 0.1;
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, self.size)),
            time: Some(self.time),
            focused: true,
            events,
            ..Default::default()
        };
        self.app.raw_input_hook(&self.ctx, &mut input);
        let (app, frame) = (&mut self.app, &mut self.frame);
        let mut out = self.ctx.run_ui(input, |ui| app.ui(ui, frame));
        out.textures_delta.clear();
        self.shapes = out.shapes;
        let update = out
            .platform_output
            .accesskit_update
            .expect("an accessibility tree");
        self.parents = update
            .nodes
            .iter()
            .flat_map(|(id, node)| node.children().iter().map(|child| (*child, *id)))
            .collect();
        self.nodes = update.nodes.into_iter().collect();
    }

    /// A key press, then the frame that shows what it did.
    fn press(&mut self, key: Key, modifiers: Modifiers) {
        self.step(testkit::key_with(key, modifiers));
        self.step(Vec::new());
    }

    /// Steps until `done`, for what a thread answers.
    fn until(&mut self, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + LOADING;
        while !done(self) {
            assert!(Instant::now() < deadline, "nothing came");
            std::thread::sleep(Duration::from_millis(3));
            self.step(Vec::new());
        }
        self.step(Vec::new());
    }

    /// Lets a scroll that a key started come to rest.
    fn settle(&mut self) {
        for _ in 0..6 {
            self.step(Vec::new());
        }
    }

    /// Presses Tab until focus is on a control `wanted` names.
    fn tab_to(&mut self, wanted: impl Fn(&str) -> bool) -> bool {
        (0..MOST_STOPS).any(|_| {
            self.press(Key::Tab, Modifiers::NONE);
            let at = self.focused().map(|id| self.name(id.accesskit_id()));
            at.is_some_and(|name| wanted(&name))
        })
    }

    /// What has focus, and whether it is whole in view with its ring.
    fn focus_in_view(&self) -> (String, bool) {
        let Some(id) = self.focused() else {
            return ("nothing".to_owned(), false);
        };
        let seen = self.ctx.read_response(id).is_some_and(|r| {
            let whole = r.interact_rect.height() >= r.rect.height() - 1.0;
            whole && self.shows_focus(id, r.rect)
        });
        (self.name(id.accesskit_id()), seen)
    }

    fn focused(&self) -> Option<egui::Id> {
        self.ctx.memory(egui::Memory::focused)
    }

    /// How a finding names a node: its role and what a screen reader says for it.
    fn name(&self, id: NodeId) -> String {
        self.nodes.get(&id).map_or_else(
            || "a control that is gone".to_owned(),
            |node| {
                format!(
                    "{:?} {:?}",
                    node.role(),
                    node.label().or(node.value()).unwrap_or_default()
                )
            },
        )
    }

    /// The enabled controls on screen that a click acts on: a popup's alone while one is open, as
    /// the page under it is walked by itself.
    fn clickable(&self) -> Vec<NodeId> {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, self.size);
        let widgets: HashMap<NodeId, egui::WidgetRect> = self.ctx.viewport(|v| {
            let widgets = &v.prev_pass.widgets;
            widgets
                .layers()
                .flat_map(|(_, all)| all.iter())
                .map(|widget| (widget.id.accesskit_id(), *widget))
                .collect()
        });
        let popup = widgets
            .values()
            .any(|w| w.layer_id.order > egui::Order::Background && w.sense.is_focusable());
        let menu = self.nodes.values().any(|node| node.role() == Role::Menu);
        let mut found: Vec<(NodeId, Rect)> = self
            .nodes
            .iter()
            // An open menu has the keyboard to itself.
            .filter(|(id, _)| !menu || self.inside(**id, Role::Menu))
            .filter(|(_, node)| node.supports_action(NodeAction::Click) && !node.is_disabled())
            // A list scrolls with its focus, and a search field's results are its arrows' business.
            .filter(|(_, node)| !matches!(node.role(), Role::ScrollBar | Role::ListBoxOption))
            .filter_map(|(id, _)| {
                let widget = widgets.get(id)?;
                let shown = widget.enabled
                    && (!popup || widget.layer_id.order > egui::Order::Background)
                    && widget.interact_rect.is_positive()
                    && widget.interact_rect.intersects(screen)
                    && self.ctx.memory(|m| m.allows_interaction(widget.layer_id));
                shown.then_some((*id, widget.interact_rect))
            })
            .collect();
        found.sort_by(|(_, a), (_, b)| {
            (a.top(), a.left())
                .partial_cmp(&(b.top(), b.left()))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        found.into_iter().map(|(id, _)| id).collect()
    }

    /// Whether the last frame painted keyboard focus on `rect`.
    fn shows_focus(&self, id: egui::Id, rect: Rect) -> bool {
        fn has(
            shape: &egui::Shape,
            near: Rect,
            rings: [egui::Color32; 3],
            wash: Option<Rect>,
        ) -> bool {
            let same = |c: egui::Color32| {
                let c = c.to_srgba_unmultiplied();
                c[3] > 90
                    && rings.iter().any(|ring| {
                        let ring = ring.to_srgba_unmultiplied();
                        (0..3).all(|i| c[i].abs_diff(ring[i]) <= 6)
                    })
            };
            match shape {
                egui::Shape::Vec(all) => all.iter().any(|s| has(s, near, rings, wash)),
                // A menu shows its focused item with a wash.
                egui::Shape::Rect(r) if wash == Some(r.rect) => r.fill.a() > 0,
                egui::Shape::Rect(r) => {
                    near.intersects(r.rect)
                        && ((r.stroke.width > 0.0 && same(r.stroke.color)) || same(r.fill))
                }
                egui::Shape::LineSegment { points, stroke } => {
                    near.contains(points[0]) && same(stroke.color)
                }
                _ => false,
            }
        }
        let wash = self
            .nodes
            .get(&id.accesskit_id())
            .is_some_and(|node| node.role() == Role::MenuItem)
            .then_some(rect);
        // What destroys something, or holds an error, is ringed in the danger colour.
        let p = palette(&self.ctx);
        let rings = [p.focus, p.danger, p.danger_base];
        self.shapes.iter().any(|c| {
            let near = rect.expand(6.0).intersect(c.clip_rect);
            near.is_positive() && has(&c.shape, near, rings, wash)
        })
    }

    /// Walks the screen with the keyboard alone and says what is wrong with it.
    fn walk(&mut self) -> Vec<String> {
        let wanted = self.clickable();
        let names: HashMap<NodeId, String> =
            wanted.iter().map(|id| (*id, self.name(*id))).collect();
        let mut findings = Vec::new();
        let mut reached: HashSet<NodeId> = HashSet::new();
        let mut stops: Vec<egui::Id> = Vec::new();
        // A page opens with focus somewhere in the middle: start from what is before it.
        for _ in 0..STOPS_BEFORE {
            self.press(Key::Tab, Modifiers::SHIFT);
        }
        let mut idle = 0;
        let mut more = MORE_STOPS;
        for _ in 0..MOST_STOPS {
            // A group's other rows are the arrows' to reach, once Tab is on one of them.
            let grouped = |id: &NodeId| {
                let role = self.nodes.get(id).map(Node::role);
                role.is_some_and(in_groups)
                    && reached
                        .iter()
                        .any(|at| self.nodes.get(at).map(Node::role) == role)
            };
            if wanted.iter().all(|id| reached.contains(id) || grouped(id)) {
                if more == 0 {
                    break;
                }
                more -= 1;
            }
            self.press(Key::Tab, Modifiers::NONE);
            let Some(id) = self.focused() else {
                idle += 1;
                if idle > 2 {
                    break;
                }
                continue;
            };
            let node = id.accesskit_id();
            if stops.contains(&id) {
                break;
            }
            stops.push(id);
            self.trail.push(format!("Tab {}", self.name(node)));
            reached.insert(node);
            let Some(response) = self.ctx.read_response(id) else {
                findings.push(format!(
                    "focus on something not drawn after {}",
                    stops.len()
                ));
                continue;
            };
            if !self.ctx.memory(|m| m.allows_interaction(response.layer_id)) {
                findings.push(format!("Tab left the overlay for {}", self.name(node)));
            }
            if self
                .nodes
                .get(&node)
                .is_none_or(|n| n.label().or(n.value()).is_none_or(str::is_empty))
            {
                findings.push(format!(
                    "a Tab stop with no name at {:?} ({})",
                    response.rect,
                    self.name(node)
                ));
            }
            // A control below the fold scrolls into view first.
            let shown = (0..16).any(|_| {
                let at = self.ctx.read_response(id).map(|response| response.rect);
                let shown = at.is_some_and(|rect| self.shows_focus(id, rect));
                if !shown {
                    self.step(Vec::new());
                }
                shown
            });
            if !shown {
                let at = self.ctx.read_response(id);
                findings.push(format!(
                    "no focus ring on {} at {:?}, seen {:?}",
                    self.name(node),
                    at.as_ref().map(|r| r.rect),
                    at.as_ref().map(|r| r.interact_rect),
                ));
            }
        }
        if stops.is_empty() && !wanted.is_empty() {
            findings.push("Tab reaches nothing".to_owned());
        }
        // The lists: one Tab stop each, their rows by the arrows. Last first, as a list's
        // selection decides what the panes after it show.
        // First the stops of the same kind as what is missing: the row of a list leads to the others.
        let role = |id: NodeId| self.nodes.get(&id).map(Node::role);
        let missing: HashSet<_> = wanted
            .iter()
            .filter(|id| !reached.contains(id))
            .map(|id| role(*id))
            .collect();
        let (alike, others): (Vec<_>, Vec<_>) = stops
            .iter()
            .rev()
            .copied()
            .partition(|stop| missing.contains(&role(stop.accesskit_id())));
        for stop in alike.iter().chain(&others) {
            if wanted.iter().all(|id| reached.contains(id)) {
                break;
            }
            for key in [
                Key::ArrowDown,
                Key::ArrowRight,
                Key::ArrowUp,
                Key::ArrowLeft,
            ] {
                self.ctx.memory_mut(|m| m.request_focus(*stop));
                self.step(Vec::new());
                if self.focused() != Some(*stop) || self.is_text(stop.accesskit_id()) {
                    break;
                }
                // Until the arrow stops moving or a group has come round.
                let mut passed = HashSet::from([*stop]);
                for _ in 0..MOST_ROWS {
                    self.press(key, Modifiers::NONE);
                    let Some(at) = self.focused().filter(|at| passed.insert(*at)) else {
                        break;
                    };
                    reached.insert(at.accesskit_id());
                    self.trail
                        .push(format!("{key:?} {}", self.name(at.accesskit_id())));
                }
            }
        }
        let named: HashSet<&str> = names
            .iter()
            .filter(|(id, _)| reached.contains(*id))
            .filter_map(|(_, name)| name.split_once(' ').map(|(_, label)| label))
            .collect();
        for id in wanted {
            // The words beside a checkbox take a click for it, and a card may have left meanwhile.
            let words = names[&id].strip_prefix("Label ");
            if words.is_some_and(|words| named.contains(words)) || !self.nodes.contains_key(&id) {
                continue;
            }
            if !reached.contains(&id) {
                findings.push(format!("the keyboard cannot reach {}", names[&id]));
            }
        }
        findings
    }

    fn inside(&self, id: NodeId, role: Role) -> bool {
        std::iter::successors(self.parents.get(&id), |id| self.parents.get(*id))
            .filter_map(|id| self.nodes.get(id))
            .any(|node| node.role() == role)
    }

    fn is_text(&self, id: NodeId) -> bool {
        self.nodes.get(&id).is_some_and(|n| {
            matches!(
                n.role(),
                Role::TextInput | Role::MultilineTextInput | Role::SearchInput
            )
        })
    }
}

/// Whether controls of this role come in groups that the arrows go through.
fn in_groups(role: Role) -> bool {
    matches!(
        role,
        Role::ListItem | Role::TreeItem | Role::RadioButton | Role::Tab | Role::MenuItem
    )
}

/// A repository with something in every list: branches (one ahead of a local bare `origin`), a tag, a
/// stash, a linked worktree, staged, unstaged and untracked files, and a history to edit.
struct Fixture {
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let fixture = Self {
            root: tempfile::tempdir().expect("a folder"),
        };
        let repo = fixture.repo();
        std::fs::create_dir_all(repo.join("src")).expect("a folder");
        std::fs::write(fixture.root.path().join("gitconfig"), "").expect("a file");
        fixture.git(&["init", "-q", "-b", "main"]);
        let body = |tail: &str| {
            let lines: Vec<String> = (1..=30).map(|n| format!("// line {n}")).collect();
            format!("use tokio::main;\n{}\n{tail}\n", lines.join("\n"))
        };
        for (file, text, subject) in [
            ("Cargo.toml", "[package]\n", "chore: start"),
            ("src/main.rs", &body("fn main() {}"), "feat: main"),
            ("Cargo.toml", "[package]\nname = 'a'\n", "chore: name it"),
            ("README.md", "# Harbour\n", "docs: readme"),
            ("src/lib.rs", "pub mod tides;\n", "feat: tides"),
            ("src/tides.rs", "pub fn high() {}\n", "feat: high tide"),
        ] {
            fixture.commit(file, text, subject);
        }
        fixture.git(&["tag", "v0.1.0"]);
        for branch in ["feature/auth", "feature/search", "feature/dark-mode"] {
            fixture.git(&["switch", "-q", "-c", branch, "v0.1.0"]);
            let file = branch.replace('/', "-");
            fixture.commit(&file, "new\n", &format!("feat: {branch}"));
        }
        fixture.git(&["switch", "-q", "main"]);
        fixture.git(&["clone", "-q", "--bare", ".", "../origin.git"]);
        fixture.git(&["remote", "add", "origin", "../origin.git"]);
        fixture.git(&["fetch", "-q", "origin"]);
        fixture.git(&["branch", "-q", "-u", "origin/main"]);
        fixture.commit("CHANGELOG.md", "# Changes\n", "docs: changelog");
        fixture.git(&["worktree", "add", "-q", "../wt-review", "feature/auth"]);
        fixture.write("README.md", "# Harbour\n\nStashed.\n");
        fixture.git(&["stash", "-q"]);
        fixture.write("README.md", "# Harbour\n\nStaged.\n");
        fixture.git(&["add", "README.md"]);
        fixture.write(
            "src/main.rs",
            &body("fn main() { run() }").replace("// line 2\n", "// line two\n"),
        );
        fixture.write("notes.txt", "a new file\n");
        crate::trust::add_for_tests(fixture.root.path().to_path_buf());
        fixture
    }

    /// The same, stopped in a merge with one file that both sides changed.
    fn in_conflict() -> Self {
        let fixture = Self::new();
        fixture.git(&["reset", "-q", "--hard"]);
        fixture.git(&["switch", "-q", "-c", "theirs", "v0.1.0"]);
        fixture.commit("README.md", "# Port\n", "docs: theirs");
        fixture.git(&["switch", "-q", "main"]);
        fixture.commit("README.md", "# Haven\n", "docs: ours");
        assert!(!fixture.try_git(&["merge", "-q", "theirs"]), "it conflicts");
        fixture
    }

    fn repo(&self) -> PathBuf {
        self.root.path().join("harbour")
    }

    fn write(&self, file: &str, text: &str) {
        std::fs::write(self.repo().join(file), text).expect("a file");
    }

    fn commit(&self, file: &str, text: &str, subject: &str) {
        self.write(file, text);
        self.git(&["add", file]);
        self.git(&["commit", "-q", "-m", subject]);
    }

    fn git(&self, args: &[&str]) {
        assert!(self.try_git(args), "git {args:?}");
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "tests drive git directly to build repositories"
    )]
    fn try_git(&self, args: &[&str]) -> bool {
        std::process::Command::new("git")
            .current_dir(self.repo())
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.root.path().join("gitconfig"))
            .env("GIT_AUTHOR_NAME", "Maya Chen")
            .env("GIT_AUTHOR_EMAIL", "maya@example.com")
            .env("GIT_COMMITTER_NAME", "Maya Chen")
            .env("GIT_COMMITTER_EMAIL", "maya@example.com")
            .output()
            .is_ok_and(|out| out.status.success())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        crate::trust::remove_for_tests(self.root.path());
    }
}

/// Small enough that dialogs, settings and lists scroll.
const WINDOW: egui::Vec2 = vec2(1100.0, 640.0);

/// Walks each of `overlays` over `repo` and fails with everything it found.
fn walk_overlays(repo: Option<&Path>, overlays: &[&str]) {
    let mut found = Vec::new();
    for name in overlays {
        let mut stage = Stage::open(repo, View::History, Some(name), WINDOW);
        assert!(!stage.clickable().is_empty(), "{name} shows nothing to do");
        found.extend(stage.walk().into_iter().map(|f| format!("{name}: {f}")));
    }
    assert!(found.is_empty(), "{found:#?}");
}

const SETTINGS: &[&str] = &[
    "settings",
    "settings-git",
    "settings-git-config",
    "settings-integrations-custom",
    "settings-accounts",
    "settings-updates",
    "settings-notifications",
    "settings-keyboard",
    "settings-backup",
    "settings-repository",
    "settings-repository-remotes",
    "settings-repository-pull",
    "settings-repository-diffs",
    "settings-repository-config",
    "settings-repository-hosting-working",
    "settings-search",
    "privacy",
];

const DIALOGS: &[&str] = &[
    "about",
    "add-remote",
    "add-remote-refused",
    "add-submodule",
    "apply-patch",
    "approve",
    "clean-merged",
    "clean-stale",
    "clone",
    "clone-error",
    "confirm",
    "confirm-danger",
    "confirm-host",
    "consent",
    "consent-reading",
    "crash",
    "create-repository",
    "create-repository-created",
    "credential",
    "diverged",
    "edit-commits",
    "export-patch",
    "file-history",
    "flow-init",
    "flow-start",
    "git-missing",
    "host-key",
    "identity",
    "init",
    "legal",
    "lfs",
    "lfs-locks",
    "lfs-patterns",
    "merge",
    "new-branch",
    "new-request",
    "new-tag",
    "new-worktree",
    "new-worktree-error",
    "open",
    "open-error",
    "password",
    "publish",
    "pull-conflicts",
    "rebase",
    "reflog",
    "remove-worktree",
    "rename",
    "repository-insights",
    "search-changes",
    "stash",
    "trust-prompt",
    "undo-commit",
    "update-available",
    "update-failed",
    "username",
    "whats-new",
];

/// Overlays with nothing behind them but the start screen.
const ACCOUNTS: &[&str] = &[
    "account-repositories-groups",
    "account-repositories-rate-limited",
    "github-owned-repositories",
    "github-owned-signed-out",
];

const POPUPS: &[&str] = &[
    "author-card",
    "blame",
    "cheatsheet",
    "diff-options",
    "menu-branch",
    "menu-commit",
    "menu-file",
    "menu-worktree",
    "notifications",
    "palette",
    "repository-about",
    "toasts",
    "trust-banner",
];

/// Overlays that are another state of one that is walked, with the same controls or fewer, or that
/// no user meets.
const REPEATS: &[&str] = &[
    "account-repositories-empty",
    "account-repositories-loading",
    "account-repositories-starred",
    "amend-commit",
    "branch-selected",
    "clear-identity",
    "clone-running",
    "commit-compact",
    "commit-expanded",
    "confirm-merge-risky",
    "conflict-notice",
    "consent-updated",
    "convert-partial-clone",
    "crash-consent",
    "crash-reading",
    "create-repository-confirm",
    "create-repository-internal",
    "create-repository-publish",
    "create-repository-refused",
    "create-repository-signed-out",
    "discard-submodule",
    "file-history-commit",
    "flow-finish",
    "force-delete",
    "force-push",
    "force-push-new",
    "force-push-stopped",
    "forget-worktrees",
    "gallery",
    "git-errors",
    "git-errors-center",
    "long-message",
    "menu-lfs-file",
    "notice",
    "privacy-trust-off",
    "pull-moved",
    "remove-submodule",
    "remove-worktree-delete",
    "remove-worktree-dirty",
    "repository-about-error",
    "repository-about-loading",
    "repository-about-partial",
    "repository-about-rate-limited",
    "request-filters",
    "request-sort",
    "settings-git-commits",
    "settings-git-pull",
    "settings-import-ignored",
    "settings-integrations",
    "settings-keyboard-capture",
    "settings-keyboard-refused",
    "settings-repository-hosting",
    "settings-repository-hosting-no-credential",
    "settings-repository-hosting-off",
    "settings-repository-hosting-rate-limited",
    "settings-repository-hosting-rejected",
    "settings-repository-hosting-unknown",
    "settings-search-none",
    "terms",
    "trust-safety-off",
    "undo-hard-reset",
    "undo-offer",
    "update-from-base",
    "update-installed",
    "update-running",
    "worktrees",
];

/// A new overlay is walked, or named as a repeat of one that is.
#[test]
fn every_overlay_is_walked_or_repeats_one_that_is() {
    let lists = [SETTINGS, DIALOGS, ACCOUNTS, POPUPS, REPEATS];
    let mut named: Vec<&str> = lists.concat();
    named.sort_unstable();
    let mut all = OVERLAYS.to_vec();
    all.sort_unstable();
    assert_eq!(named, all);
}

#[test]
fn every_control_of_the_views_takes_the_keyboard() {
    let fixture = Fixture::new();
    let repo = fixture.repo();
    let mut found = Vec::new();
    for view in [View::History, View::Changes] {
        let mut stage = Stage::open(Some(&repo), view, None, WINDOW);
        found.extend(stage.walk());
    }
    let mut welcome = Stage::open(None, View::History, None, WINDOW);
    found.extend(welcome.walk());
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn every_control_of_a_conflict_takes_the_keyboard() {
    let fixture = Fixture::in_conflict();
    let mut stage = Stage::open(Some(&fixture.repo()), View::Changes, None, WINDOW);
    let accepts = |stage: &Stage| {
        let labels = stage.nodes.values().filter_map(Node::label);
        labels.filter(|l| l.starts_with("Accept")).count()
    };
    assert!(accepts(&stage) > 1, "the resolver is open");
    let found = stage.walk();
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn every_control_of_the_requests_takes_the_keyboard() {
    let fixture = Fixture::new();
    let mut found = Vec::new();
    for scene in ["list", "428"] {
        let scene = demo_requests::Scenario::parse(scene).expect("a scene");
        let mut stage = Stage::open(Some(&fixture.repo()), View::History, None, WINDOW);
        let ctx = stage.ctx.clone();
        assert!(stage.app.show_demo_requests(&ctx, scene));
        stage.app.tabs[0].view = View::Requests;
        for _ in 0..4 {
            stage.step(Vec::new());
        }
        found.extend(stage.walk());
    }
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn every_control_of_settings_takes_the_keyboard() {
    let fixture = Fixture::new();
    walk_overlays(Some(&fixture.repo()), SETTINGS);
}

#[test]
fn every_control_of_the_first_dialogs_takes_the_keyboard() {
    let fixture = Fixture::new();
    walk_overlays(Some(&fixture.repo()), &DIALOGS[..DIALOGS.len() / 2]);
}

#[test]
fn every_control_of_the_other_dialogs_takes_the_keyboard() {
    let fixture = Fixture::new();
    walk_overlays(Some(&fixture.repo()), &DIALOGS[DIALOGS.len() / 2..]);
    walk_overlays(None, ACCOUNTS);
}

#[test]
fn every_control_of_the_popups_takes_the_keyboard() {
    let fixture = Fixture::new();
    walk_overlays(Some(&fixture.repo()), POPUPS);
}

/// Lists draw only the rows in view: the keyboard still goes through all of them, in Changes, in a
/// commit's files and in a diff, and brings each into view.
#[test]
fn long_lists_are_walked_to_their_last_row() {
    const FILES: usize = 60;
    let name = |n: usize| format!("file-{n:02}.txt");
    let fixture = Fixture::new();
    fixture.git(&["reset", "-q", "--hard"]);
    let lines = |word: &str| (0..400).fold(String::new(), |all, n| format!("{all}{word} {n}\n"));
    for n in 0..FILES {
        fixture.write(&name(n), &lines("before"));
    }
    fixture.git(&["add", "."]);
    fixture.git(&["commit", "-q", "-m", "chore: many files"]);
    for n in 0..FILES {
        fixture.write(&name(n), &lines("after"));
    }
    // The commit has the fixture's untracked file too, after these.
    for (view, last) in [
        (View::History, "notes.txt".to_owned()),
        (View::Changes, name(FILES - 1)),
    ] {
        let mut stage = Stage::open(Some(&fixture.repo()), view, None, WINDOW);
        let list = format!("ListItem {:?}", name(0));
        assert!(stage.tab_to(|name| name == list), "{view:?} has the list");
        stage.press(Key::End, Modifiers::NONE);
        stage.settle();
        let (at, seen) = stage.focus_in_view();
        assert_eq!((at, seen), (format!("ListItem {last:?}"), true), "{view:?}");
        let file = stage.app.tabs[0].file.as_ref();
        assert_eq!(file.map(|f| f.entry.path.as_str()), Some(last.as_str()));
        if view == View::History {
            // The diff of the long file before it, once it is read.
            stage.press(Key::ArrowUp, Modifiers::NONE);
            let last = name(FILES - 1);
            stage.until(|stage| {
                stage.app.tabs[0]
                    .diff
                    .as_ref()
                    .is_some_and(|d| d.path == last)
            });
            assert!(
                stage.tab_to(|name| name.contains("Added line 1:")),
                "the diff"
            );
            stage.press(Key::PageDown, Modifiers::NONE);
            stage.press(Key::ArrowDown, Modifiers::NONE);
            stage.settle();
            let (at, seen) = stage.focus_in_view();
            assert!(at.contains(": before ") && seen, "{at}");
            for _ in 0..2 {
                stage.press(Key::G, Modifiers::SHIFT);
            }
            stage.settle();
            let (at, seen) = stage.focus_in_view();
            assert!(at.contains("line 400: before 399") && seen, "{at}: {seen}");
        }
    }
}

/// F6 goes through the panes of each view and round, also out of the commit message and of a diff,
/// and nothing under an open dialog takes it.
#[test]
fn f6_goes_from_pane_to_pane() {
    let fixture = Fixture::new();
    for (view, wanted) in [
        (
            View::History,
            &["RadioButton \"History\"", "Branches", "Commit ", "", ""][..],
        ),
        (
            View::Changes,
            &[
                "RadioButton \"Changes\"",
                "Branches",
                "",
                "TextInput",
                "",
                "RadioButton",
            ],
        ),
    ] {
        let mut stage = Stage::open(Some(&fixture.repo()), view, None, WINDOW);
        let mut stops = Vec::new();
        for wanted in wanted {
            stage.press(Key::F6, Modifiers::NONE);
            let (at, seen) = stage.focus_in_view();
            assert!(at.contains(wanted) && seen, "{view:?}: {at} for {wanted}");
            stops.push(at);
        }
        stage.press(Key::F6, Modifiers::SHIFT);
        let (at, _) = stage.focus_in_view();
        assert_eq!(at, stops[stops.len() - 2], "{view:?}: Shift goes back");
    }
}

/// `CANOPY_WALK_REPO=<fixture> CANOPY_WALK=<overlays> cargo test -p canopy-app walk_named --
/// --ignored --nocapture` prints where the keyboard goes, stop by stop.
#[test]
#[ignore = "a tool: prints the walk of the overlays named in the environment"]
fn walk_named() {
    let repo = std::env::var("CANOPY_WALK_REPO").expect("a repository");
    let names = std::env::var("CANOPY_WALK").unwrap_or_default();
    crate::trust::add_for_tests(PathBuf::from(&repo));
    let size = std::env::var("CANOPY_WALK_SIZE").ok().and_then(|size| {
        let (w, h) = size.split_once('x')?;
        Some(vec2(w.parse().ok()?, h.parse().ok()?))
    });
    for name in names.split(',') {
        let started = Instant::now();
        let (view, overlay) = match name {
            "history" => (View::History, None),
            "changes" => (View::Changes, None),
            other => (View::History, Some(other)),
        };
        let repo = (!ACCOUNTS.contains(&name)).then_some(Path::new(&repo));
        let mut stage = Stage::open(repo, view, overlay, size.unwrap_or(WINDOW));
        let findings = stage.walk();
        println!(
            "== {name}: {} findings, {:?}",
            findings.len(),
            started.elapsed()
        );
        if std::env::var_os("CANOPY_WALK_STOPS").is_some() {
            for stop in &stage.trail {
                println!("   > {stop}");
            }
        }
        for finding in findings {
            println!("   {finding}");
        }
    }
}
