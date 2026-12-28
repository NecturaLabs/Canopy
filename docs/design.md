# Design system

Canopy's visual language: a calm, dark workspace where colour is reserved for meaning (branches,
state, actions). All values here are implemented as tokens in
`crates/nectura-ui/src/theme.rs`, which is the only place colours, spacing and radii are
defined. When a token or component changes, update this document in the same change.

## Principles

1. **Content first.** The commit graph, file lists and diffs carry the colour. Chrome stays
   neutral: panels differ from the background by one or two steps of lightness, not by hue.
2. **Colour has a job.** Accent marks focus and primary actions; lane colours identify lines of
   history; success, warning and danger mean exactly that. Nothing is coloured for decoration.
3. **Dense but calm.** Fork-level information density with generous line height, hairline borders
   instead of heavy separators, and aligned columns.
4. **Instant feedback.** Every action responds within a frame (hover, press, selection); work that
   takes longer shows a spinner and ends in a toast.
5. **Keyboard parity.** Everything reachable by mouse is reachable from the keyboard or the command
   palette.

## Colour tokens

Every colour is defined in `nectura-ui/src/theme.rs` and nowhere else. A theme is a `Palette`: the colours
both styles share (text, accents, status, lanes, syntax, focus, selection, shadows,
scrim, glass) plus two `Surfaces` sets, one per Style. Views read the active set with `theme::surfaces(ctx)` and
the shared colours with `theme::palette(ctx)`.

- **Standard** (the default) is round-2 concept 1: flat fills, two-tone chrome (`panel` one step
  lighter than the `bg` ground in dark themes, darker in light), flush panes divided by 1 pt
  `border` seams, flat `raised` secondary buttons, tonal primary and danger buttons, and soft
  shadows only under floating layers. A line parts two regions, marks a place to type or rings a
  layer in front; a control is told apart by its fill, never by a rim (`Palette::control_ring`,
  which only high contrast has). Content is painted on `pane`, which equals `bg`.
