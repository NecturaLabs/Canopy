//! Creating pull and merge requests and checking them out.

use super::*;
use crate::action::RequestDestination;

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
        if !self.settings.hosting_api || !has_token {
            let url = forge.new_request_url(&source, target.as_deref());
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
        self.dialogs.open(Dialog::NewRequest {
            kind: forge.kind,
            destination: Some(RequestDestination {
                repo: t.path.clone(),
                forge,
            }),
            request: NewRequest {
                title,
                body,
                source,
                target: target.unwrap_or_else(|| "main".into()),
                draft: false,
            },
            branches,
        });
    }

    pub(super) fn submit_request(
        &mut self,
        ctx: &egui::Context,
        destination: &RequestDestination,
        request: NewRequest,
    ) {
        if self.settings.hosting_api
            && let Some(tab) = self.tabs.get_mut(self.active)
            && tab.path == destination.repo
            && tab
                .forge()
                .is_some_and(|(_, forge)| *forge == destination.forge)
            && tab
                .host
                .as_ref()
                .is_some_and(|worker| worker.forge == destination.forge)
        {
            tab.host_action(HostJob::Create(request));
        } else {
            self.toasts.push(
                ctx,
                ToastKind::Error,
                Topic::Error,
                "Request not created",
                "This form can’t submit to its original repository. Open the form again.",
            );
        }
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
    use canopy_core::forge::Forge;

    #[test]
    fn a_new_request_stays_bound_to_the_repository_and_forge_shown_in_its_form() {
        let source_forge =
            Forge::parse("https://gitlab.com/demo/selected.git", &[]).expect("selected forge");
        let other_forge =
            Forge::parse("https://gitlab.com/demo/other.git", &[]).expect("other forge");
        let mut app = test_app();
        app.settings.hosting_api = true;
        let mut tab = test_tab(canopy_core::RepoSnapshot::default());
        tab.forges = vec![("origin".into(), source_forge.clone())];
        let (selected, _, selected_jobs) =
            crate::hosting::HostWorker::detached(source_forge.clone());
        let (other, _, other_jobs) = crate::hosting::HostWorker::detached(other_forge.clone());
        let destination = RequestDestination {
            repo: tab.path.clone(),
            forge: source_forge.clone(),
        };
        let ctx = egui::Context::default();
        let request = NewRequest {
            title: "Changes".into(),
            body: String::new(),
            source: "feature/topic".into(),
            target: "main".into(),
            draft: false,
        };
        tab.host = Some(other);
        app.tabs.push(tab);

        app.submit_request(&ctx, &destination, request.clone());
        assert!(other_jobs.try_recv().is_err(), "retargeted worker");

        app.tabs[0].host = Some(selected);
        app.tabs[0].forges[0].1 = other_forge;
        app.submit_request(&ctx, &destination, request.clone());
        assert!(
            selected_jobs.try_recv().is_err(),
            "changed repository config"
        );

        app.tabs[0].forges[0].1 = source_forge;
        let other_tab = RequestDestination {
            repo: PathBuf::from("another fixture"),
            forge: destination.forge.clone(),
        };
        app.submit_request(&ctx, &other_tab, request.clone());
        assert!(selected_jobs.try_recv().is_err(), "different active tab");

        app.submit_request(&ctx, &destination, request);
        assert!(matches!(
            selected_jobs.try_recv().expect("job for the matching forge"),
            HostJob::Create(request) if request.source == "feature/topic"
        ));
    }
}
