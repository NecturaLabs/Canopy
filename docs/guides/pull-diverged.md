# Pull when branches diverge

Divergence means both your local branch and its upstream have commits the other lacks. In
the default fast-forward-only mode, **Pull** checks first and asks what to do. If **Follow my
git config** is on and your configuration already chooses a strategy, Canopy follows it.

1. Check the branch and upstream. If you are not ready to combine them, cancel. You can review
   both branches in **History** before trying again.
2. Choose **Rebase (recommended)** for unpublished local commits you want to put on top of
   the upstream. Rebase gives the replayed commits new IDs. Choose **Merge** to preserve both
   histories and the existing commit IDs, especially if others already use the local commits.
3. Leave **Remember my decision** at **Don't remember** unless you intend to change future
   pulls. Choose **Pull with rebase** or **Pull with merge**.
4. Review any likely conflicts Canopy lists or new upstream commits it reports before
   proceeding. If the pull stops in **Changes**, [resolve the conflicts](resolve-conflicts.md)
   before continuing or abort the operation.

Afterward, check **History** and **Changes**. Pull does not push your result.
