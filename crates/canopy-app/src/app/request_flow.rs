//! Creating pull and merge requests and checking them out.

use super::*;
use canopy_hosting::RequestState;

impl CanopyApp {
    /// Opens the new pull/merge request dialog, or the provider's page when the API is off or
    /// has no token.
    pub(super) fn create_request(&mut self, ctx: &egui::Context, source: &str) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let Some((remote, forge)) = t.forge().cloned() else {
            return;
        };
        let target = t
            .snap
            .as_ref()
            .and_then(|s| s.remotes.iter().find(|r| r.name == remote))
            .and_then(|r| r.default_branch.clone());
        let local = t
            .snap
            .as_ref()
            .and_then(|s| s.branches.iter().find(|b| b.name == source));
        let elsewhere = t.request_page_elsewhere(source);
        // The request's head is the branch on the remote: a local `topic` tracking
        // `origin/feature/topic` opens a request from `feature/topic`.
        let source = t
            .snap
            .as_ref()
            .and_then(|s| s.branch_upstreams.get(source))
            .filter(|upstream| upstream.remote == remote)
            .map_or_else(|| source.to_owned(), |upstream| upstream.branch.clone());
        let head_commit = local.and_then(|b| b.target);
        let has_token = t.requests.has_credential() == Some(true);
        if elsewhere.is_some() || !self.settings.hosting_api || !has_token {
            let url =
                elsewhere.unwrap_or_else(|| forge.new_request_url(&source, target.as_deref()));
            if let Err(e) = crate::platform::open_url(&url) {
                self.toasts.push(
                    ctx,
                    ToastKind::Error,
                    Topic::Error,
                    "Could not open the browser",
                    e,
                );
            }
            return;
        }
        // Prefill from the branch's newest commit: its summary and body.
        let (title, body) = head_commit
            .and_then(|oid| t.snap.as_ref()?.commits.iter().find(|c| c.oid == oid))
            .map(|c| (c.summary.clone(), String::new()))
            .unwrap_or_default();
        let branches: Vec<String> = t
            .snap
            .as_ref()
            .map(|s| {
                s.remote_branches
                    .iter()
                    .filter(|b| b.remote == remote)
                    .map(|b| b.branch.clone())
                    .collect()
            })
            .unwrap_or_default();
        // The answer to an earlier try may have been lost: its request is in the list then.
        let listed = |sent: &NewRequest| {
            let rows = t.requests.list.as_ref().and_then(|list| list.as_ref().ok());
            rows.is_some_and(|rows| {
                rows.iter().any(|row| {
                    // GitLab marks a draft in its title.
                    let title = row.title.strip_prefix("Draft: ").unwrap_or(&row.title);
                    row.state == RequestState::Open
                        && !row.from_fork
                        && row.source_branch == source
                        && row.target_branch == sent.target
                        && title == sent.title.trim()
                })
            })
        };
        let unsent = t.unsent_request.clone().filter(|(_, sent)| !listed(sent));
        self.dialogs.open(Dialog::NewRequest {
            target: t.host_target(),
            kind: forge.kind,
            request: unsent
                .filter(|(project, r)| *project == forge && r.source == source)
                .map_or_else(
                    || NewRequest {
                        title,
                        body,
                        source,
                        target: target.unwrap_or_else(|| "main".into()),
                        draft: false,
                    },
                    |(_, request)| request,
                ),
            branches,
        });
    }

    pub(super) fn checkout_request(&mut self, r: RequestSummary) {
        let Some(t) = self.tabs.get(self.active) else {
            return;
        };
        let Some((remote, forge)) = t.forge().cloned() else {
            return;
        };
        let same_repo_branch = !r.from_fork
            && t.snap.as_ref().is_some_and(|s| {
                s.remote_branches
                    .iter()
                    .any(|b| b.remote == remote && b.branch == r.source_branch)
            });
        let local_exists = t
            .snap
            .as_ref()
            .is_some_and(|s| s.branches.iter().any(|b| b.name == r.source_branch));
        let op = if same_repo_branch && local_exists {
            Op::Checkout(r.source_branch)
        } else if same_repo_branch {
            Op::CheckoutRemote {
                remote,
                branch: r.source_branch,
            }
        } else {
            let prefix = match forge.kind {
                canopy_core::forge::ForgeKind::GitHub => "pr",
                canopy_core::forge::ForgeKind::GitLab => "mr",
            };
            Op::CheckoutRequest {
                remote,
                remote_ref: canopy_hosting::checkout_ref(forge.kind, r.number),
                branch: format!("{prefix}/{}", r.number),
            }
        };
        if let Some(t) = self.tab() {
            t.op(op);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hosting::HostWorker;
    use crate::ui::legal::{PRIVACY_VERSION, TERMS_VERSION};
    use canopy_core::forge::Forge;

    /// A branch on the hosting remote gets the form, with its name there; one on a fork gets the
    /// fork's page, since the API would take its name for a branch of the hosting project.
    #[test]
    fn a_request_from_a_fork_opens_the_forks_page_and_not_the_form() {
        let mut snapshot = canopy_core::RepoSnapshot::default();
        for (name, remote, branch) in [
            ("topic", "team/fork", "feature/topic"),
            ("side", "upstream", "feature/side"),
        ] {
            snapshot.branches.push(canopy_core::BranchInfo {
                name: name.into(),
                target: None,
                is_head: name == "topic",
                upstream: Some(format!("{remote}/{branch}")),
                ahead: 0,
                behind: 0,
                worktree: None,
            });
            snapshot.branch_upstreams.insert(
                name.into(),
                canopy_core::BranchUpstream {
                    remote: remote.into(),
                    branch: branch.into(),
                },
            );
            snapshot.remotes.push(canopy_core::RemoteInfo {
                name: remote.into(),
                url: None,
                default_branch: Some("main".into()),
            });
        }
        let forge = |url: &str| Forge::parse(url, &[]).expect("forge");
        let fork = forge("https://github.com/me/app.git");
        let project = forge("https://github.com/acme/app.git");
        let mut tab = test_tab(snapshot);
        tab.forges = vec![
            ("upstream".into(), project.clone()),
            ("team/fork".into(), fork.clone()),
        ];
        assert_eq!(
            tab.forge().map(|(remote, _)| remote.as_str()),
            Some("team/fork"),
            "Automatic follows the current branch's remote, slash and all"
        );
        tab.set_hosting_remote(Some(&settings::HostingRemote::new("upstream", &project)));
        assert_eq!(tab.forge().map(|(_, f)| f), Some(&project));
        assert_eq!(
            tab.request_page_elsewhere("topic"),
            Some(fork.new_request_url("feature/topic", Some("main")))
        );
        assert_eq!(tab.request_page_elsewhere("side"), None);
        assert_eq!(tab.request_page_elsewhere("unpublished"), None);

        // A second remote that names the same project is not elsewhere.
        tab.forges[1].1 = project;
        assert_eq!(tab.request_page_elsewhere("topic"), None);
        tab.forges[1].1 = fork;

        tab.requests.cli = Some(Ok(crate::hosting::demo_account()));
        let mut app = test_app();
        app.settings.hosting_api = true;
        app.tabs.push(tab);
        app.create_request(&egui::Context::default(), "side");
        assert!(matches!(
            app.dialogs.current(),
            Some(Dialog::NewRequest { request, .. }) if request.source == "feature/side"
        ));
    }

    #[test]
    fn a_new_request_stays_bound_to_the_repository_and_forge_shown_in_its_form() {
        let source_forge =
            Forge::parse("https://gitlab.com/demo/selected.git", &[]).expect("selected forge");
        let other_forge =
            Forge::parse("https://gitlab.com/demo/other.git", &[]).expect("other forge");
        let mut app = test_app();
        app.settings.hosting_api = true;
        app.settings.accepted_terms = TERMS_VERSION.into();
        app.settings.accepted_privacy = PRIVACY_VERSION.into();
        app.settings.crash_reports = Some(false);
        let mut tab = test_tab(canopy_core::RepoSnapshot::default());
        tab.forges = vec![("origin".into(), source_forge.clone())];
        let (selected, _, selected_jobs) = HostWorker::detached(source_forge.clone());
        let (other, _, other_jobs) = HostWorker::detached(other_forge.clone());
        tab.host = Some(selected);
        let ctx = egui::Context::default();
        let submit = Action::host(
            &tab,
            HostJob::Create(NewRequest {
                title: "Changes".into(),
                body: String::new(),
                source: "feature/topic".into(),
                target: "main".into(),
                draft: false,
            }),
        );
        let selected = tab.host.replace(other);
        app.tabs.push(tab);

        app.apply(&ctx, vec![submit.clone()]);
        assert!(other_jobs.try_recv().is_err(), "retargeted worker");

        app.tabs[0].host = selected;
        app.tabs[0].forges[0].1 = other_forge;
        app.apply(&ctx, vec![submit.clone()]);
        assert!(
            selected_jobs.try_recv().is_err(),
            "changed repository config"
        );

        app.tabs[0].forges[0].1 = source_forge;
        let original = std::mem::replace(&mut app.tabs[0].path, "another fixture".into());
        app.apply(&ctx, vec![submit.clone()]);
        assert!(selected_jobs.try_recv().is_err(), "different active tab");

        // Refused, but not lost: opening the form again brings the text back.
        app.tabs[0].path = original;
        app.tabs[0].requests.cli = Some(Ok(crate::hosting::demo_account()));
        let form_title = |app: &mut CanopyApp, source: &str| {
            app.create_request(&ctx, source);
            let Some(Dialog::NewRequest { request, .. }) = app.dialogs.current() else {
                panic!("the new request form");
            };
            let title = request.title.clone();
            app.dialogs.close();
            title
        };
        assert_eq!(form_title(&mut app, "feature/topic"), "Changes");
        assert_eq!(form_title(&mut app, "feature/other"), "");

        // Even when the repository's tab is gone by then.
        let forge = app.tabs[0].forges[0].1.clone();
        app.tabs[0].unsent_request = None;
        let path = std::mem::replace(&mut app.tabs[0].path, "another fixture".into());
        app.apply(&ctx, vec![submit.clone()]);
        assert!(app.tabs[0].unsent_request.is_none());
        app.tabs[0].path = path;
        open::restore_draft(&ctx, &mut app.tabs[0]);
        assert!(matches!(
            &app.tabs[0].unsent_request,
            Some((kept, request)) if *kept == forge && request.title == "Changes"
        ));

        app.apply(&ctx, vec![submit]);
        assert!(matches!(
            selected_jobs.try_recv().expect("job for the matching forge"),
            HostJob::Create(request) if request.source == "feature/topic"
        ));

        // Sent but not created yet, it also outlives signing in again, which starts a new
        // session, and closing the tab.
        app.tabs[0].restart_host(&ctx, false);
        open::keep_draft(&ctx, &app.tabs[0]);
        app.tabs[0].unsent_request = None;
        open::restore_draft(&ctx, &mut app.tabs[0]);
        app.tabs[0].requests.cli = Some(Ok(crate::hosting::demo_account()));
        assert_eq!(form_title(&mut app, "feature/topic"), "Changes");

        // Only a listed request with its branch and title is the one whose answer was lost.
        for (title, state, target, shown) in [
            ("More Changes", RequestState::Open, "main", "Changes"),
            ("Changes", RequestState::Closed, "main", "Changes"),
            ("Changes", RequestState::Open, "stable", "Changes"),
            ("Draft: Changes", RequestState::Open, "main", ""),
        ] {
            let row = RequestSummary {
                number: 7,
                title: title.into(),
                author: "maya".into(),
                state,
                draft: false,
                source_branch: "feature/topic".into(),
                target_branch: target.into(),
                from_fork: false,
                created_at: 0,
                updated_at: 0,
                web_url: String::new(),
                labels: Vec::new(),
                description: String::new(),
                comment_count: None,
                rollup: None,
            };
            app.tabs[0].requests.list = Some(Ok(vec![row].into()));
            assert_eq!(
                form_title(&mut app, "feature/topic"),
                shown,
                "{title} {state:?} {target}"
            );
        }
    }
}
