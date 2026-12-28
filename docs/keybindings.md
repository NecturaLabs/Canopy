# Keybindings

Canopy is keyboard-first, in the spirit of Omarchy: a launcher-style command palette, a cheatsheet
one key away, vim motions and single-key, lazygit-style actions for Git. Every binding lives in
one table, `BINDINGS` in `crates/canopy-app/src/keymap.rs`, which both dispatches the keys and
draws the cheatsheet (`?`, or Ctrl+/) and Settings → Keyboard, so those two always match the
code.
The tables at the end of this page are written from it by a test (the `add-keybinding` skill is the
recipe).

Everything on screen can be reached without a pointer:

- **Tab** and **Shift+Tab** go through the controls in reading order. A list, a diff and a blame
  are one stop each: the arrows go through their rows, Home and End to the first and last, and
  Shift with an arrow marks files or picks lines. Shift+F10 opens a row's menu.
- **F6** and **Shift+F6** go to the next and previous pane and back to the control that had focus
  there, also out of the commit message or a long diff.
- The motion keys (`j`, `k`, `gg`, `G`, Page Up and Down) move in the list or scrolling pane that has
  focus, and in the view's own list otherwise.
- **Space** in Changes stages the selected file, and Enter opens what has focus.

## Why the keys are what they are

Omarchy's own bindings (`/usr/share/omarchy/default/hypr/bindings/`, its tmux and terminal
configs) follow a few rules, and Canopy's follow the same ones:

- **Each layer owns its modifiers and a lower layer never uses a higher one's.** Super is the
  window manager's: every window, workspace, launcher and menu action. Alt and Ctrl+Alt belong to
  cycling windows and monitors (Alt+Tab, Ctrl+Alt+Tab, Ctrl+Alt+Delete) and to tmux's no-prefix
  chords; tmux can use Ctrl+Space and Ctrl+B inside the terminal. Print, the media keys, the legacy Omarchy F9 dictation binding, and the
  Caps Lock compose key belong to the system. Whatever runs inside gets Ctrl and bare keys.
- **The key names the thing, the modifier names the variant.** Shift reverses or moves
  (Tab/Shift+Tab, focus/swap, move to workspace); Alt is the fine or quiet form; Ctrl is the
  broader one. The same letter keeps its family across the variants.
- **Mnemonic letters, positional digits, Tab to cycle, arrows to move, Esc to dismiss, comma for
  settings, Space for the launcher, help one key away.** Every binding has a description.
- **One owner per chord**, and nothing is rebound silently.

Canopy is the app inside, so it uses the Ctrl layer, mirroring Omarchy's Super chords with Ctrl:

| Omarchy (Super) | Canopy (Ctrl) |
|---|---|
| Space, the launcher | Ctrl+K, the command palette (also Ctrl+P) |
| W, close window | Ctrl+W, close tab |
| Tab / Shift+Tab, next / previous workspace | Ctrl+Tab / Ctrl+Shift+Tab, next / previous tab |
| 1 … 0, workspace | Ctrl+1 … 9, tab |
| − / =, resize | Ctrl+− / =, zoom |
| K, keybindings | ? or Ctrl+/, the cheatsheet |
| comma, notifications | Ctrl+, settings |

Rules, each guarded by a test in `keymap.rs`:

- **Super is never bound.** It belongs to the window manager, and nothing fires while it is held.
- **Alt is never bound.** A press carrying Alt matches no chord, except a character typed with
  AltGr (`[`, `?`). That keeps Alt+Tab, Ctrl+Alt+Tab, Ctrl+Alt+Delete and tmux's chords
  Omarchy's, and the keys Omarchy owns (F9, Print, media keys) are not used either.
- **Shift turns a family around:** `p` pull and `P` push, `s` stash and `S` pop, `b` and `B` take
  both, `g` and `G`, Ctrl+Tab and Ctrl+Shift+Tab.
- Capital letters shown as single-key shortcuts mean Shift plus that letter; `P`, for example,
  means Shift+P.
- **A dialog may have keys of its own**, and only the commit editor does. Nothing under a dialog takes
  a key, so these can be lazygit's own letters although a view uses them for something else.
- **Bare keys never fire while a text field has focus**, nor while a select's open list is taking
  letters (type-ahead). Only the "Anywhere" chords, which all
  carry Ctrl, or are Esc or a function key, work while typing. Their Git twins are Fork's Ctrl+Shift chords,
  chosen so they never take a text-editing chord (Ctrl+A, C, V, X, Z, Y). Pull and push are the
  one family whose letters differ between the layers (`p` and `P` against Ctrl+Shift+L and
  Ctrl+Shift+P), on purpose: the Ctrl twin of `p` would be Ctrl+P, the palette's alias, and
  Fork's pair keeps push, the one that leaves the machine, apart from pull.
