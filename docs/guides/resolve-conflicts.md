# Resolve conflicts in Canopy

1. In **Changes**, open a file listed as conflicted. Read both sides and the common version
   when available. During a rebase, **Current** is what you are rebasing onto; **Incoming** is
   the commit being replayed. Do not assume **Current** is your original branch.
2. Choose the intended content in the resolver, or edit the file in your editor and save it.
   Review the full result and remove leftover conflict markers before staging.
3. Choose **Save as resolved** when shown, or stage the resolved file. A deletion may itself be
   the intended resolution; verify it before staging. Repeat until no conflicted files remain.
4. Run the checks relevant to your changes, then choose **Continue** in the operation banner.
   A rebase can stop again at a later commit; repeat the steps if it does.
5. If you want to stop instead, read the confirmation under **Abort** before accepting it.
   If only the reapplication of stashed changes conflicted after the operation completed,
   there may be no operation left to continue or abort. Read Canopy's message, resolve the
   files in **Changes**, and verify where the stashed changes remain before dropping anything.

Check **History** and **Changes** when finished, especially before pushing.
