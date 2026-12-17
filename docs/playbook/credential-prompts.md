# Verifying credential prompts

Start from a [private Canopy session](../playbook.md#running-the-app-live-private-xvfb).
Use only disposable repositories, keys and passwords.

- For HTTPS, serve a bare Git repository on loopback through `git http-backend`. Use a
  fixture certificate for the loopback address and configure its CA only in the fixture
  repository. Require fixture credentials and put Git's credential store in the scratch
  folder. Fetch with a wrong password, cancel at a fresh prompt, retry with the correct
  password, then fetch again to check that Git reuses its helper without prompting.
- For the OpenSSH key reader, use a disposable encrypted key and a local Git fixture that
  runs `ssh-keygen -y` in place of Fetch. Keep the app's askpass environment so the real key
  reader requests the passphrase. Test wrong, cancelled and correct replies. Repeat with
  an external `SSH_ASKPASS` program that supplies only the fixture passphrase and records
  that it was called. This tests the helper, not a connection to an SSH server.

On December 17, 2026, on Linux `dev` at `8df64c7` (Git 2.56.1, OpenSSH 10.0p2),
the HTTPS password was masked, refusal and cancellation produced separate messages,
and the helper handled the second authenticated Fetch without a dialog. Both Normal
and Detailed logs and the saved session and settings files were checked for the fixture
passwords; neither password appeared. The remote URL held no credential.

The OpenSSH key reader opened Canopy's **Unlock SSH key** dialog, failed on an incorrect
or cancelled reply, and succeeded after a retry with the right passphrase. With an
external helper set, it used that helper and showed no Canopy dialog. The fixture
passphrase did not appear in the Detailed logs or settings. Host-key acceptance and
the SSH confirmation and notice prompts were not verified by this run.