- **Ctrl+Space is not a default**, nor is Cmd+Space on macOS. Canopy leaves them available for
  input methods or the system launcher; a custom shortcut can still use that chord.
- **System shortcuts stay with the system.** `RESERVED` in `keymap.rs` lists what each desktop keeps,
  reviewed 2026-12-28 against the pages of
  [GNOME](https://help.gnome.org/gnome-help/keyboard-shortcuts-set.html),
  [KDE Plasma](https://docs.kde.org/stable_kf6/en/khelpcenter/fundamentals/kbd.html),
  [Omarchy](https://omarchy.org/manual/hotkeys/) (including the [older optional F9 dictation binding](https://learn.omacom.io/2/the-omarchy-manual)),
  [macOS](https://support.apple.com/en-ie/102650), and
  [Windows](https://support.microsoft.com/en-us/accessibility/windows/keyboard-shortcuts-in-windows).
  It also has the input method switch of Fcitx. Settings warns when a key you choose is on the list
  of a desktop Canopy may be running on. The macOS same-action exceptions are Cmd+Q (Quit) and Cmd+W (Close the current tab).
  The test checks Canopy's defaults, not what a real window manager forwards, user remaps,
  every input method, or hardware keys that egui cannot represent.
- **One owner per chord.** A test fails if two bindings in overlapping scopes share one.
- Ctrl is Cmd on macOS (the Control key is accepted there too), except for Ctrl+Tab and
  Ctrl+Shift+Tab. Those use the physical Control key on every platform. On macOS, Cmd+Tab
  and Cmd+Shift+Tab belong to the system app switcher. Canopy doesn't bind Control
  and Command together, so Control+Cmd+Q stays Lock Screen, not Quit. Control with an arrow or Space
  is left to Mission Control and the input sources. A bare character shortcut
  (`?`, `/`, `[`, `]`, `=`) matches whatever keys the layout needs to type it.

- **A new default gives way.** A default added after keys could be changed is dropped where a saved
  choice of yours already uses its key.

## Changing a key

Settings → Keyboard lists every row of the tables below with its keys, the tab jumps too.

- **Change** (or **Set**) waits for the next key press and gives the row that one key; **+** adds one
  more, up to four. Hold the modifiers and press the key, as in use (Ctrl+Shift+G); a modifier alone
  is never taken, and Esc cancels.
- **Clear** removes the row's keys. Its action stays in the palette. Esc and the key for a row's menu
  can be changed but not cleared.
- **Reset** returns the row to its default unless another row uses that key now, and **Reset all**
  every row.

The rules above hold for what you choose. A key another row uses is refused, with a line under the
row naming it, and so are Super, F9, Tab without Ctrl, a Ctrl key in a single-key row, and a key
that writes text in an "Anywhere" row. Alt is never read. A row with a double press (`gg`) fires on
one press of any other key.

A change is saved in the settings as `keybindings`: the row, written `Command.Section`, to its keys
apart by a space (`ctrl+shift+symbol+Key`), or `unbound`. It travels with Settings export and import
and applies on the next frame. A saved or imported file is held to the same rules: an entry is
ignored when it names no row, is not a key, repeats one, has more than four, breaks a rule or asks
for a key another row uses. When two entries ask for the same free key, the one later in the table
keeps it. Ignored entries are dropped when the settings load or import, so they are not saved or
exported again, and an import says how many it dropped.

<!-- keys: written by the test the_reference_page_matches_the_table -->

## Anywhere

Work also while a text field has focus.

| Linux and Windows | macOS | Action |
|---|---|---|
| `Ctrl+K` or `Ctrl+P` | `Cmd+K` or `Cmd+P` | Open the command palette |
| `Ctrl+/` | `Cmd+/` | Show keyboard shortcuts |
| `Ctrl+O` or `Ctrl+T` | `Cmd+O` or `Cmd+T` | Open a repository in a new tab |
| `Ctrl+Shift+N` | `Cmd+Shift+N` | Clone a repository |
| `Ctrl+Shift+I` | `Cmd+Shift+I` | Create a new repository |
| `Ctrl+W` | `Cmd+W` | Close the tab (not while typing) |
| `Ctrl+Shift+Tab` | `Ctrl+Shift+Tab` or `Cmd+Shift+[` | Previous tab |
| `Ctrl+Tab` | `Ctrl+Tab` or `Cmd+Shift+]` | Next tab |
| `Ctrl+1` | `Cmd+1` | Go to tab 1 |
| `Ctrl+2` | `Cmd+2` | Go to tab 2 |
| `Ctrl+3` | `Cmd+3` | Go to tab 3 |
| `Ctrl+4` | `Cmd+4` | Go to tab 4 |
| `Ctrl+5` | `Cmd+5` | Go to tab 5 |
| `Ctrl+6` | `Cmd+6` | Go to tab 6 |
| `Ctrl+7` | `Cmd+7` | Go to tab 7 |
| `Ctrl+8` | `Cmd+8` | Go to tab 8 |
| `Ctrl+9` | `Cmd+9` | Go to tab 9 |
| `F5` or `Ctrl+R` | `F5` or `Cmd+R` | Refresh |
| `Ctrl+Shift+F` | `Cmd+Shift+F` | Fetch |
| `Ctrl+Shift+L` | `Cmd+Shift+L` | Pull |
| `Ctrl+Shift+P` | `Cmd+Shift+P` | Push |
| `Ctrl+Shift+A` | `Cmd+Shift+A` | Approve the selected request |
| `Ctrl+Shift+M` | `Cmd+Shift+M` | Merge the selected request (asks first) |
| `Ctrl+Shift+H` | `Cmd+Shift+H` | Stash changes |
| `Ctrl+Shift+S` | `Cmd+Shift+S` | Stage all changes |
| `Ctrl+B` | `Cmd+B` | Create a branch |
| `Ctrl+Enter` | `Cmd+Enter` | Commit staged changes |
| `Ctrl+F` | `Cmd+F` | Search history, or filter the requests |
| `Ctrl+,` | `Cmd+,` | Open settings |
| `Ctrl+=` or `Ctrl++` | `Cmd+=` or `Cmd++` | Zoom in |
| `Ctrl+−` | `Cmd+−` | Zoom out |
| `Ctrl+0` | `Cmd+0` | Reset zoom |
| `Ctrl+Q` | `Cmd+Q` | Quit Canopy |
| `Esc` | `Esc` | Close what is open |
| `F6` | `F6` | Go to the next pane |
| `Shift+F6` | `Shift+F6` | Go to the previous pane |
| Not set | Not set | Create a repository on GitHub or GitLab |
| Not set | Not set | Switch to the next theme |
| Not set | Not set | Check for updates |
| Not set | Not set | See what's new in Canopy |
| Not set | Not set | About Canopy |
| Not set | Not set | Open the log folder |

## Lists and views

Only while no text field has focus.

| Linux and Windows | macOS | Action |
|---|---|---|
| `?` | `?` | Show keyboard shortcuts |
| `1` | `1` | Go to History |
| `2` | `2` | Go to Changes |
| `3` | `3` | Go to pull / merge requests |
| `j` or `↓` | `j` or `↓` | Next commit, file or request |
| `k` or `↑` | `k` or `↑` | Previous commit, file or request |
| `PgDn` or `Ctrl+D` | `PgDn` or `Cmd+D` | Down a page |
| `PgUp` or `Ctrl+U` | `PgUp` or `Cmd+U` | Up a page |
| `gg` or `Home` | `gg` or `Home` | Go to the top |
| `G` or `End` | `G` or `End` | Go to the bottom |
| `/` | `/` | Search history, or filter the requests |
| `R` | `R` | Refresh |
| `Shift+F10` | `Shift+F10` | Open the menu of the focused row |
| Not set | Not set | Show diffs side by side or in one column |

## History

Only while no text field has focus.

| Linux and Windows | macOS | Action |
|---|---|---|
| `T` | `T` | Tag the selected commit |
| `F` | `F` | Search history for changed text |
| `y` | `y` | Copy the selected commit's ID |
| `o` | `o` | Open the commit (or request) on GitHub / GitLab |
| Not set | Not set | Start bisect: the selected commit works |
| Not set | Not set | Bisect: the selected commit works |
| `i` | `i` | Edit the commits after the selected one |
| Not set | Not set | Create a branch at the selected commit |
| Not set | Not set | Check out the selected commit |
| Not set | Not set | Cherry-pick the selected commit |
| Not set | Not set | Revert the selected commit |
| Not set | Not set | Reset to the selected commit, keep changes staged |
| Not set | Not set | Reset to the selected commit, keep changes unstaged |
| Not set | Not set | Hard reset to the selected commit (asks first) |
| Not set | Not set | Copy the selected commit's message |
| Not set | Not set | Export commits as patches |
| Not set | Not set | Show the history of the selected file |
| Not set | Not set | Show who last changed each line of the selected file |

## Changes

Only while no text field has focus.

| Linux and Windows | macOS | Action |
|---|---|---|
| `c` | `c` | Write the commit message |
| Not set | Not set | Focus first changed line |
| `Space` | `Space` | Stage or unstage the selected file |
| `a` | `a` | Stage all changes |
| `u` | `u` | Unstage all changes |
| `d` | `d` | Discard the selected file (asks first) |
| `E` | `E` | Open the selected file in your editor |
| Not set | Not set | Copy the selected file's path |
| Not set | Not set | Ignore the selected file |
| Not set | Not set | Stop tracking the selected file (asks first) |
| Not set | Not set | Discard all changes (asks first) |

## Resolving a conflicted file

Only while no text field has focus.

| Linux and Windows | macOS | Action |
|---|---|---|
| `]` | `]` | Next conflict |
| `[` | `[` | Previous conflict |
| `h` | `h` | Accept current version (left) |
| `l` | `l` | Accept incoming version (right) |
| `b` | `b` | Accept both, current first |
| `B` | `B` | Accept both, incoming first |
| `A` | `A` | Accept the common ancestor |
| `e` | `e` | Edit the conflict by hand |
| `z` | `z` | Undo the choice for this conflict |

## Repository actions

Only while no text field has focus.

| Linux and Windows | macOS | Action |
|---|---|---|
| Not set | Not set | Start bisect: the current commit is broken |
| Not set | Not set | Bisect: mark the checked-out commit good |
| Not set | Not set | Bisect: mark the checked-out commit bad |
| Not set | Not set | Bisect: skip the checked-out commit |
| Not set | Not set | Reset bisect |
| `f` | `f` | Fetch |
| `p` | `p` | Pull |
| `P` | `P` | Push |
| `n` | `n` | Create a branch |
| `m` | `m` | Merge or rebase |
| `s` | `s` | Stash changes |
| `S` | `S` | Pop the latest stash |
| `r` | `r` | Rebase the current branch |
| `w` | `w` | Create a worktree |
| `t` | `t` | Open a terminal here |
| `O` | `O` | Create a pull / merge request |
| `Z` | `Z` | Undo the last operation (asks first) |
| Not set | Not set | Rename the current branch |
| Not set | Not set | Update the current branch from its base |
| Not set | Not set | Continue the merge, rebase or other operation |
| Not set | Not set | Abort the merge, rebase or other operation (asks first) |
| Not set | Not set | Force push with lease (asks first) |
| Not set | Not set | Publish the repository |
| Not set | Not set | Add a remote |
| Not set | Not set | Open the repository on GitHub / GitLab |
| Not set | Not set | Show the repository in the file manager |
| Not set | Not set | Open repository settings |
| Not set | Not set | Show repository insights |
| Not set | Not set | Show the reflog |
| Not set | Not set | Clean up merged branches |
| Not set | Not set | Clean up old branches and worktrees |
| Not set | Not set | Forget missing worktrees |
| Not set | Not set | Apply a patch |
| Not set | Not set | Edit the ignore rules |
| Not set | Not set | Add a submodule |
| Not set | Not set | Update submodules |
| Not set | Not set | Set up git-flow |
| Not set | Not set | Start a git-flow branch |
| Not set | Not set | Finish a git-flow branch |
| Not set | Not set | Download Git LFS files |
| Not set | Not set | Fetch Git LFS objects only |
| Not set | Not set | Show Git LFS files and tracked patterns |
| Not set | Not set | Show Git LFS locks |

## Editing commits

Only in the Edit commits dialog. It takes the keyboard from everything under it, so its keys can repeat the views'.

| Linux and Windows | macOS | Action |
|---|---|---|
| `j` or `↓` | `j` or `↓` | Next commit of the plan |
| `k` or `↑` | `k` or `↑` | Previous commit of the plan |
| `p` | `p` | Pick: keep the commit |
| `r` | `r` | Reword its message |
| `e` | `e` | Edit: stop there to change its files |
| `s` | `s` | Squash into the commit above |
| `f` | `f` | Fixup: squash without its message |
| `d` | `d` | Drop the commit |
| `Ctrl+↓` | `Cmd+↓` | Move the commit later |
| `Ctrl+↑` | `Cmd+↑` | Move the commit earlier |

<!-- keys: end -->