- **Deeper** is concept 4, "a floating instrument": the ground recedes and what you work on floats
  over it. The tab strip sits on the ground and the action bar is a lifted card (`deck`, with the
  deck's gradient, highlight and shadow and a `pane_edge` ring). Content panes are cards (`pane`,
  `pane_edge`) with the gutter on every side, gradient fills (`Fill { top, bottom }`), stronger
  highlights and layered shadows. History splits into two cards, the commit table and the commit
  details, at the details panel's resize handle; a hovered or dragged split shows a thin
  `focus`-tinted line. The focused card's hairline takes a little `focus` all the way round
  (`kit::paint::pane_focus`, which the gallery's pane samples use too), the same on every side.

Each theme builds both styles from one surface ladder in its own neutral hue: Standard's chrome is
at least 2.5 L* off the ground and Deeper's cards at least 4 L* (`surface_steps_are_visible`), so
the steps read on any display without becoming boxes.

Interaction states are translucent overlays of `hover_ink`: `hover()`, `hover_strong()`,
`pressed()` and Dense's `zebra()`; selection is the `selected()` wash with no side bar. Status
tints (`success_tint()` and so on) are 16% washes of `Palette::tones`: in dark themes the status
colours themselves (amber a brighter one), in light themes a brighter, more chromatic hue of each, so
a wash reads clean rather than beige, khaki or lilac. `Palette::wash` gives every badge, chip and ref pill
such a base: a status colour its tone, any other colour a lifted one on a light theme
(`light_washes_keep_their_colour`); text and the status colour stay readable on every wash
(`status_washes_keep_text_readable`). `danger` is the text-grade red. `danger_base` colours
error rings and the Danger button's focus ring and tints its tonal fill. `danger_solid`
fills strong error count badges. Light themes ring the switch knob in `knob_edge`. Disabled controls use
`Palette::disabled_text` on `Surfaces::disabled_fill` with a `disabled_edge` ring (icon buttons too), flat in both
styles and never dimmed again with `DISABLED_ALPHA` (`disabled_tokens_are_readable`: at least
3:1, 4.5:1 at high contrast). A banner's or callout's action can be disabled too, so disabled text
also keeps 3:1 on every status wash and 3.5:1 on the washes of the grounds banners sit on
(`disabled_actions_read_on_banners`; high contrast 4.5:1 throughout). An unavailable option in
an open list names a real program, so there it keeps 4.5:1 on the opaque list and on its glass over
the pane or any backdrop the blur can show (`unavailable_options_read_in_an_open_list`).

Diff colours are their own tokens, so a passing check and an added line do not share a green.
`added_bg`, `removed_bg` and the line-number gutters `added_gutter`, `removed_gutter` are the row
and gutter tints, and `diff_added` and `diff_removed` the ink of the `+` and `−` marks and of
every diffstat (file lists, commit cards, the request summary line, the diffstat blocks); they are
richer than `success` and `danger`, which keep meaning a passing or failing check and the other
states. Code text keeps its contrast on the tinted rows (text 7:1, syntax colours 4.5:1) and the inks
keep 4.5:1 on every ground, row state, diff row and gutter (`every_theme_meets_contrast_targets`). The
pair is also apart in lightness, green lighter than red in dark themes, so it reads without hue.

| Theme | `added_bg` / `added_gutter` | `removed_bg` / `removed_gutter` | `diff_added` | `diff_removed` |
|---|---|---|---|---|
| Midnight | `#032917` / `#013820` | `#411418` / `#5A1820` | `#34DE8A` | `#FF7076` |
| Daylight | `#DDF6E7` / `#BDEDD2` | `#FFE9E7` / `#FFD1CE` | `#016B3B` | `#AF001A` |
| Observatory | `#022C1D` / `#003D2A` | `#41141C` / `#5A1A27` | `#3FE0A2` | `#FF787C` |

Three themes. Midnight and Daylight are round-2 concept 1, one design in dark and in light
(`CONCEPT_ONE` in `theme.rs`, `the_default_themes_are_concept_one`), in Canopy's own colours: one blue
and neutral greys instead of the concept's indigo on blue-black, which was another product's and read
as a default nobody chose (owner, 2026-12-28).
Observatory is the Midnight that build 690 shipped, kept as a theme of its own with its navy
ground, periwinkle signature, selection bar, zenith lift and constellation art
(`observatory_is_the_released_midnight`).

| Theme | Idea | Ground and signature |
|---|---|---|
| Midnight (default) | Concept 1 | neutral near-black `#101010` under `#161616` chrome, `#2C2C2C` seams, a blue `#2A75D3` primary and `#4295FE` focus |
| Daylight | Concept 1 by day | white canvas `#FFFFFF` under `#F7F7F7` chrome, `#DCDCDC` seams, the same blue primary |
| Observatory | Build 690's Midnight | navy-ink `#0B0F19` under `#111723` chrome, a periwinkle `#646CD6` primary, starlight links |

Custom is a fourth choice, not a palette in the table: Midnight or Daylight recoloured from the
user's choices (`nectura-ui/src/custom_theme.rs`, saved as `custom_theme`). Settings, Appearance shows a
"Custom theme" group when it is chosen: Based on (Midnight or Daylight), Accent (nine hue swatches),
Accent hue (0 to 359), Accent intensity (20 to 140%), Tint (the same swatches), Tint hue and Tint
strength (0 to 100%). The defaults are Midnight's own colours. The accent recolours the blue
family (accent, focus, the primary button and its tones; selection is neutral) and the tint gives the grounds,
lines and text a hue. Every colour keeps its luminance; the grounds are then kept as far apart as
the base keeps them (Standard's panel 2.5 L* from its panes, Deeper's cards 4 L* from the window),
`contrast::lift` moves each foreground to at least the base theme's contrast ratios times 1.04, and
every colour drawn as text is moved until it reads on each wash it is drawn over (hover, selection,
diff rows, status tints). Status colours, graph lanes, syntax, danger and diff colours keep the
base's hues, and the structure (`Design`) is the base's. It is not in `ThemeId::BUILT_IN`; its
high-contrast version is derived when it is built, like the others.

Match system is a switch too, not a theme (Settings, Appearance; the toolbar's theme menu; the
command palette's "Match system: On" and "Off"). On, the theme shown is the Dark theme while the
system is dark and the Light theme while it is light (`Settings::dark_theme` and `light_theme`,
Midnight and Daylight until chosen); each offers the themes of its kind, the custom theme with the
one its base belongs to. Picking a theme by name turns the switch off. A change of the system's
mode shows at once, with Canopy in the background too: macOS and Windows report it through egui,
and on Linux `system_theme.rs` listens to the desktop portal with `gdbus monitor`. Without the
portal (only `gsettings` answers then, its unset value on GNOME alone), a change shows when the window gets the focus back.
While the system has not answered, the theme stays as it was.

High contrast is a switch over any theme, Custom included (Settings, Appearance; the toolbar's
theme menu; the command palette's "High contrast: On" and "Off"), not a theme. `nectura-ui/src/contrast.rs`
derives each theme's high-contrast colours once: the theme's grounds and hues stay, and every
colour drawn on them moves, in `OKLab` lightness, to the contrast ratio the reference keeps on
its ground (`theme::CONTRAST_REFERENCE`, Midnight at full contrast): lighter on a dark theme,
darker on a light one. A colour that already contrasts more, the graph lanes (3:1 already) and the
selection wash stay the theme's own; text on solid fills takes white or black, whichever reads.
The structure is `HIGH_CONTRAST_DESIGN` for every theme: outlines instead of shadows, an outlined
selection, a double focus ring, an underlined active tab, links underlined at rest, Atkinson
Hyperlegible titles, filled active icons, line art without glows, tighter corners, no glass. The
strict targets (text 10:1, outlines and focus 4.5:1) are tested for every theme at high contrast
(`every_palette` in the theme tests).

In the graph a lane's line runs unbroken through its nodes. A branch or merge is one sweep: it leaves
the node sideways and is vertical where the next row takes it over (`kit::graph::bend_points`). A merge is
hollow, and the checked-out commit has a ring in its lane's colour with a gap of the row's ground.

The history graph's node shape (dots, rings, squares, diamonds) and its lines between lanes
(curves, metro, circuit) are the user's choice in Settings (`theme::NodeShape`, `theme::Curve`,
`theme::set_graph`), the same in every theme.

Links are for going somewhere (a web page, release notes, another screen); an action that does
something (copy, dismiss, create) is a button, a Ghost one where it should stay quiet. Link
buttons are Inter Medium in `accent2` and underlined on hover and focus; where the link colour alone does
not set a link apart from body text, the theme's `Design::link_underline` underlines them at rest
too: at high contrast, for low vision. Links inside body text (the legal texts) are underlined at
rest in every theme (WCAG 1.4.1), heavier on hover and focus, each line of a wrapped link on its own
text. A web link (`LinkButton::url`) ends in an arrow, shows its address in a tooltip and offers
Copy link in its context menu (Copy address for an e-mail link). Every link is at least 24 points
tall (`theme::MIN_TARGET`), WCAG 2.5.8's 24 CSS pixels read as 24 points at 100% scale.

`LinkButton::max_text_width` elides long labels while retaining the whole accessible name; the
commit header uses it for long author names and provides their full text in a tooltip.

### Colour by meaning

A badge, a chip or a status glyph takes its colour from what it says, never from its place. The
kit has eight tones (`kit::Tone`), and `ui/meaning.rs` in the application gives every meaning one of
them. Views ask for `Meaning::RequestMerged.badge("Merged")`; `clippy.toml` refuses a badge or chip
made any other way, so a new one has to say what it means.

| Tone | Hue | What it says | Used for |
|---|---|---|---|
| `Success` | green | good, passed, ready | an open request, passed checks, an approval, a good bisect commit, signing on |
| `Danger` | red | failed or refused | a closed request, failed checks, changes requested, a bad bisect commit, signing that will fail, conflicts, unread errors |
| `Warning` | amber | still running, or needs the user | running checks, files not downloaded, downloads off until the folder is trusted |
| `Done` | violet | finished and put away | a merged request |
| `Information` | cyan | worth knowing, asks for nothing | a review without a verdict, commits to pull, a commit the upstream has, a public repository, a recommended choice, an update, an information toast |
| `Accent` | the theme's | yours | commits to push, an overridden setting, unread notifications |
| `Quiet` | slate | a state that is quiet on purpose | a draft, a review nobody gave yet, a skipped check or commit, signing off, a private repository, a renamed file |
| `Neutral` | grey | no state at all | counts, `+N`, topics, checks that are not loaded |

Two rules hold everywhere (tests in `ui/meaning.rs`): the states of one thing never share a tone, and
only a label without a state is grey. Meanings of one kind do share a tone (passed checks and an
approval are both green), and their glyphs tell them apart: colour never carries a meaning alone. In
the sidebar the branch glyphs stay grey, because only the checked-out branch is in colour there. The
amber and red of a line about merging say how serious it is, not what state a review is in.

`information`, `done` and `quiet` are the text colours, 4.5:1 on every ground and row state; their
washes are in `Palette::tones`. The built-in themes keep any two tones at least 0.035 apart in Oklab
(`tones_are_told_apart_by_eye`; quiet and neutral 0.02). A custom theme keeps its base's tones, so an
accent picked in one of their hues looks like that tone.

| Theme | `information` | `done` | `quiet` |
|---|---|---|---|
| Midnight | `#6AD5E2` | `#D79FFF` | `#A4B4CA` |
| Daylight | `#00626D` | `#762AA7` | `#47566D` |
| Observatory | `#8AE2E9` | `#DFACFF` | `#B1BFD3` |

### Colour in requests

A request row and the details header keep colour for what it means: the state glyph, the checks and
reviews, and the labels. The number is `accent`, the title `text`, the author and the comment count
`text_dim` and the age `text_faint`. Five hues for five fields of plain metadata hid the one red
check in the list.

Canopy uses the provider's RGB colour when it is valid. The list and details use the same
opaque tint with ink chosen to meet 4.5:1 contrast; provider colours stay out of the theme's ink
cache. When there is no valid colour, Canopy picks a theme colour from the exact label name.
Different labels can share a colour: the text identifies each label. The overflow count stays
neutral even when its text matches a label name.

Every pairing (text on every surface and state, labels on every fill end, focus, outlines, lanes,
syntax, coloured components, glass over any backdrop) is a test in `theme.rs`, run for every theme
in both styles; `Palette::ink` keeps coloured text readable on its own tint.

### Lane colours

Ten colours, assigned to lines of history in order and reused cyclically. Each theme has its own
set in `theme.rs`, led by the theme's own voices and spread round the hue wheel at one balanced
lightness: any two lanes of a theme are at least CIELAB ΔE 25 apart (`graph_lanes_are_distinct`),
and each is at least 3:1 against the background, a hovered row and a selected row. Light themes
use deeper lanes. In light themes, edges are drawn at full opacity and the node fill uses the
panel colour. Midnight's set:

| Index | Hex | | Index | Hex |
|---|---|---|---|---|
| 0 | `#4295FE` blue | | 5 | `#EE8266` coral |
| 1 | `#4CC38A` green | | 6 | `#CB81E4` orchid |
| 2 | `#E5739F` rose | | 7 | `#43C3C3` teal |
| 3 | `#D9A54A` gold | | 8 | `#9EBF5F` leaf |
| 4 | `#4EB8E9` sky blue | | 9 | `#BCC2CE` silver |

Lanes 0 to 3 are concept 1's; 4 to 8 are derived at the same lightness and 9 is a near-neutral, with 6 moved the
smallest step that keeps every pair dE 25 apart.

A ref is a tag (`radius_sm` corners) with a trace of its lane under a label in it (`Palette::pill`); only
the checked-out branch has a full ground. Twenty solid pills were louder than the commits.

### Only what earns its place

What the window leaves out, and why (owner, 2026-12-28; after Linear's "don't compete for attention you
haven't earned" and "structure should be felt, not seen"):

- **Icons** stand where they say something a word beside them does not: a state (merged, gone, missing),
  a warning, a tool without a label. Views, branches, tags, stashes, settings pages and the titles of
  dialogs are words. Fetch, Pull and Push keep their arrows; Branch to Pop are names; Terminal,
  Files and the host are icons with tooltips.
- **Counts** are plain numbers. What the branch in front of you has to push and pull stands on the
  tools that do it, on its row in the sidebar and in the status bar; its tab only keeps their room, and
  a tab in the background shows its own. The number of changed files is on Changes alone.
- **Lines**: one runs round the content, with 10-point corners where it meets the sidebar
  (`content_frame`); the bars and the sidebar are one quiet frame. A header is told apart by its
  title, a settings row by space. High contrast draws them all.
- **Fills** are for the one or two actions a view is for (Commit, Merge…, Approve). Other header
  actions are words until the pointer is on them.
- **Selection** is neutral; the accent marks what can be pressed, where you are and what is new.

## Typography

Inter for interface text, JetBrains Mono for SHAs, diffs, paths in diffs and anything that must
align. Both are bundled (SIL OFL 1.1), so metrics are consistent on Linux, macOS and Windows. The
mono face is JetBrains Mono NL, the build without programming ligatures: a version-control client
shows exact text, so `->`, `!=` or `::` draw as the characters typed and look like what copying
them gives (`fonts::tests::code_text_has_no_ligatures`). Every family ends in Canopy CJK, a
subset of Noto Sans CJK (everyday Han, kana and Hangul, 5.7 MB), so CJK file names, branches and
messages draw in a matching sans instead of missing-glyph boxes. No system font is read, so every
symbol in Canopy's own text has to be in a bundled face; `crates/canopy-app/tests/ui_symbols.rs`
fails on one that is not.
Regular is what is read, Medium what is pressed, SemiBold only a title; monospace is reserved for
code and identifiers. Light text on a dark theme is drawn with a coverage curve of 0.78: egui's own
thickens it by a weight, which made every dark screen look bold. Sizes scale with the interface zoom and display density.

One scale, as fields of the density's metrics (`theme::metrics()`); views never write a size of
their own. Dense shrinks the scale where noted. Icon glyphs are sized for their optical weight and
are not part of the scale.

| Token | Font | Size (pt), Comfortable / Dense | Use |
|---|---|---|---|
| `hero_size` | Inter SemiBold | 38 | Unused in Canopy |
| `display_size` | Inter SemiBold | 24 | Canopy's name in Welcome and About |
| `headline_size` | Inter SemiBold | 15 / 14 | The detail pane's commit subject, first-run dialog headings |
| `title_size` | Inter SemiBold | 15 | View and dialog titles, the palette query |
| `subtitle_size` | Inter SemiBold | 13 / 12 | Card and group titles, the repository name |
| `lead_size` | Inter Medium or SemiBold | 13 / 12 | The text that leads a row, field labels, primary buttons |
| `body_size` | Inter Regular or Medium | 13 / 12 | Default text, table rows, buttons |
| `meta_size` | Inter Regular | 12 | Metadata beside a row's main text, toast bodies, setting descriptions |
| `small_size` | Inter Regular or Medium | 12 / 11 | Hints, ref pills, status bar, section labels and table headers (`theme::section_label`) |
| `micro_size` | JetBrains Mono Regular | 11 | Counts at the end of a row or a section label |
| `mono_size` | JetBrains Mono Regular | 12 | Diffs, commit message editor, error output |
| `sha_size` | JetBrains Mono Regular | 12 | Short SHAs and History dates |
| `chord_size` | JetBrains Mono Regular | 11 / 10.5 | Keycaps |

Settings → Keyboard reuses the shortcuts sheet rows and keycaps. Palette entries lead with
repository and current-view actions before app commands; staging buttons include their keys
in tooltips.

The shortcuts sheet keeps whole groups in order and balances its two columns by their estimated
rendered heights, including stacked descriptions; narrow windows use a single column.

Every label is written in sentence case; nothing is set in capitals. A section label (a sidebar
section, a table column, a menu group) is `small_size` medium in `text_faint`: it names what follows
and stays quieter than it. The title over a list of files ("Unstaged", "3 files changed") is
`lead_size` semibold in `text`, with its count beside it as a plain `text_faint` number: how many
files changed is neither a warning nor a success. Only Conflicts keeps a red badge.

The global Body, Button, Small and Heading styles use the typography tokens in `theme.rs`.
History rows are 30 points tall, diff lines 20 points.

Settings grows with the viewport up to 1120 × 900 logical points, keeping a 24-point outer
margin and a compact section picker when its navigation sidebar would crowd the content.

## Spacing

In a pane, boxes (selected rows, fields, buttons at an end) stand `SM` from its edges and text 18
points, `SM` plus a row's padding: a commit's subject, "1 file changed" and the files' letters share
one line, as Unstaged and its rows do. The sidebar's rows stand `SM` in too, under the view switcher.
A code pane (diff, blame, resolver) starts its text at `MD`.

A 4 pt base grid: `XS` 4, `SM` 8, `MD` 12, `LG` 16, `XL` 24, `XXL` 32. Everything else that has a
size (type scale, icons, radii, control and row heights, toolbar anatomy, graph geometry) is a
`Metrics` field, one table per (Density, Style) pair, read with `theme::metrics()`.

| | Comfortable (default, concept 1) | Dense (concept 5) |
|---|---|---|
| Body text | 13 | 12 |
| Controls (sm / md / lg) | 24 / 28 / 32 | 20 / 24 / 28 |
| History row / file row | 28 / 30 | 24 / 24 |
| Tab strip / action bar / status bar | 40 / 46 / 28 | 34 / 36 / 24 |
| Tool buttons | 30 tall | 26 tall |
| Zebra rows | off | on |

Deeper overrides the geometry only: controls 30 (26 Dense), panes as cards with a 6 pt gutter
(4 Dense).

## Radii

| Field | Comfortable | Dense | Deeper (Comfortable / Dense) |
|---|---|---|---|
| `radius_sm` | 5 | 3 | 6 / 4 |
| `radius` | 7 | 5 | 10 / 7 |
| `radius_lg` | 12 | 6 | 14 / 8 |
| `pill_radius` | 5 | 3 | 6 / 4 |

## Elevation

`theme::material(style, dark, level)` gives each `Elevation` level its top highlight, bottom line,
recess and shadow layers; `kit::paint::surface` paints them. In Standard only buttons, the
segmented thumb and the switch knob carry a 1 to 2 px contact shadow, and floating layers (menus,
popovers, tooltips, toasts, dialogs, palette, cheatsheet) a two-layer soft shadow with a 1 pt
`overlay_edge` ring. Deeper adds two-layer shadows to controls, the `Pane` shadow under cards, the field recess and the deck. Shadows take each
theme's own tinted `shadow` colour (cool slate in Daylight, the ground's hue in dark themes), and Deeper's light-theme cards add a tight contact layer under a wide soft one,
so they lift off a light ground as clearly as off a dark one. High contrast has no
highlights and rings floating layers in `control_border`. The top highlight line is white at the
level's alpha, from `theme::highlight_line`.

Translucent surfaces (off by default) blur what is behind floating layers: a layer asks
`kit::glass::layer_fill` for its fill, which adds two paint callbacks and returns `overlay` at
`glass_alpha`. The capture copies and blurs what is behind the layer (dual Kawase, about 12 pt)
and stays before the layer's shadow, so the shadow never shows through the glass;
`kit::paint::surface` moves the composite between the shadow and the fill. The composite raises
saturation x1.15, keeps the backdrop's luminance in the band the contrast checks assume
(`glass_luminance`: in dark themes anything brighter is scaled down to it; in light themes every
colour is lifted that share of the way to white, so the floor holds and what lies behind keeps
its shapes), dithers and masks to the layer's rounded rectangle. A caller that places shapes
itself takes both from `kit::glass::backdrop_shapes`: the capture before its shadow, the
composite after it (`backdrop_shape` gives them as one shape, which blurs a shadow placed before
it into the glass). The command palette and menus still place the one shape after their shadow
(`kit::overlay::surface_shapes`), so their shadow darkens the glass until they take the two; the
other floating layers get glass as they move to the kit. At most four layers a frame are glass; tooltips, the settings
screen and panes stay opaque. Dark themes leave glass little room: the dimmest text on it must
keep 4.5:1, so the backdrop shows as soft light and dark shapes rather than colour. The
setting is unavailable with high contrast, when the system asks for reduced transparency
(macOS, Windows) and when the graphics driver cannot run the blur; any failure at run time turns
it off for the session and every layer is opaque again.

## Motion

Motion is feedback, never decoration. Durations, curves and springs live in `nectura-ui/src/motion.rs`; the
kit's helpers in `nectura-ui/src/kit/anim.rs`.

| Token | Duration | Use |
|---|---|---|
| (none) | 0 | Selection, menu-item highlight, palette filtering and keyboard-opened menus change at once |
| `ROW_MOVE` | 200ms | Existing Changes, History and sidebar rows slide after a data update |
| `ROW_IN` / `ROW_OUT` | 180 / 140ms | New rows fade in where they land; removed rows fade out behind the remaining rows |
| `FAST` / `FAST_OUT` | 80 / 120ms | Hover in and out, press release, focus ring in |
| `PRESS_IN` / `PRESS_MIN` | 50 / 100ms | A press eases in; it stays visible at least this long after the button goes up, so a quick click (or one that starts an operation) is seen |
| `BASE` | 150ms | Chevrons, label crossfades, tooltips, field halo |
| `SLOW` | 220ms | Dialog and popover entrance |
| `TOAST_IN` | 280ms | Toast slide-in |
| `TOAST_SHIFT` | 200ms | Toasts sliding into the place of one that left |
| `TAB_CLOSE` | 250ms | A closed repository tab collapsing |
| `EXIT_POPUP` / `EXIT_DIALOG` / `EXIT_TOAST` | 100 / 120 / 160ms | Exits |
| `TOOLTIP_DELAY` / `TOOLTIP_SKIP` | 450 / 300ms | First tooltip delay (Settings' Tooltip delay: Quick 150ms, Normal, Slow 1s); no delay right after one closed |
| (kit) | 200ms | Another theme or contrast: the window's last picture fades out over the new look (`kit::crossfade`). A slow frame moves it on by a thirtieth of a second at most (`motion::step`) |
| `LOADING_DELAY` / `LOADING_MIN` | 150 / 400ms | Passive loading (skeleton rows, a field checking its value) appears late and stays a minimum time. A button's own operation (Fetch, Pull) is the user's action: its spinner starts at the click and crossfades in over `BASE` |

A pane whose content is read off the UI thread (the commit details, a file's diff) keeps its last
picture until the new content is there, for `LOADING_DELAY` at most (`views::steady`), so a walk
through a list does not flash an empty pane at every step.

In Changes, History and the sidebar's branch, remote branch, tag, stash and submodule lists, row
motion starts only when repository data changes. The unfiltered History graph slides as a block,
with its labels and hit targets, so adjacent lane segments stay joined. Other lists keep their
hit targets in the final layout while the painting moves. Scrolling, resizing and opening or
closing sidebar sections do not start row motion. Sidebar rows move within their own list;
other sections move together with their headings.

Curves are cubic Béziers (`EASE_OUT` by default); springs (`SWITCH`, `PRESS`, the indicator
pair) use the exact damped solution and repaint only while moving. Buttons scale their content
to 0.97 while pressed. Settings → Appearance → Motion offers Match system (the default), Reduced
and Full; the system answer comes from `platform::prefers_reduced_motion` on a background thread.
Reduced makes every duration zero, lands every spring at once, turns the press scale off,
stops egui's scroll glide (`motion::scroll_animation`: a wheel step or a scroll-to jumps) and
stills the illustrations. Only spinners and skeletons repaint continuously, and only while shown.

## Iconography

Phosphor icons (`egui-phosphor`), regular weight at 16px for toolbar and list icons, fill weight
for state markers (HEAD, conflict, current branch). Icons inherit `text-dim` and take `text` on
hover and `accent` when active. Icon-only buttons always have a tooltip naming the
action and its shortcut. Which controls have an icon at all: "Only what earns its place" above.

Settings → Appearance → Tooltips sets which tooltips show (`overlay::TooltipLevel`). Helpful, the
default, shows what the screen does not: an icon-only control's name, why a control is
unavailable, cut-off text, shortcuts, and details such as full dates, addresses and paths. A
tooltip that only describes a labelled control (a kit button, toggle, field or chip with its name
on screen and no shortcut) or says how to use something is `Tooltip::extra` and shows only at
All. Every level, Off included, shows why a control is unavailable, also for kit buttons that
draw themselves disabled, and a help mark's explanation (`Tooltip::always`). A truncated label's tooltip shows only when
the label is actually cut.

A glyph beside text takes the text's size. A glyph drawn on its own takes one of the icon sizes
in the density's metrics:

| Token | Size (px), Comfortable / Dense | Use |
|---|---|---|
| `icon_xs` | 12 | Disclosure chevrons, close crosses on tabs and recent repositories |
| `icon_sm` | 13 | Sidebar row glyphs, tab and segmented-control icons |
| `icon_md` | 15 | Buttons, palette rows, settings navigation, request status |
| `icon_lg` | 16 / 15 | Beside a dialog's title |
| `icon_tool` | 16 / 15 | Toolbar tools |
| `icon_toast` | 18 / 15 | A notification's leading glyph |
| `icon_xl` | 24 / 22 | The logo in Welcome's and About's larger sizes |
| `icon_hero` | 32 / 28 | The centre of an empty or finished state |

## Layout

```text
┌──────────────────────────────────────────────────────────────────────────┐
│ Tabs:  [canopy] [tidepool] [+]                        Search   Settings  │
├──────────────────────────────────────────────────────────────────────────┤
│ Toolbar: History|Changes|Requests  Fetch Pull Push Branch Merge Stash   │
├──────────────┬───────────────────────────────────────────────────────────┤
│ Sidebar      │ History: graph │ message │ author │ date │ SHA           │
│ BRANCHES     ├───────────────────┬───────────────────────────────────────┤
│ REMOTES      │ Commit metadata   │ Selected file diff                    │
│ TAGS/STASHES │ and changed files │                                       │
├──────────────┴───────────────────┴───────────────────────────────────────┤
│ Status: branch  ↑2 ↓0  what is under way                path / Git       │
└──────────────────────────────────────────────────────────────────────────┘
```

- Sidebar defaults to 250 points (resizable, 190–460). Below 1000 logical points it moves into
  the toolbar's navigation menu, preserving room for repository content. The menu is as tall as
  its content, or, past 70% of the window, ends under its last whole row. It stays open for
  section toggles, double-click checkout and context menus. A section's items sit one
  `tree_indent` right of its header's icon (the header reads as their parent; a remote's branches
  one level further). At each level of a tree a folder and a branch share one label column. Only
  the checked-out branch has a mark before its name; merged, squashed and gone upstreams have theirs
  at the right end. Selection and hover fills
  span the full width; a new tab opens only Branches, and a section the user opened or closed
  keeps its state. The Remotes header carries no button and no menu.
- History column widths follow the currently visible rows: graph lane spans, ref pills and
  messages, author names and formatted dates. One ref pill is at most 220 points wide (cut with
  "…", its tooltip the full name); a row's pills take at most 55% of the description column and
  leave the message at least 160 points, and those that do not fit become one neutral "+N" badge
  whose tooltip lists them. Metadata sits after the measured message width
  instead of at the far window edge. Narrow views omit lower-priority columns; long messages
  elide, and busy graphs compress their lane spacing. Measurements stay bounded to the viewport.
- History details sit below the graph, initially 40% of its available height, growing with
  a tall window. It fits the open diff, and keeps its height for one within 64 points of fitting, so the
  list holds still while the arrows walk through it. The pane starts at 290 points or more and can be dragged down to 160; its maximum leaves
  history controls and four to six complete rows. Expand slides the details up over the table (`SLOW`), and
  Back to history or Esc slides them down to the height they had. Both controls sit beside the commit summary and remain
  available while files load or no file is selected. When that readable split cannot fit, History and Commit details
  share the area through two explicit mode controls; a selected commit initially shows its details.
- The commit details' header starts with the subject, always at the same place, elided with its full
  text in a tooltip. The author's picture and name, the commit ID (a button with a copy icon) and the
  parent links follow it on the same row, neutral until the pointer is on them (`LinkButton::quiet`),
  the IDs in the code face, with Expand alone at the right end; when they leave the subject less than
  280 points they take a second row. Dates remain in the History row's tooltip. A compact window has
  the subject in the strip beside the History and Commit details switch, and the same facts at the
  top of the card. The name opens the commit identity card with the committer (when it differs),
  signature status, profile link and picture explanation.
- The details card holds only the description and the "N files changed" title, in line with the rows under it, with its
  line counts above the file rows: the description scrolls independently behind a fade, leaving
  room for the title and two file rows. A commit
  without a body goes directly to its files. File names take precedence over folders and have
  full-path tooltips. A file's status is a letter in its colour with nothing behind it (`ChangeBadge`):
  green for added and untracked, `accent2` for modified, red for deleted and conflicted, neutral for
  renamed. Amber is left to warnings. Automatic inspector height
  follows the header and card contents; a manual resize takes precedence.
- Commit metadata and the Changes file list take at most 40% of their available width, leaving
  the rest for the diff or request details. The request list starts at 45% of the pane (320 to
  560 points, following the window; down to 240 in a pane under 660 points) and goes to 60% or 800 points. The Changes file list, the
  request list and History's commit info are resized with `kit::split::SplitHandle` (drag, the arrow keys while it has focus,
  a double-click resets it) and keep their width across restarts; the request list keeps only a
  width the user set, else it follows the window. Pane limits follow the current viewport.
  When the Requests pane is under 640 points wide or 400 high, List and Request share
  the space. The request opens at its description. Actions reveals the full title, branches,
  labels and review controls. Escape returns focus to the selected row.
  Read-only diff headers share a wrapping row at short heights to keep more changed lines
  visible without reducing text size.
- Draft requests use a dim pencil icon in the list, distinct from the green open request icon;
  the full state and branch pair remain available on hover.
- A request row has no fixed height. Comfortable (the default): the state glyph and `#number title`
  (medium weight, the number in `accent`, the title in `text`, up to two lines, an ellipsis
  only after the second), the checks and review glyphs at the right of the first line, the author
  (`text_dim`) and age (`text_faint`) in `small_size` with the label chips right-aligned on
  that line, and the description in `small_size` `text_dim` (up to
  two lines). A row is at least `request_row_height` and otherwise as tall as its text plus `SM`
  above and below; the list virtualises by the measured heights. Dense: one line, the state glyph,
  `#number title` cut with an ellipsis, the label chips (at most 40% of the line, with "+N" or "N
  labels" when they do not all fit) and the check and review glyphs at the right, no author line
  and no preview (the tooltip and the row's spoken name keep them); a row is the height of a list
  row (`row_height`) unless the text is taller.
- The list's toolbar has a list-dashes `IconButton` ("Show dense items" / "Show comfortable items",
  active while dense) between Reload and New request. It switches the list items only: the
  whole-app density (Settings, Appearance, Density) sets metrics, radii and type size for every
  view and is stored on its own (`Settings::request_density`, `Settings, Appearance, Request list`;
  default Comfortable), so Dense text in a Comfortable app and the other way round are both valid.
  The request details header uses the same text colours and label tints as the list.
- The list's header holds the filter field (`SearchField`, the Filter command's chord as its
  keycap) with a funnel `IconButton` (active while a filter other than the text is set, named
  "Filters: N on") and a sort `IconButton` (a menu with the current choice checked). The funnel's
  `Popover` stays open across the choices of its `Select`s (egui keeps one popup open, so the
  popover holds its own open state and takes back the click that picks an option). A filtered
  list gets a faint "N of M shown" line with Clear filters; an empty result is
  `EmptyState::filtered`.
- While the first list loads, its filter row is there and `placeholder_rows` paints rows laid out
  like the real ones (`RowLayout`, in the density chosen), each line of text a still bar in the
  skeleton's fill, so nothing moves when the list arrives.
- With no list (it did not load, or the host has none of these requests) the controls keep their
  place and one `EmptyState` spans both panes. A failed reload is a warning `Callout` under the
  filter field, over the rows it kept. The details pane asks for a selection only while there are
  rows to select.
- The right-aligned glyphs on a request row's title line come from the list's rollup when there
  is one (texts "Checks passed", "Checks failed", "Checks running"; a neutral state such as a
  skipped pipeline shows nothing), otherwise from the request's remembered details ("All N checks
  passed", "N of M checks failed"…). "Review required" (GitHub only) is `USER_CIRCLE_DASHED` in
  `Tone::Quiet`: a to-do, not a warning. A positive comment count uses the comment field
  colour and a chat icon beside these glyphs in both densities. The tooltip and accessible
  row name say the count in words; they still do when the row is too narrow for the badge.
  The title keeps its minimum space. Zero and unavailable counts have no badge.
- The request conversation ends with a primary Comment action. It stays visibly placed below the
  editor when empty, with a short explanation of why it is disabled.
- Review summaries name each reviewer's state in text as well as showing its icon and colour.
- History hides date, author and SHA columns as space decreases; full metadata remains in
  commit details and row tooltips. Row content is clipped to the table's scroll viewport.
- The table header ends in a Sm icon button with a clock, "Reflog…". The reflog is a Wide dialog:
  a Select for `HEAD` or a branch, then two-line rows, the commit's subject over the selector
  (monospace) and what Git recorded, with the short ID and the age at the right.
- History search stays hidden until Ctrl+F or `/` opens it and focuses the field. The same
  shortcut, Esc or the Close search button hides it and clears the query; the field's own cross,
  the only one in the bar, clears the words. The number of results stands beside the field
  ("2 of 29 commits"). The commit count does not occupy the table header; an in-progress
  operation banner remains visible without search. With no result, one `EmptyState` takes the
  place of the table and the details, and the field keeps its place and the focus.
- The action toolbar is one row of tools in groups parted by a gap instead of a line: Fetch, Pull
  and Push with their arrows, Branch to Pop as names (the spinner stands on the name, so nothing
  moves while one runs), and Terminal, Files and the host as icons at the right end. Everything fits a
  1280 point window. The tab strip and the toolbar are one surface: the only seam is the one over the
  content. The toolbar never scrolls. When the tools are wider than the bar, only the active view keeps its name and the Local
  only badge goes, then the work tools and last the remote ones go down to their icons; the tools that still do not fit move, in
  order, into a More menu (dots-three icon, "More actions") pinned at the right end, each row with the tool's icon, label,
  shortcut and disabled reason. The view switcher stays on the bar and keeps the room its longest name takes, so the tools
  stand still from one view to the next. A tool's count has no arrow: its icon points the way. Document tabs scroll horizontally when needed.
  The commit form scrolls independently above its fixed Commit button. Long status paths truncate with a tooltip. Diff
  controls share a row with the filename when space permits and wrap below it, and hunk actions use named icons in narrow panes.
- When there is no remote, the toolbar says "Local only" as dim status text with an explanatory
  tooltip, rather than styling it as an active control. The sidebar's Remotes section shows a small
  card instead of rows: an `elevated` surface in an `edge` hairline with a cloud-off glyph, "Local
  only", one line on what that means, and two full-width Sm buttons, a Primary Publish… over a
  Secondary Add remote….
- On the welcome screen, the status bar says "No repository open" so it remains informative even
  before the first tab is opened.
- The status bar's right end (the bell, an update) always keeps its room. The branch name takes
  at most 32% of the bar (320 points at most) and the upstream's name 24% (240 points at most);
  a longer name is cut in its middle with "…", with the full name in its tooltip and accessible name.
  An item that does not fit whole in what is left is left out, never cut.
- Welcome is one left-aligned column of 440 points: the mark and the name, then Open, Clone, New
  and Browse my repositories as rows with their keys, then the recent repositories. No
  illustration, cards or keycaps: it is a list of what you can open.
- SSH host trust uses equal outlined choices, with refusal focused when nothing else has focus.
  Host/fingerprint lead; raw SSH text is in Details. Copy and published-fingerprint comparison
  links help users verify the key; parsing never grants trust.
- Request details separate navigation from review actions. The method picker and primary Merge
  action stand in one row, without a box around them; Close is in More. A wider gap parts Approve from the merge pair. The description
  sits on a faint fill without an outline, so its headings are not read as Canopy's. It precedes expanded checks and reviews.
- Git identity uses an explicit primary Save action and a danger Clear action in the same row
  grid as other settings; its description explains the save boundary.
- The view switcher always includes Requests, disabled with an explanation until a GitHub or
  GitLab remote is available.
- The sidebar's About section (what the host says about the repository) is lines of words, not rows
  to pick: a glyph in `text_faint` and wrapped `text_dim` words at body size, the description in
  `text` first, topics as muted badges, and nothing for a field the host leaves out. It never widens
  the sidebar; a callout there has one action.
- A dialog that writes to a host (Create repository) has a form, then a confirmation that repeats
  every choice as a dim name beside its value. The confirmation's button names the act ("Create
  public repository"). While the request is out, the dialog offers no way back; a refusal returns to
  the form as it was, with the host's words over it.
- Sidebar remote actions (Publish and Add remote) use outlined compact buttons; local-only
  status is a non-interactive dim label above them, without a card ground. The toolbar's
  local-only status uses the tools' alignment and density, without a badge capsule or button behaviour. Its explanation is about repository
  remotes, rather than a promise about all application network activity.
- Ignore management uses the shared form dialog, labelled fields/selects and segmented pages
  for Add rule, Ignored files and Why ignored. A preview names the destination and impact before
  Add rule is enabled. Long path lists scroll inside the dialog; the footer stays reachable.
  Stop tracking lives in the file context menu behind a danger confirmation that explains the
  staged removal and keeps the working copy. New repository offers optional starter templates.
- An unborn branch counts as a branch in the sidebar and shows its name with "no commits yet" in
  both the sidebar and status bar.
- Diff hunks: the action buttons are 26 px tall. Stage (success tint) is the one filled button;
  Discard is a ghost like the others, asks first in a danger dialog, and sits apart on the right, under
  the header's buttons at every width. No line runs beside the numbers. A new or deleted file is always
  one column without the empty line-number column (the layout switch shows disabled on Unified,
  its tooltip saying why), and
  its lines keep the full added/removed tint only in the gutter, with a quiet wash over the code.
  A line wider than the pane fades out at the edge, in blame too. A hunk header shows its title and actions
  only; how to pick lines is in the Stage hunk and Unstage hunk tooltips.
- The diff, blame and the resolver share one header (`diff::code_header`): a single row of
  `pane_header_height` at every width, with the file's status letter, name and folder at the left and
  the controls at the right edge, all `control_sm` tall. The name is cut before a control gives way,
  and a folder that would show only its first letters is left out. The diff's counts follow the name
  (a binary or Git LFS file without a line diff has none), then the diff options, the layout switch
  (icons only), Blame and the file's action, which go down to their icons under 520 points. A binary
  file offers its action alone. The first hunk starts at the header's seam.
- A pane narrower than 760 points (`SPLIT_MIN_WIDTH`) shows a diff unified whatever the stored
  layout, which it leaves alone; the switch shows what is on screen, and choosing Side by side
  there applies there (`RepoTab::split_anyway`).
- The versions of a conflict (no line numbers) drop the indentation their lines share. Lines
  wider than the conflict scroll sideways and fade out at its edge. A file both sides deleted
  offers one "Delete it", not one per side.
- A repository that is not trusted leads History, Changes and Requests with the kit warning
  `Banner` "Read-only until you trust this repository" and a Trust… ghost action at its right end
  (`views/state_banner.rs`); it stacks above the operation banner. Settings shows the kit `Callout`
  in the danger tone, "Trust safety is off" with a primary Turn on and a ghost Dismiss, at the top of every page while the
  switch is off. The Trust prompt is a form-width dialog (shield icon, what a repository can do, what
  Don't trust means, the folders it trusts in monospace); turning the switch off is a danger
  confirmation.
- The shared operation banner (merge, rebase, cherry-pick) leads History, Changes and Requests,
  drawn the same way in all three (`views/state_banner.rs`): the kit warning `Banner` with
  Continue and Abort as ghost buttons at its right end. A merge has Abort and, with no
  conflict left, Commit merge, which goes to the message in the composer. The title names the branches ("Merging topic into main"). Once every
  conflict is resolved the banner takes the success tone and says "All conflicts resolved"; an
  operation that never had conflicts keeps the warning tone and says "No conflicts". While the last
  file has every choice made and is not written yet, it says "1 file to save".
  State and conflict count precede Continue; unresolved conflicts or active work disable it.
  Abort is separated and confirmed. The merge composer says Commit merge and starts with
  Git's pending message when no draft exists.
- Changes list headers: "Stage all" and "Unstage all" are small ghost buttons (`Size::Sm`).
  Ctrl-click toggles and Shift-click extends a selection of several unstaged files from the open
  one (`RepoTab::marked`, the kit's `Selection` rules); the Unstaged header then adds "Stage N
  files" to the right of Stage all (which becomes its icon), and that button, a picked row's
  Stage button, Space and the row menu stage all of them. Any plain selection drops the rest.
  Narrow columns show both as icons. The diff header has Stage file for an unstaged file, as it
  has Unstage file for a staged one. With one file open the list header has no button for it;
  with several picked, Stage N files stages the open file too. Discard
  all lives in a ⋯ menu (danger-coloured item, then a confirmation) a gap away from Stage. A zero
  count is neutral, not warning amber, and an empty section is left out while another has content
  (a conflict hides Unstaged and Staged when they are empty).
- The disabled primary button is flat with faint text in every theme (high contrast outlines it), never
  the primary fill. When the commit button is disabled for a reason its label does not give, its
  tooltip and accessible description say so ("Write a subject to commit", "Resolve the conflicts
  to commit").
- After a commit the button is its receipt: a tick and "Committed <ID>" on `success_tint` for
  `OUTCOME_HOLD`. While the commit can be undone it stays 10 seconds with a Secondary "Undo…" beside
  it. A new message, a staged file or Amend takes the button back at once.
- The commit button shows no keys (Ctrl+Enter is in its tooltip) and never cuts its label in a
  narrow column (a small window at a large zoom): it drops the branch, then the file count
  ("Commit 2 files to main", "Commit 2 files", "Commit"); screen readers still hear the whole
  label.
- The commit composer has no heading: it is pinned to the bottom of the column, as tall as
  its fields, Amend last commit and the button measure, `SM` apart, and the lists scroll above it,
  fading out where they go on under it
  (they keep up to 60% of the column, so the composer's fields scroll in a short one). Row actions (stage, unstage, mark resolved) show on the selected row
  and under the pointer on any row. Changes and commit details draw file rows the same way
  (`commit_detail::file_list_row_with`); a conflicted file's action is a labelled ghost
  "Resolve conflicts…".
- What the composer ships: its commit button is one Primary action (`kit::Button`), not the
  design spec's Commit / Commit and push `SplitButton`, and Amend last commit is a plain
  `Checkbox` with no indeterminate state. Both kit components exist; the composer does not use
  them yet.
- A conflict is one hairline block in the flow of the file, with no card of its own. Each
  version (Current, Incoming, and Ancestor when it is shown) has one strip with its name, its
  branch and its Accept button, over its lines, which are as far apart as the diff's. A side that
  comes from a branch has its strip and the branch's pill in the branch's lane colour, so the two
  sides are the two lines of the graph. The sides are next to each other when every line
  fits in half the width, else under each other; a line too long for the whole width scrolls
  sideways. Accept both (a menu with the order) and Edit are Ghost buttons along the bottom.
- A chosen version's button has a check and the versions left out are dimmed. A Result strip
  appears only for text that is not already on screen (both, or an edit). The block the keys act
  on has an accent edge when the file has several.
- "Save as resolved" is the resolver's one Primary; its file row says "Ready to save" in the success
  tone while every conflict has a choice that is not written yet. An accepted version's button says
  so ("Current accepted") and takes the choice back; "Save progress" shows only while some
  conflicts are resolved and others are not.
- Without a GitHub or GitLab remote, Requests offers Publish… (no remote at all) or Add remote…
  (remotes elsewhere) under its empty-state illustration.
- A clean working tree uses one page across the main pane (`CleanPage`, laid out like the kit's
  `EmptyState`), with the clean illustration (the check icon in short panes), branch sync status
  and Publish, Push or Pull as the Primary. Up to date, it offers Fetch as a Ghost button:
  nothing needs doing. A local-only repository offers Publish…. Amend last commit is a quiet secondary link into
  the composer, under "Undo commit…" while the commit just made can be undone; empty file lists and composer fields stay out of this state.

- Short clean panes use the kit’s compact icon instead of the illustration, keeping the sync
  and amend actions reachable. The action has a minimum width (`CTA_MIN_WIDTH`) to keep
  its button width even with a short label. The conflict resolver’s body can shrink below its
  normal scroll minimum rather than painting code across its fixed Save footer. In a
  pane under 360 points tall (`resolve::PINNED_MIN`), and for a whole-file choice, the header, the
  conflicts and the buttons scroll as one page instead. The commit composer does the same when its
  column is too short to pin it. A page draws its buttons itself: a panel nested in a scroll area
  paints and takes clicks past the area's edge.
- Minimum window size is 900×560 desktop units (`app::update_window_minimum`); interface zoom does not increase it. At 200% interface zoom, a 960×600 window gives the layout 480×300 logical points.
- A window under 640 points wide or 400 tall shows one part of Changes at a time, Files, Diff or
  Commit, with the switch History uses there (`changes::one_pane`). Choosing a file opens its diff,
  whose header shares the switch's row (`diff::offer_header`), the Commit shortcut opens the form,
  and Esc goes back to the files. A larger window has every part again, with the same file and draft.
- Below `COMPACT_WIDTH` the view switcher names only the active view; the others keep their icon
  and count. In windows under 600 points tall the history inspector starts at 290 points and the
  commit composer stops at 260, so the lists keep their rows. Prose and its fields (pull request
  details) stop at `MEASURE`, 920 points, and the welcome screen centres its content on tall
  windows. Layouts are checked at 900×560, 960×600, 1440×900 and 2560×1440.

## Components

### Component library

`ui/kit/` holds the components. Each is a builder: `new(..)` with the required inputs, chained
setters (`size`, `icon`, `enabled`, `tooltip`, `disabled_reason`, `shortcut`, `id_salt`,
`full_width`, `min_width`), and `show(ui)`; each also implements `egui::Widget`. Components read
colours, metrics and options themselves and report their AccessKit role and label. Buttons come in
Primary, Secondary, Ghost and Danger at Sm, Md and Lg, plus icon, tool, link and split buttons.
Primary and Danger are tonal (`Palette::tonal`). On dark themes the fill keeps the hue of the
accent or danger colour and up to 75% of its chroma under a nearly white label. Its OKLab
lightness rises from 0.42 at rest to 0.47 on hover and 0.51 on press. Light themes tint white
with 24% of the colour at rest and deepen the tint on hover and press. High contrast keeps a
light tint and adds an outline. Daylight uses burnt orange for warning text and icons.
Every label is semibold and reads at 4.5:1. On a split button the label and arrow each
adjust to the fill of their own half during hover and press. A button's
shortcut is a step quieter than its label and reads at 4.5:1 too. Disabled controls have the flat
`disabled_fill` and stay hoverable for their reason; a disabled icon-only button is a faint bare
icon (`Palette::disabled_icon`, 3:1). Keyboard focus
draws a 2 pt ring 2 pt outside the control (`danger_base` on danger buttons), only after keyboard
use. `tools/screenshot.sh <repo> out.png --overlay gallery [--style deeper] [--density dense]
[--gallery-page N]` renders every component in every state; a page past the end shows the last,
and a strip under the content numbers each page from 1 ("Page 4 of 19" for `--gallery-page 3`).

Rows separate selection from being current: `ListRow::selected` is the selection wash and mark
(the sidebar row last clicked, while History shows its commit), `ListRow::current` the checked-out
branch's accent icon and semibold label, announced as current rather than selected. A selected row
that has keyboard focus also draws the focus ring.
A row's detail (a worktree's branch, a commit's author and date) is cut after its label by default;
`ListRow::whole_detail` cuts the label first instead, leaving the label at least 40% of the row.

Keyboard and screen readers (`kit::a11y`): a list is one Tab stop (`kit::row::Roving`, used by
History's commits, each sidebar section and card grids): Tab lands on the row last visited (else the
selected or checked-out one), the arrows move inside (Left and Right too in a grid), and the next
Tab leaves the list. A click puts focus on the clicked row, so the arrows and Shift+F10 continue
from it. A row's actions stay revealed while one of them has focus; a tree row's chevron
is no Tab stop. Containers are named groups holding their parts in the order shown: a list, a tree,
a menu, a radio group, a segmented control, a tab list, a select's open list, a callout, a dialog.
Unfiltered History uses a focused header when scrolling hides the focused commit, keeping its
identity by SHA across refreshes. Its offscreen menu only copies that commit's SHA or message. Arrow keys
reveal the selection, even at either end of the list.
In a long, unfiltered History pane, the minimap sits in its own gutter. The rows in view are a
translucent band behind the lanes, like a scroll thumb, with no outline (high contrast has one); the
selected commit is an accent bar across it, and every branch or tag tip the same short mark, in the
accent for the checked-out one. A click or drag scrolls without picking a commit or taking a Tab stop. The
miniature graph combines nearby rows to keep painting bounded even for large histories.

Linux's adapter drops two states, so there the name carries them: a disclosure's ", expanded" or
", collapsed", and a disabled control's ", unavailable" (roles it reports as read-only excepted);
a disabled control's reason is its description everywhere. Overlays (the palette, the cheatsheet,
dialogs) are modal: Tab stays inside, and closing gives focus back to what had it. Dragging a split
never takes focus; Tab does.


### Public component types and where they are covered

The builders above are the main contract. These public types complete it; each points to the
section that describes its user-visible behaviour rather than duplicating that behaviour here.

| Type | Covered by |
|---|---|
| `AvatarSize`, `AvatarStack`, `Person` | **Avatar**: row (18/16 points), detail (24), large (30) and card (48) sizes; a person's single initial or picture; overlapping stacks of at most three with a `+N` badge |
| `ButtonKind` | **Component library**: primary, secondary, ghost and danger buttons, their sizes and states |
| `KeyChord` | **Popover and the smaller components** (`Keycap`) and **Component library** (keyboard reporting): one key or chord drawn as a keycap |
| `DiffStat` | **Colour tokens** (diffstat): addition/deletion counts in diff colours and monospace, with an optional five-block proportional bar |
| `UnderlineTabs` | **Document tabs**: tab-list keyboard and selected-state behavior, with an underline and sliding marker rather than repository-tab cards |
| `TextArea`, `CodeArea` | **Text field**: multiline growth and submission, code editing, accessible names and focus treatment |
| `RowKind` | **Component library**: List, File, History, Sidebar, Request and Palette row heights, grounds and label treatments |
| `SectionHeader` | **Component library**: a disclosure row for a sidebar section, with its expanded state and row actions |
| `SplitAxis` | **Layout** and **Component library** (split focus): horizontal or vertical split panes and dragging the seam |
| `HeaderKind` | **Layout**: Table, Detail and File header heights and the pane's top-edge treatment |
| `InsetBox` | **Component library**: an inset surface for grouped content inside a card or pane |
| `ToastCard` | **Toast**: the bounded overlay card, its glyph, title, body, actions and accessible announcement |
| `DialogWidth` | **Dialog**: the modal's width, margins and compact-window behavior |
| `ExitMotion` | **Motion** and **Dialog**: popup and dialog scale/fade exits, and the toast's horizontal slide/fade |
| `FadeEdge` | **Scroll edges** and **Document tabs**: the top, bottom, left or right band that fades clipped content into its ground |
| `Flip` | **Motion**: keyed list rows entering, leaving and sliding to their new positions, landing at once with reduced motion |
| `FocusReturn` | **Component library** (keyboard and screen readers): returning focus when an overlay closes |

`DialogResult`, `EmptyAction`, `TreeNav`, `DocTabsEvent`, `ToastOutput`, `RowCtx`, `KitResponse`,
`ForceState` and `Interact` are implementation results or painting state, not separate user-visible
components, so they intentionally have no section of their own. They describe what a dialog, empty
state, tree row, document tab or toast returned, the rectangles and colours a row paints with, and
the interaction state a component reports.

### Select

Select lists stay inside their containing dialog, settings card or main panel. They open above
the field when that side has more room, limit their width to the host and scroll when the options
cannot fit. The list lines up with its field: it starts at the field's left edge (at its right
edge when it is wider than the field and would not fit to the right), is at least as wide as the
field and grows to its longest row (label, badge, check), never past the host. It has no minimum
width of its own: it used to be at least 200 points wide (at most the field plus 120) and to start
2 points left of the field, which made it stick out past the field's right edge, so a short list
under a narrow field is now exactly as wide as the field. Pointer presses focus the field, so arrows, Home/End, typing and Enter work after
opening with the mouse as well as from the keyboard, and the highlighted option scrolls into
view. A list that ends up under a modal layer (egui keeps each layer's rank between uses, so a
press and release in one frame can leave it there) is raised above it at once.

A select can mark one option with the kit's Recommended badge, and then lists it first; its
accessible description announces the recommendation without repeating the option name. While that
option is the value the closed select says "(Recommended)" after it, quieter than the value, and
speaks it that way too, however the value came about (chosen, written by a button, read from a
file); a fitted select is as wide for it as for its longest label. An unavailable option shows its
note instead. The list reserves room for the
badge and check. A select never trims a label that fits in three rows and 4096 characters (owner decision, 2026-10-13, which replaces the
earlier "truncate the painted label"): the closed control widens to the value it shows, up to the
width its host has, and beyond that wraps it onto more lines and grows taller; the list is as wide
as its longest row, up to the host, and beyond that wraps the long rows, every row as tall as the
tallest so the scroll stays uniform. The accessible name is the full label throughout. A label past three rows or 4096 characters is cut: the closed control and each list row lay out its first 4096 characters and paint at most three rows, the last ending in an ellipsis. A cut label's tooltip replaces the control's own and gives all of it up to 600 characters, else its first 600, an ellipsis and its length ("… (1,000,000 characters)"). A select can also describe an option whose label already says it in words (`described`: the launcher selects' "<name> (Default)" entry has the description "Default").

An option can be unavailable (`unavailable(value, "Not installed")`): its label is dimmed (`disabled_text`) and a neutral badge with the note ends the row where the Recommended badge would; the arrow keys, Home, End and typing pass over it, a click or Enter does nothing, and it is spoken as disabled with the note as its description. It can still be the current value (a saved choice that has gone): the closed control shows the label dimmed with the same badge before the caret, widens to hold it, with its tag, and carries the note as its accessible description. The kit gallery shows both states.

`pin_last()` keeps the last option below the others, past a menu separator, in view however long the list scrolls: Settings → Integrations pins Custom command… under its programs. The keys reach it in order (End lands on it, Up from it scrolls the row above into view).

Settings selects fit their longest option (`fit_to_options`, at least 120 pixels), the same width
open and closed, the launcher selects too (they do not stop at the 280-pixel text-field width, so a
long program name shows whole). Number fields are
120 pixels and the first-branch field 160, so a control is never much wider than what it holds.
Repository selects show the effective value once. Explicit selection pins even the current value;
only the Overridden badge and a reset distinguish a pinned value from an inherited one. Reset
controls name their setting. Context lines and whitespace are one saved diff preset, with one
shared reset that returns both to the app defaults. Help text never types the recommendation
("Recommended: …"); the badge in the list and "(Recommended)" after the selected value are the
only marks, in Settings → Git as well, and a text field holding the recommended value (the first
branch) has "(Recommended)" under it, where its messages go.

### Popover and the smaller components

`Popover` is a small panel anchored to a control (diff options, the commit identity card, the theme
quick-pick): the overlay surface with `card_pad` inside, 6 pt from the anchor and at least as wide.
Clicking the anchor toggles it; a click outside or Esc closes it and gives focus back to the
anchor. One popover is open at a time. The identity card in the commit details is one: the author's name is a
link button, the card holds the email with a copy button, the committer when different, the signature, a profile
or user-search link and the picture settings; signature results get distinct glyphs and spoken
names (verified: green seal, invalid: danger X, unavailable: muted question, untrusted or expired:
warning). The identity card names the result and signer. The same result mark appears beside
the name; unsigned commits have no mark.

The rest of the kit, each with the states `--overlay gallery` shows:

- `Badge` is a small rounded count or status label, neutral unless a `Tone` tints it (in the
  application, the tone of its `Meaning`);
  `CountBadge` shows mono digits capped at `99+`.
- `StatusDot` is a small circle with a ring of the surface behind it; `.pulse()` breathes while
  something runs (still with reduced motion).
- `Progress` is a bar with a label and value text; `Skeleton::rows(n)` stands in for a list that
  loads for the first time (never on refreshes), after `LOADING_DELAY` so a quick load never
  flashes it (at once with reduced motion).
- `EmptyState` is a pane with nothing to show: art (an icon in a compact pane), a title, at most
  two lines of body, a primary action, an optional link and keycap hints, centred a little above
  the middle. Below 160 points of height, the illustration and its icon give way to the
  message and actions. The pane scrolls if they still need more room.
- `SearchField` is a filter input: magnifier, the shortcut's `Keycap` while empty, a clear button
  once filled; Esc clears, then lets go of focus. `Keycap` draws one key.
- `Slider` picks a value along a range by dragging, clicking or the arrow keys.
- `TreeRow` is a `ListRow` with an indent per level and a disclosure chevron (space is kept for it
  on leaves); Left collapses or asks for the parent, Right expands or asks for the first child.
  The sidebar's Branches are a tree of these: folders for the `/` prefixes (branches first, then
  folders, each by name; a folder row has its chevron and no icon (`TreeRow::glyph_chevron` puts
  the chevron in the icon column), the chevron in the accent when the checked-out branch is
  inside, and shows the number of branches in it), leaf rows with the last segment of the name
  (shown whole on hover when cut), a merge icon (merged), merging arrows (squash-merged) or a
  crossed-out cloud (upstream gone) for a merged branch, with the deciding check in its tooltip,
  and the ahead and behind counts as mono text. Screen readers hear the whole name, "current
  branch" and the marker. Each level is one `tree_indent` (14).
- Only the sidebar's branch rows add a drag gesture to `TreeRow`; clicks, double clicks
  and keyboard selection still work. A valid target gets the focus-colour outline and the
  text by the pointer explains the drop. Invalid targets do not get an outline. Escape
  cancels the drag. Releasing over a valid target opens a confirmation; it never changes
  the repository by itself. The branch menu and Merge dialog are the keyboard alternatives.

Dialog titles use a single glyph beside the heading. The glyph takes the warning or danger
colour when the decision warrants it. Menu dividers stop at the row inset. A tab strip
above a reading progress bar keeps the active underline and omits its baseline.
In Appearance the selected theme has a check beside its name, clear of the preview.
The theme grid balances the rows when four cards will not fit side by side.

### Text field

`kit::field` draws every text input (single-line, search, secret, numeric and the commit composer).
A wash of the theme's text colour lifts a dark surface or shades a light one. Hover increases
the wash as far as the text contrast permits. The placeholder keeps at least 4.5:1 on every
surface. Only high contrast outlines an editable field at rest (4.5:1) and uses a white plate
on light surfaces. These checks cover each theme, style and contrast setting. The look is
cached per palette, so custom and high contrast themes get their own colours. The commit
message is two separate fields named as git names the parts, "Subject" and "Body"; the subject's
character count shows once something is typed, and the commit button says what is missing. Focus
shows a ring for keyboard and pointer alike; the borderless search of the palette and the
cheatsheet, which has no box, turns the 2 pt line under it to the focus colour. An error is message text with an icon under the field,
announced as invalid with the message as its description, and never shows before the user typed.
The small buttons inside a field (clear, reveal, stepper) keep their look but take a 24-point hit
area (`IconButton::min_target`), and Tab reaches the clear button. A value wider than its field shows
whole in a tooltip at the Helpful level (up to 600 characters), never for a secret.

### Ref pill

A tag (5-point corners, height 19, horizontal padding 7) with a Small Medium label and a leading
icon, in its commit's lane colour (`Palette::pill`): 17% of it over the pane on a dark theme, 13% on a
light one, under a label and glyph in the lane colour, moved a quarter of the way to the text colour
and then as far as 4.5:1 needs (`Palette::ink`). The checked-out branch has a full ground (`OKLab`
lightness 0.5; 26% on a light theme) and a white label where white reads. The kind shows only in the glyph (branch, dot for the checked-out branch, cloud
for a remote branch, tag, archive for a stash); the checked-out branch's label is semibold.
When a local branch and its upstream point to the same commit they merge into one pill showing
both icons. Pills that do not fit collapse to a `+N` badge with a tooltip.

### Swatches

`kit::choice::Swatches` is a choice between colours: a row of 22-point circles, 8 pt apart, each
with a hairline edge so a colour close to the ground keeps a shape. The chosen one shrinks a little
and is ringed in `text`; hover rings the others in `text-dim`. It takes (value, colour, name)
options, and a value none of them holds (set by a slider beside it) rings none. Like a segmented
control it is a radio group for assistive technology: each swatch is a radio button named by its
colour name, which is also its tooltip. Only the chosen swatch is a Tab stop and Left and Right
move the choice; the focus ring sits 1.5 pt outside the circle. Settings uses it for the custom
theme's Accent and Tint.

### Segmented control

`kit::choice::Segmented` (text, icons with tooltips, or both) for a choice
between a few exclusive options: settings choices, the merge dialog's merge or rebase, the clone
source and protocol, the request state filter and the diff layout. A `track` a step off its
ground (none for places, `Segmented::bare`: the view switcher); the chosen segment is the `thumb` fill (white with a soft shadow on light themes) with `text`,
the others `text-dim` brightening on hover. Each segment is a radio button inside the control's
radio group for assistive technology and shows the focus ring. A segment with a count badge can
keep room for a two-digit count (`Segmented::badge_room`), so the view switcher and the toolbar
beside it do not move as the count comes and goes.

### Switch and checkbox

On/off settings use `kit::toggle::Switch`: a 40×24 track, `bg` with a `control-border` outline when off
and the `button` colour when on, with an 18-point thumb that slides (`FAST`). Checkboxes in forms
use `kit::toggle::Checkbox`: an 18-point square, radius 4, filled with `button` and an `on-button` tick
when checked. Both carry their name for assistive technology and show the focus ring.

### Scroll edges

Bodies that scroll inside a card (the command palette, the cheatsheet, dialog bodies) are
`kit::overlay::scroll_body`: they fade their top and bottom 12 points into the card's ground, at 85%
strength, where more content lies beyond, so a cut row reads as "more" (`kit::paint::scroll_fade`);
their scrollbar stands 2 points in from the card's edge; and once they overflow, 8 points of room
follow the last line so it scrolls clear of the edge. The ground is `kit::overlay::ground`, the fill
the layer really has (the translucent overlay over glass, else the opaque overlay), so the fades and
row washes match the card in both. When more entries follow than fit, the palette's list ends half
way into one (a group heading stays whole), so the fade has a cut entry to fade.
A scrollbar's handle is never shorter than 32 points, so a long document's stays easy to see and
grab. Scroll bars are a 4-point handle in the text colour: floating ones appear at 45% while the
area is hovered; code, diff and detail boxes and the pull and merge request list (`theme::solid_scroll`)
keep theirs visible at 45%, with its own 8-point lane beside the content (the request list's rows end
14 points short of it and its last row scrolls clear of the bottom edge), and every handle goes to 75% while hovered or dragged.
The commit composer's fields use the solid bars too, never egui's full-colour slab.

Two edges fade further, at full strength, because what they cut is larger than a list row: a
Settings page fades into its card over 28 points (`XL + XS`, a line of row text) where more of the
page lies beyond, so the line the card's edge cuts through never reads half drawn; and the action
bar, which scrolls sideways with no scroll bar, fades tools hidden past an edge over 48 points
(`XXL + LG`, about a tool), opaque at the edge, so a cut tool dissolves instead of reading as a
clipped word ("Mer").

### Banner and callout

`kit::surface::Banner` is the one repository-state notice at the top of a view (a merge, rebase or
cherry-pick in progress): a neutral `elevated` strip with the ordinary seam and the tone in its icon only (a wash of
amber as wide as the window is brown on a dark ground and beige on a light one, and a coloured line
on one side of a strip matches no line around it; high contrast tones the seam too), title and body
left, and up to two `Sm` ghost actions right. Each action is a `NoticeAction`: a label, an optional
glyph and its tone (Abort's `danger` circle), and, when unavailable, disabled with the reason on
hover ("Resolve the 2 conflicts first"), so History, Changes and Requests share one layout.
`Callout` is the inline note, as wide as its room, in the same manner: a neutral box, red
(`Palette::danger_ground`) in the danger tone, with the tone in its icon (high contrast outlines it in the tone), icon, optional title, wrapped text and up
to two actions under it, their labels in line with the text (`Callout::show_actions` reports a click). Screen readers
hear it as a group named for its tone (Note, Success, Warning, Error) holding the title, text and
actions once each; the icon is painted, never spoken. `Card::compact`
gives picture-led cards (the settings theme cards) `SM` padding instead of `card_pad`.

### Bisect in History

During a checkout bisect, the banner identifies the checked-out commit. History marks
the commits Git has already classified. In the [dark example](screenshots/bisect.png)
and [light example](screenshots/bisect-light.png), the selected row is the commit to
test. **Bad** marks the upper bound and **Good** marks the lower bound. The buttons
below the banner apply to the checkout even if you select another row.

When Git finds the first bad commit, the banner names that commit and the test buttons
disappear. The checkout can still be on a different commit.

### Document tabs

`kit::tabs::DocTabs` are the repository tabs in the title bar (spec 4.8): 30 / 24 points tall, at
least 100 wide, padding 10 left and 6 right, 7 between icon, name, counts and close. The active
tab is the `tab` fill (white with a soft shadow on light themes, and `Elevation::Tab` in Deeper); the others
are transparent until hovered (`hover`, label to `text`). A folder icon (a spinner while the
repository works), the name, ahead/behind `↑n ↓n` in mono `accent`, and a close button on hover
and on the active tab; a middle click closes too.

Width follows the name, in three steps as the tabs outgrow the strip:

1. Room: every tab is as wide as its whole name, counts and close button need. Nothing is
   ellipsised and no tooltip repeats a name that is fully visible.
2. Squeeze: the longest names give up width first, all down to one shared width (shorter names and
   the active tab untouched; the active tab keeps at most 60 % of the strip), no tab below 120
   points. A shortened name ends in "…" and its tooltip carries it whole. A tooltip shows only when
   it adds something: the whole name of a shortened tab, the path and switching shortcut, or the
   running job.
3. Scroll: when 120 points each is still too much, scrolling makes the room, so the names are whole
   again (a very long one stops at 280). The strip then carries its controls, only while it
   overflows, left to right: a scroll button (`CARET_LEFT`, "Scroll tabs left"), the tabs, a scroll
   button ("Scroll tabs right") and "All repositories" (`CARET_DOWN`), a menu of every open tab with
   its icon, the active one checked and a scrolling body when the list is long (the same menu
   surface as every other). The scroll buttons are small icon buttons (`Size::Sm`), disabled at the
   ends (dimmed, out of the focus order), and move the tabs 70 % of the strip with the standard
   scroll glide (a jump with reduced motion). The wheel scrolls the strip too, vertical notches
   included. The edge that hides tabs fades 16 points into the deck.

The active tab scrolls into view, past the fade, whenever it changes (switching by click, keys or
the list), tabs open or close, or the strip is resized; a tab that takes keyboard focus does too.
Widths glide over `FAST_OUT` when the squeeze changes. A closed tab collapses to nothing over
`TAB_CLOSE` while its neighbours slide in. AccessKit: a `TabList` named "Repositories", a `Tab` per
tab with its selected state, the close button named "Close <name>", and the controls named as
above.

`UnderlineTabs` is the separate in-pane choice: text labels over a seam, with a 2 pt indicator
that slides to the selected tab. Left and Right move between tabs, and Home and End choose the
first and last. It uses no title-bar cards; `.closable(true)` can add a close button to each tab,
and a middle click closes a tab too.

### Illustrations

Drawn in code in the theme's colours (`nectura-ui/src/art.rs`, `docs/art-prompts.md`): the logo mark and
four empty-state spots (the kit also has a welcome canopy, which Canopy no longer shows). Each grows in once when it appears and then stays
still; reduce motion shows it finished. Midnight and Daylight show them as drawn over a plain
ground (`ArtMotif::Plain`); Observatory joins them into constellations (`Constellation`) and high
contrast draws bold line art without glows (`Signal`).

### Context menu

A secondary click opens a context menu at the pointer; Shift+F10 opens the focused row's below it
with its first available item focused (`kit::menu::context`); a menu opened with the pointer holds
that focus unseen, so only the hovered item is lit. In an open menu Up, Down, Home and
End move between the items and wrap, nothing behind it moves, and Escape gives focus back to the
row (the Menu key is not reported by the windowing layer). Screen readers hear a menu of its items.
An opened submenu item uses the same neutral surface as a hovered menu item.
Reset choices put the mode name in semibold type above a dim description, with destructive
Hard reset marked in danger colour and confirmed before it runs.

### Avatar

A circle, 18/16 points in rows and lists, 24 in details, 30 in the large size and 48 on the
author card, on the neutral `badge` ground: a colour nobody chose says nothing about a person, and a
column of coloured discs drew the eye to the least important part of a row. It always shows one initial; account pictures fill the same
circle, with initials while unavailable or downloads are disabled. History and commit details share a twelve-hour local cache; a failed refresh retains
the last picture, and an author without a picture keeps initials (never a generated pattern).

### Toast

Overlay cards (glass with Translucent surfaces on) share a bottom-right stack, at most 408 points
wide and 30% of the height above the status bar tall (`STACK_SHARE`; one card always shows).
Notices with something to do lead the stack, then the newest; those that do not fit become one row
each under it, with their glyph and title, that opens the notification center (one "2 more" button,
with the danger glyph while a failure is among them, where a row each would pass the 30%). A view's row
of actions at the bottom of the window (the resolver's Save as resolved) stays clear: the stack rises `LG` above it while it shows
(`ui::toast::keep_clear`). Every card has one layout in every theme, padded `toast_pad` (tighter in
Dense) and shaped like the other floating layers of the style: the kind's glyph (`icon_toast`,
centred on the title's line), a semibold title that truncates, the body in `text_dim` at
`meta_size` with 1.45 leading 4 points below it (a blank line in a body starts a paragraph, set 8
points from the one before, so a notice that lists several things reads as a list), and, only
when the notification asks for a decision, a row of two buttons 10 points lower. A card has no close button: it goes on a click
(when it asks for nothing), on its buttons or on its timer. A finished operation says what happened in words (the commit's subject and id, the refs created,
updated or removed, what a pull did to the branch); git's own text is kept for failures. Known
failures lead with a plain explanation (a missing identity offers Open Git settings / Later), any
other error shows git's message under its title from its reason on, with the lines that continue
it (the files a refusal names after its colon), and git's output is in the notification
center (its tooltip, up to 1,200 characters, and Copy, all of it). A card and a center row show
at most 4 lines, counted as drawn after wrapping, and 280 characters of a body (`BODY_LINES`,
`BODY_CHARS`), with "…" where a sentence is cut; Canopy's own explanation of an error and what a
decision is about are never cut. Screen readers hear an error as an alert with its
message. A stop that waits on the user (a conflict to resolve) is not a failure: its card takes
the `warning` tone and `WARNING` glyph instead of `danger` and `WARNING_CIRCLE`, lasts as long as
an error, and is announced politely.

A decision (`ui::toast::Offer`) is labelled for what it does, with a tonal Primary Sm button and a
Ghost Sm one beside it: a rejected push offers Pull / Not now for its repository, a force push
Git stopped as stale Fetch / Not now, the hosting API refusing the GitHub or GitLab CLI's sign-in
Open Accounts / Not now (git's own refused sign-in offers nothing: Settings does not hold git's
credentials), git's missing identity Open Git settings / Later, a new build Review update / Later, an installed one Restart now / Later. An operation that can be undone offers Undo… / Dismiss; nothing
waits on it, so its card stays 10 seconds, does not count on the bell, and loses its buttons once the
operation can no longer be undone. Taking it closes the card and removes it from the center;
declining only closes the card, and the center offers it until it is taken or cleared.

A card lasts as long as its words take to read: two seconds to notice it plus a quarter second a
word, within 5 to 10 seconds for information and success and 8 to 15 for an error or a stop that
waits on the user; a decision
stays 15 seconds, then waits in the center and counts on the bell. Design systems settle on these
ranges (Atlassian flags 5 to 15 s, Canva 5 s up to 10, SAP Fiori 4 to 10), and as WCAG 2.2.1 asks,
the timers run only while the pointer is off the stack, no card button has keyboard focus and the
window has focus. A folded card's timer waits until it has been on screen. The stack retains five
notices; a sixth pushes out the oldest routine one, then the oldest error, and a pending decision
last; one pushed out before it was seen counts on the bell. A card enters from the right and leaves to the
right as it fades, and the cards above one that left slide into its place (`TOAST_SHIFT`, instant
with reduced motion).

Each notification has a topic (`ui::toast::Topic`: Errors, Needs your attention, Updates,
Finished operations, Confirmations); Settings → Notifications chooses which show as
cards, and by default only the first three do. Every notification, card or not, goes to the
notification center: the bell at the right end of the status bar (`BELL`, `BELL_SLASH` while
cards are off) opens a 360-point popover listing the last 100, newest first. Each row is laid out
like its card (the same glyph, title, body and gaps), with its dismiss button at the right of the
wrapping title. The time sits beside short titles when the row has no repository. Otherwise
it sits below the title with the source. Hover for the exact time. Each row shows
up to four lines of text (all of it in the tooltip), and buttons
only for what can be done: a decision's own two as Xs (tonal Primary and Ghost), and Copy (Ghost)
on a failure, whose output is worth keeping; their labels line up with the text. Rows part by
`SM` space and a hairline at 8% of the text colour over the surface, the same in every theme. A
header holds a Ghost Clear all and the settings gear. The list keeps its scroll bar's own room
(`solid_scroll`) beside the rows, so it never covers a dismiss button, and fades a row cut by
its edge. The same notice again straight after itself from one repository is one row, with its
count (`5×`) after the title and the latest time. Notifications of a counting topic (errors,
attention, updates) that showed no card, and decisions whose card ran out, raise a strong count
badge on the bell, solid `danger_solid` with `on_danger` text when an unread one is an error, else
`accent`, kept inside the status bar. Read state is saved per entry, preserving unread counts and
error severity across restarts; legacy entries without a read-state field load as read. Opening the center clears it,
and while it is open new notifications go to its list instead of a card.

### Command palette

Placed near the top of the window, up to 620 points wide, `radius-lg`, overlay elevation. Its
height stays inside the viewport. A search field at the top, then scrollable results: icon, command name with matched characters in `accent`, and
the shortcut right-aligned in `text-faint`. Up/Down move, Enter runs, Esc closes. It is a modal
dialog named "Command palette" (the cheatsheet: "Keyboard shortcuts"): Tab stays in its search,
the results are a list box whose highlighted entry the search reports as active, and closing gives
focus back to what had it. Branch names
appear as "Checkout <branch>" entries. Under Appearance, besides the themes, it sets Style,
Density, Translucent surfaces (On only where it can work) and Motion, as Settings does.

Field placeholders end in an ellipsis when they ask the user to act (for example, "Search
shortcuts…"); example values and field names do not.

The toolbar stays visible for frequent repository actions and status; the palette is the faster
keyboard path and the home for less frequent actions. Neither hides essential actions available
through the other. At narrow widths, compact toolbar controls preserve room for repository data
while their labels and shortcuts remain discoverable in tooltips and the palette.

### Dialog

A dialog that follows another keeps the scrim up and only the cards cross over; each is painted
centred and at its own width from its first frame.

Overlay card, `radius-lg`, `xl` padding, 460 points wide by default, centred and no taller than
fits between the tab strip and the status bar (`kit::overlay::modal_room`, which the settings
screen may take too). Title, body (a `scroll_body` when it overflows), then right-aligned `Md`
buttons as in the approved preview: secondary (outlined) then primary (the tonal accent button,
the same widget everywhere, with a focus ring). Tab reaches the footer's buttons in reading order,
left to right; a choice between two equal answers (crash reports) is two Secondary buttons with no
Enter default and no initial focus. Destructive confirmations use a
tonal `danger` button (`kit::Button::danger`, its label in `danger` lifted to 4.5:1) whose
label names the action ("Delete branch", "Discard 3 files"), never
"OK"; Cancel has the initial focus, so Enter does not confirm a destructive dialog unless the button
has focus. The button with the initial focus shows its focus ring when the dialog opens, so it is
clear what Enter presses. A choice that is riskier than the main one (trusting a whole folder) is a quiet link in
`warning` with a line saying what it covers, never a second full-width button. Informational
destinations (About: What's new, Releases, the legal texts) are text links in `accent`, with one
primary button for the real action.

The legal reader (`views/dialogs/reader.rs`) opens each document at the top every time it opens,
the first-start consent included; while it stays open, each document keeps its place as you
switch between the Terms and the Privacy Policy.

The merge dialog explains every merge mode beside its radio choice so they can be compared before
selection. The sentence below the choices still names the exact branches affected by the selected
mode.

Action dialogs lead with the effect on the repository and the choice Canopy will pass to Git.
They do not append a universal command preview: an action may run several Git commands, its
arguments can depend on repository state at execution time, and a guessed preview would imply a
guarantee it cannot keep. A future optional command disclosure must use the same redacted argv
that the operation actually executes. Differences from the user's Git configuration are shown
with the setting, value and source, as the Git settings work (GitHub issue #42) requires.

The partial-clone trust dialog lists external Git folders needed by a linked worktree. Its
confirmation says "Trust these folders" and includes the displayed directories; the parent-folder
choice retains those directories when they are outside the parent. The status bar's Downloads off
chip explains visible refusals and disappears when their commit details are hidden.

Diff metadata below the header identifies symbolic-link target paths and mode changes alongside
content changes, using the theme's metadata size and subdued text colour.

### Reorderable list

The commit editor's plan is the one list whose rows move. A row is a read-only `ListRow` with its
controls at the right: the message pencil, the action's Select and the two move buttons. Its text is
the handle: the pointer turns into a hand over it, and while a row is dragged a 2-point `accent` line
shows where it lands. The list scrolls when the pointer rests at its edge. The list is one Tab stop
(`Roving`); the row with the focus ring is the one the keys act on, and the ring goes with a row that
moves. A row is announced with its action first ("Pick 1a2b3c4 Fix typo").

### Git LFS

Four pieces, all from theme tokens and text, never colour alone:

- **LFS tag.** On a file row (`views/commit_detail.rs`, `paint_lfs_tag`), left of the line counts: the
  letters `LFS` in the monospace `sha_size`, `text_dim`, in a 1 point `text_faint` outline with
  `radius-sm`. Screen readers hear "stored with Git LFS" after the path.
- **Not downloaded.** The same cloud-slash glyph in `warning` the partial-clone rows use, after the
  tag; the tooltip says the file holds only its pointer, and the row's spoken name ends "not
  downloaded".
- **Diff card** (`views/diff.rs`, `lfs_card`), above the hunks when the content is compared: a title
  line with the drive glyph, then one line each for Before and After: label in `text_faint`, size
  in `text`, the object id as `sha256:` and twelve digits in monospace (the whole id in its
  tooltip), and "Not downloaded" in `warning` for a pointer whose object is missing. A line of
  `text_dim` says why the content is not compared (not downloaded, binary, too large), a secondary
  small Download LFS files button follows a pointer-only side, and a checkbox shows the pointer
  text in monospace.
- **Status bar chip.** A `Warning` chip, "N LFS files not downloaded · Download", while objects are
  missing and nothing else runs; with `git-lfs` missing a click opens the dialog, which says what to
  install.

The Git LFS dialog (`views/dialogs/lfs.rs`) is a Reading-width dialog with a segmented control
(Files, Tracked patterns, Locks), lists of at most 240 points before they scroll, and a Close
button only: each row's action is its own small button, and a force unlock opens the standard danger
confirmation naming the file and the lock's owner. Without `git-lfs`, the Files tab still lists
objects that are not downloaded. Tracked patterns and Locks explain why they cannot load, and
Refresh is disabled and explains how to install Git LFS.

### Git identity

Settings → Git starts with a "Your name and email" group built from the ordinary settings
rows: Name and Email, each with a text field and a note mark saying where Git takes the value from
("From your global Git config (~/.gitconfig)."); a Committer row only when the committer
differs; a "Save to" choice between this repository and all repositories (only with a repository
open); Save identity, which stays disabled until both fields have text; and Clear…, which asks first
in a `danger` confirmation. A `warning` line with the warning icon sits above the rows when Git
cannot use the identity, guessed part of it, or it looks like a placeholder. Fields offer only
values someone chose, never Git's guess.

The Changes view repeats that line (`warning`, small size) with an "Edit identity" button above the
commit button, in a footer anchored to the bottom of the commit area: the fields scroll and the
commit button always stays visible, however the warning wraps. The button's tooltip explains the
warning. The first-launch dialog ("Set your Git identity", name and email, "Save globally", Cancel)
is an ordinary dialog opened once after the consent dialogs. History's column header says "Author"; it shows what each commit recorded, independently of current settings.

### Graph node and edges

- Lane spacing 16px, node radius 4.5px, edge width 2px, all in the lane colour.
- Edges within a lane are straight vertical lines; lane changes are cubic Bezier curves spanning
  one row, with control points at half the row height so curves leave and enter vertically.
- Regular commits are filled circles with a 1.5px ring in the background colour to separate them
  from crossing edges.
- Merge commits (two or more parents) are hollow: background-filled with a 2px ring in the lane
  colour.
- The `HEAD` commit has an additional soft glow ring (`accent` at 35%, radius +4px).
- Filtering shows matching commits without graph lanes; clearing the filter restores the graph.

### Repository settings navigation

Settings groups repository pages under a left-aligned **This repository** label only while a repository is open.
Overview identifies the current repository. Remotes and hosting, Pull, push and commit,
Diffs and Git configuration keep the remaining controls in their own pages. Editable settings can still be
changed directly in search results.
The arrow beside a repository result opens its page and scrolls to that setting.

### Git configuration editing

The Git page edits the main global Git file; This repository → Git configuration edits the common local Git file.
Rows use the existing Select/TextField and row layout, with where a value is set in a note mark,
named by scope and path ("your global Git config (~/.gitconfig)"), or by path alone for an
included file. A row's select reads "Value (Recommended)" while the value is the recommended one,
set or unset (an unset row shows the recommendation), and the bare value otherwise; where Canopy
leaves the choice to Git it shows the value Git uses. Enumerated values have one option each; unsupported configured values
remain visible as text. Recommendations are badges, never a reason to lock a control. A global
value is changed, never cleared; a repository's own value has the reset button, which removes the
override and leaves includes and higher-priority scopes intact. The
first-branch field requires Save and validates before writing; it is on the Git page only, because
Git reads `init.defaultBranch` to create a repository, never from one that exists. Writes temporarily disable the
editor, then reread facts and show success or Git's error. Use recommended confirms its global
scope and preserves signing, hooks, identity and line endings.

### Settings and native selection

Settings stay within the viewport with an independently scrolling content area. A section menu
replaces the left navigation below 720 points. Below 620 points of content width, each setting's
label and help sit above its controls. Shortcut descriptions and keycaps stack when they cannot
fit together. Zoom shows a percentage preview while dragging and applies
on release, so the control stays under the pointer; typing a percentage applies on Enter or
when the field loses focus. A row's label column takes the room its control and reset button leave,
at least half the row and at most 640 points; controls of every row line up on the right.

Every row has help of one plain sentence that fits on one line at the usual window size (a test
renders every page and fails on a wrapped one), and names settings by their labels, never by git
keys or flags. A longer explanation sits in a help mark (`HelpMark`, a faint "?" at `icon_md`
right after the title, `XS` apart) whose tooltip shows on hover and on keyboard focus at every
Tooltips level; screen readers hear it as the mark's description. A remark about the row's current
state (where git sets the value, why profile pictures are missing, a signing problem) is a second
mark beside it, `HelpMark::notice`: an info glyph in `text_faint`, or a warning glyph in `warning`
for a problem, announced as "Note on …" or "Warning on …". Beside a help mark the info remark is
set apart (`HelpMark::apart`): drawn in `accent`, a further `XS` from the "?", so the two never look
alike; it never adds a line under the help, and
an action it suggests is a ghost button among the row's controls. Settings → Keyboard shows one key column of the cheatsheet's
keycaps with the descriptions on a shared edge. A selected theme card has an accent ring and
a tick; hover is a neutral hairline. Cards fill the row in whole columns and reflow with the
width, using a 180-point minimum so the theme name and Recommended/Dark/Light caption stay apart. Text-field placeholders are italic and faint, and fields in a section share one width.
Long paths in settings are cut in the middle with the whole path in a tooltip.

Browse opens the native folder chooser on a background thread. The requesting button displays
“Choosing…” while it is open; the app keeps processing events. A closed requesting field discards
late results. Cancellation leaves the field unchanged, and a failed chooser allows retry. Clone destination
validation runs in the clone worker; an existing folder is refused before Git runs. The Clone form
keeps its values on failure, disables edits while running, and offers Continue in background.
Constrained commit metadata and diff scrollers can shrink below their toolkit default height.
Dialog bodies scroll within the viewport with a visible scrollbar, keeping the frame on screen
at maximum zoom and minimum desktop size. Legal and consent choices stay outside their scrolling
bodies; short windows pin them at the bottom. Tooltips from underlying content disappear when
a blocking overlay opens.

Update progress and completion dialogs keep their action buttons in a content-height horizontal row, immediately below the status text, rather than expanding to fill the viewport.

Narrow Settings controls occupy a content-height row below their help. A notification's choice
buttons also use a bounded row so successive frames cannot grow the card beyond the viewport.

### Screen readers

What AccessKit reports is part of each component, checked by tests that read a frame's nodes.
A control is named by what it does, once: a card or row names itself and hides the text drawn
inside it (the welcome screen's rows give their keys as the keyboard shortcut). Icon glyphs are never spoken (`commit_detail::without_icons` strips the
private-use characters and hides a label that is only a glyph); counts read as words ("2 ahead,
1 behind origin/main"). A disabled button adds ", unavailable" to its name and its reason as the
description (`commit_detail::say_unavailable`), because the Linux AT-SPI adapter reports every
button as enabled. Diff lines read as "Added line 12: …", "Removed line 4: …" or "Line 7: …"
(pickable ones as selectable, with their picked state), hunk headers as "Hunk 2: @@ … @@", and
the resolver's code blocks by name (Current version, Incoming version, Ancestor, Result,
Unchanged lines 4 to 9) with their first 100 lines as the value. The window is named
"<repository> — Canopy". Keyboard focus is never out of sight: a Settings page scrolls to the
control Tab moves onto.
