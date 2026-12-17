# Open a repository safely

1. Use **Open repository** and select the repository. If Canopy asks **Trust this repository?**,
   read the listed folders. Trust covers each whole folder and its contents, including files
   added later. A linked worktree can require related Git folders outside the working folder.
2. If you do not know or trust the repository's source and Git configuration, choose
   **Don't trust**. You can still inspect **History** and diffs. Git actions such as staging,
   pulling and pushing are blocked.
3. To allow Git actions later, use **Trust…** in the read-only banner. Confirm only when you
   mean to trust all the folders listed. In **Settings → Privacy → Trusted folders**, review
   the list and remove a folder when it should no longer be trusted.

Keep **Trust safety** on. Disabling it removes the check for every repository. Removing trust
blocks future jobs; it does not cancel a job already running.
