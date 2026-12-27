# Sign in to GitHub or GitLab

The hosting sign-in is for Canopy's pull and merge request features. Git fetch, push and SSH
authentication use your Git setup separately. You never paste a hosting token into Canopy.

1. Enable **Pull and merge requests** in **Settings → Integrations**. If you use a self-hosted
   GitLab instance, add its host in that section.
2. Open **Settings → Accounts** and find the host you want. If the card says the CLI is
   missing, use its install link for GitHub CLI (`gh`) or GitLab CLI (`glab`).
3. If the card says you are signed out or missing a scope, copy the command it shows and run
   it in your terminal. Finish the CLI's sign-in to the intended host and account.
4. Choose **Check again** in Canopy. Check that the card names the account you intended,
   then open the repository's pull or merge requests. If the open repository's host has no
   card, reopen the repository after signing in.

If the check fails, read the CLI message on the host's card. Do not put a token into a repository
URL, a settings file or a support report.
