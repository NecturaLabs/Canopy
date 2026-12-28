//! Pointer interaction and bounded graph summary for History's separate scroll overview.

use std::path::Path;
use std::sync::{Arc, Weak};

use canopy_core::{Oid, RefKind, RepoSnapshot};

use egui::{
    Context, Id, PointerButton, Rect, Sense, Stroke, StrokeKind, SurrenderFocusOn, Ui, pos2,
};

use crate::ui::theme::Palette;

const GUTTER_WIDTH: f32 = 32.0;
const GUTTER_GAP: f32 = 8.0;
const THUMB_MIN_HEIGHT: f32 = 12.0;
/// The selected commit's mark, how far it sits from the track's left edge, and the least its
/// centre keeps from the viewport's top and bottom edges: it stands clear of the outline.
const SELECTED_MARK: egui::Vec2 = egui::vec2(4.0, 2.0);
const SELECTED_MARK_X: f32 = 4.0;
const SELECTED_MARK_CLEAR: f32 = 4.5;

pub(super) fn gutter_id(repository: &Path) -> Id {
    Id::new(("history-minimap", repository))
}

pub(super) fn track(pane: Rect, body_top: f32, view_h: f32, loaded_h: f32) -> Option<Rect> {
    (pane.width() >= 560.0 && loaded_h > 3.0 * view_h).then(|| {
        Rect::from_min_max(
            pos2(pane.right() - GUTTER_WIDTH, body_top),
            pos2(pane.right(), pane.bottom()),
        )
    })
}

pub(super) fn list_right(track: Rect) -> f32 {
    track.left() - GUTTER_GAP
}

#[derive(Clone, Copy)]
struct Drag {
    pointer_y: f32,
    scroll_offset: f32,
    scale: f32,
}

#[derive(Clone, Copy)]
pub(super) struct Viewport {
    track: Rect,
    max_scroll: f32,
    thumb_h: f32,
}

#[derive(Clone, Copy)]
pub(super) struct GraphSource<'a> {
    pub(super) snapshot: &'a Arc<RepoSnapshot>,
    pub(super) generation: u64,
    pub(super) selected: Option<Oid>,
}

impl Viewport {
    pub(super) fn new(track: Rect, view_h: f32, loaded_h: f32) -> Self {
        let h = track.height();
        Self {
            track,
            max_scroll: loaded_h - view_h,
            thumb_h: (h * view_h / loaded_h).clamp(THUMB_MIN_HEIGHT.min(h), h),
        }
    }

    fn travel(self) -> f32 {
        self.track.height() - self.thumb_h
    }

    fn thumb(self, offset: f32) -> Rect {
        let top =
            self.track.top() + self.travel() * offset.clamp(0.0, self.max_scroll) / self.max_scroll;
        self.track.with_min_y(top).with_max_y(top + self.thumb_h)
    }

    /// Where the mark for a commit at `y` goes: clear of the outline, on the side of it the
    /// commit is on, or inside where the track leaves no room outside.
    fn mark_y(self, y: f32, offset: f32) -> f32 {
        let thumb = self.thumb(offset);
        let half = SELECTED_MARK.y / 2.0;
        let (above, below) = (thumb.top() - half - 1.0, thumb.bottom() + half + 1.0);
        if y < thumb.top() && above >= self.track.top() + half {
            y.clamp(self.track.top() + half, above)
        } else if y > thumb.bottom() && below <= self.track.bottom() - half {
            y.clamp(below, self.track.bottom() - half)
        } else {
            y.clamp(
                thumb.top() + SELECTED_MARK_CLEAR,
                thumb.bottom() - SELECTED_MARK_CLEAR,
            )
        }
    }

    fn start(self, pos: egui::Pos2, offset: f32) -> Drag {
        let scale = self.max_scroll / self.travel().max(1.0);
        let scroll_offset = if self.thumb(offset).contains(pos) {
            offset.clamp(0.0, self.max_scroll)
        } else {
            ((pos.y - self.track.top() - self.thumb_h * 0.5) * scale).clamp(0.0, self.max_scroll)
        };
        Drag {
            pointer_y: pos.y,
            scroll_offset,
            scale,
        }
    }

    pub(super) fn scroll(self, ui: &Ui, id: Id, offset: f32) -> Option<f32> {
        let response = ui.interact(self.track, id, Sense::CLICK | Sense::DRAG);
        let primary = PointerButton::Primary;
        let held = response.is_pointer_button_down_on()
            && ui.input(|input| input.pointer.primary_down())
            && !ui.input(|input| input.key_pressed(egui::Key::Escape));
        let finished = response.clicked_by(primary) || response.drag_stopped_by(primary);
        let capture_id = id.with("capture");
        let captured = ui.data(|data| data.get_temp::<Drag>(capture_id));
        let drag = (held || finished)
            .then(|| response.interact_pointer_pos())
            .flatten()
            .and_then(|pos| {
                let drag = captured
                    .or_else(|| self.track.contains(pos).then(|| self.start(pos, offset)))?;
                Some((drag, pos.y))
            });
        if let Some((drag, _)) = drag.filter(|_| held) {
            ui.data_mut(|data| data.insert_temp(capture_id, drag));
        } else {
            ui.data_mut(|data| data.remove::<Drag>(capture_id));
        }
        if let Some((drag, y)) = drag {
            let to = (y - drag.pointer_y).mul_add(drag.scale, drag.scroll_offset);
            return Some(to.clamp(0.0, self.max_scroll));
        }
        // The wheel scrolls the list from here as it does over the rows.
        let wheel = ui.input(|input| input.smooth_scroll_delta().y);
        (response.hovered() && wheel != 0.0).then(|| (offset - wheel).clamp(0.0, self.max_scroll))
    }

    pub(super) fn paint(
        self,
        ui: &Ui,
        gutter: Id,
        offset: f32,
        source: GraphSource<'_>,
        p: &Palette,
    ) {
        let GraphSource {
            snapshot,
            generation,
            selected,
        } = source;
        let (overview, selected_row) =
            current_overview(ui.ctx(), gutter, snapshot, generation, selected);
        let painter = ui
            .painter()
            .with_clip_rect(ui.clip_rect().intersect(self.track));
        painter.rect_filled(self.track, 0, p.s().pane);
        overview.paint(&painter, self.track, p);
        if let Some(row) = selected_row {
            let progress =
                (crate::ui::count_f32(row) + 0.5) / crate::ui::count_f32(snapshot.commits.len());
            let y = self.mark_y(self.track.top() + self.track.height() * progress, offset);
            painter.rect_filled(
                Rect::from_center_size(
                    pos2(
                        self.track.left() + SELECTED_MARK_X + SELECTED_MARK.x / 2.0,
                        y,
                    ),
                    SELECTED_MARK,
                ),
                1,
                p.text,
            );
        }
        // Last, so nothing breaks the viewport's outline.
        painter.rect_stroke(
            self.thumb(offset).shrink2(egui::vec2(1.0, 0.5)),
            3,
            Stroke::new(1.0, p.focus),
            StrokeKind::Inside,
        );
        if snapshot.truncated {
            // Leave the track's proportions unchanged; this is a cue, not another target.
            let center = pos2(self.track.center().x, self.track.bottom() - 4.0);
            painter.rect_filled(
                Rect::from_center_size(center, egui::vec2(14.0, 5.0)),
                2,
                p.s().pane,
            );
            for dx in [-4.0, 0.0, 4.0] {
                painter.circle_filled(center + egui::vec2(dx, 0.0), 0.9, p.text_dim);
            }
        }
    }
}

const MAX_BUCKETS: usize = 128;
const LANES: usize = 5;

#[derive(Clone, Copy)]
struct Turn {
    to: usize,
    color: u16,
}

#[derive(Default)]
struct Bucket {
    lanes: [Option<u16>; LANES],
    turns: [Option<Turn>; LANES],
    // More prominent refs win when several rows have the same vertical bucket.
    reference: Option<RefKind>,
}

#[derive(Debug, PartialEq, Eq)]
struct LaneStroke {
    start: (usize, usize),
    end: (usize, usize),
    color: u16,
}

#[derive(Default)]
struct Overview {
    bucket_count: usize,
    strokes: Vec<LaneStroke>,
    references: Vec<(usize, RefKind)>,
}

impl Overview {
    fn build(snapshot: &RepoSnapshot) -> Self {
        let rows = snapshot.commits.len();
        let size = rows.min(MAX_BUCKETS);
        let mut buckets: Vec<_> = (0..size).map(|_| Bucket::default()).collect();
        for (row, commit) in snapshot.commits.iter().enumerate() {
            let bucket = &mut buckets[row * size / rows];
            if let Some(graph) = snapshot.graph.get(row) {
                if let Some(lane) = bucket.lanes.get_mut(usize::from(graph.lane)) {
                    lane.get_or_insert(graph.color);
                }
                for segment in &graph.segments {
                    let from = usize::from(segment.from_lane);
                    let to = usize::from(segment.to_lane);
                    if from >= LANES || to >= LANES {
                        continue;
                    }
                    if from == to {
                        bucket.lanes[from].get_or_insert(segment.color);
                    } else {
                        bucket.turns[from].get_or_insert(Turn {
                            to,
                            color: segment.color,
                        });
                    }
                }
            }
            if snapshot.head.oid == Some(commit.oid) {
                bucket.reference = Some(RefKind::Head);
            } else if let Some(references) = snapshot.refs.get(&commit.oid) {
                bucket.reference = references
                    .iter()
                    .map(|label| label.kind)
                    .chain(bucket.reference)
                    .min();
            }
        }
        Self::compact(&buckets)
    }

    fn compact(buckets: &[Bucket]) -> Self {
        let mut result = Self {
            bucket_count: buckets.len(),
            ..Self::default()
        };
        // Most commits run straight down the same lane. Emit one stroke for each uninterrupted
        // run, rather than rebuilding and tessellating a short segment for every bucket.
        for lane in 0..LANES {
            let mut run = None;
            let colors = buckets.iter().map(|bucket| bucket.lanes[lane]);
            for (index, color) in colors.chain([None]).enumerate() {
                if run.is_some_and(|(_, old)| Some(old) == color) {
                    continue;
                }
                if let Some((start, color)) = run {
                    result.strokes.push(LaneStroke {
                        start: (lane, start),
                        end: (lane, index),
                        color,
                    });
                }
                run = color.map(|color| (index, color));
            }
        }
        for (index, bucket) in buckets.iter().enumerate() {
            for (lane, turn) in bucket.turns.iter().enumerate() {
                if let Some(turn) = turn {
                    result.strokes.push(LaneStroke {
                        start: (lane, index),
                        end: (turn.to, index + 1),
                        color: turn.color,
                    });
                }
            }
            if let Some(kind) = bucket.reference {
                result.references.push((index, kind));
            }
        }
        result
    }

    fn paint(&self, painter: &egui::Painter, track: Rect, p: &Palette) {
        if self.bucket_count == 0 {
            return;
        }
        let h = track.height() / crate::ui::count_f32(self.bucket_count);
        let bucket_y = |bucket| h.mul_add(crate::ui::count_f32(bucket), track.top());
        let point = |(lane, bucket)| {
            pos2(
                track.left() + 8.0 + crate::ui::count_f32(lane) * 3.3,
                bucket_y(bucket),
            )
        };
        for stroke in &self.strokes {
            painter.line_segment(
                [point(stroke.start), point(stroke.end)],
                Stroke::new(0.85, p.lane(stroke.color)),
            );
        }
        for &(index, kind) in &self.references {
            let (length, color) = match kind {
                RefKind::Head => (6.0, p.accent),
                RefKind::CurrentBranch => (5.0, p.accent),
                RefKind::LocalBranch => (4.5, p.success),
                RefKind::RemoteBranch => (4.0, p.accent2),
                RefKind::Tag => (3.5, p.warning),
                RefKind::Stash => (2.5, p.text_dim),
            };
            let right = track.right() - 2.0;
            let y = bucket_y(index) + h * 0.5;
            painter.line_segment(
                [pos2(right - length, y), pos2(right, y)],
                Stroke::new(1.0, color),
            );
        }
    }
}

#[derive(Clone)]
struct CachedOverview {
    gutter: Id,
    snapshot: Weak<RepoSnapshot>,
    generation: u64,
    overview: Arc<Overview>,
    selected: Option<Oid>,
    selected_row: Option<usize>,
}

fn current_overview(
    ctx: &Context,
    gutter: Id,
    snapshot: &Arc<RepoSnapshot>,
    generation: u64,
    selected: Option<Oid>,
) -> (Arc<Overview>, Option<usize>) {
    // Only the active History needs an overview. Switching tabs replaces this one entry.
    let id = Id::new("active-history-minimap-overview");
    let identity = Arc::downgrade(snapshot);
    let cached = ctx
        .data(|data| data.get_temp::<CachedOverview>(id))
        .filter(|cached| {
            cached.gutter == gutter
                && cached.generation == generation
                && cached.snapshot.ptr_eq(&identity)
        });
    if let Some(cached) = &cached
        && cached.selected == selected
    {
        return (Arc::clone(&cached.overview), cached.selected_row);
    }
    let mut cached = cached.unwrap_or_else(|| CachedOverview {
        gutter,
        snapshot: identity,
        generation,
        overview: Arc::new(Overview::build(snapshot)),
        selected: None,
        selected_row: None,
    });
    cached.selected = selected;
    cached.selected_row =
        selected.and_then(|oid| snapshot.commits.iter().position(|commit| commit.oid == oid));
    let result = (Arc::clone(&cached.overview), cached.selected_row);
    ctx.data_mut(|data| data.insert_temp(id, cached));
    result
}

/// Suppress egui's click-away focus clearing only while this gutter owns the pointer.
pub(crate) struct KeepFocus {
    ctx: Context,
    previous: SurrenderFocusOn,
}

impl KeepFocus {
    pub(super) fn for_gutter(ctx: &Context, gutter: Id, active: bool) -> Option<Self> {
        let primary = PointerButton::Primary;
        if !active
            || !ctx.read_response(gutter).is_some_and(|response| {
                let inside = response
                    .interact_pointer_pos()
                    .is_some_and(|pos| response.interact_rect.contains(pos));
                let captured =
                    ctx.data(|data| data.get_temp::<Drag>(gutter.with("capture")).is_some());
                let pressed = response.is_pointer_button_down_on()
                    && ctx.input(|input| input.pointer.primary_down());
                (inside && (response.clicked_by(primary) || pressed))
                    || (captured
                        && (response.dragged_by(primary)
                            || response.drag_stopped_by(primary)
                            || response.clicked_by(primary)))
            })
        {
            return None;
        }
        let previous = ctx.options_mut(|options| {
            std::mem::replace(
                &mut options.input_options.surrender_focus_on,
                SurrenderFocusOn::Never,
            )
        });
        Some(Self {
            ctx: ctx.clone(),
            previous,
        })
    }
}

impl Drop for KeepFocus {
    fn drop(&mut self) {
        self.ctx.options_mut(|options| {
            options.input_options.surrender_focus_on = self.previous;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{Bucket, KeepFocus, LaneStroke, MAX_BUCKETS, Overview, Turn, current_overview};

    use std::sync::Arc;

    use canopy_core::graph::{GraphRow, LineEnd, Segment};
    use canopy_core::{CommitSummary, Oid, RefKind, RefLabel, RepoSnapshot, Signature};

    use egui::{Context, Event, Id, Modifiers, PointerButton, Pos2, RawInput, Rect, Sense, vec2};

    const FOCUS_POINT: Pos2 = Pos2::new(15.0, 15.0);
    const GUTTER_POINT: Pos2 = Pos2::new(235.0, 40.0);
    const OTHER_POINT: Pos2 = Pos2::new(100.0, 40.0);

    fn id() -> Id {
        Id::new("the overview test gutter")
    }

    fn focus_id() -> Id {
        Id::new("the independent focus target")
    }

    fn pointer(pos: Pos2, pressed: bool) -> Vec<Event> {
        vec![
            Event::PointerMoved(pos),
            Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            },
        ]
    }

    fn frame(ctx: &Context, events: Vec<Event>, request_focus: bool, active_gutter: bool) {
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(280.0, 180.0))),
                events,
                ..Default::default()
            },
            |ui| {
                let _keep_focus = KeepFocus::for_gutter(ctx, id(), active_gutter);
                let existing = ui.interact(
                    Rect::from_min_size(FOCUS_POINT, vec2(55.0, 20.0)),
                    focus_id(),
                    Sense::focusable_noninteractive(),
                );
                if request_focus {
                    existing.request_focus();
                }
                ui.interact(
                    Rect::from_min_size(Pos2::new(224.0, 12.0), vec2(24.0, 132.0)),
                    id(),
                    Sense::CLICK | Sense::DRAG,
                );
                ui.interact(
                    Rect::from_min_size(Pos2::new(90.0, 30.0), vec2(40.0, 25.0)),
                    Id::new("unrelated click"),
                    Sense::CLICK,
                );
            },
        );
        out.textures_delta.clear();
    }

    fn click(ctx: &Context, point: Pos2, active_gutter: bool) {
        frame(ctx, pointer(point, true), false, active_gutter);
        frame(ctx, pointer(point, false), false, active_gutter);
    }

    fn initialized() -> Context {
        let ctx = Context::default();
        frame(&ctx, vec![], true, false);
        frame(&ctx, vec![], false, false);
        assert!(ctx.memory(|memory| memory.has_focus(focus_id())));
        ctx
    }

    fn viewport_frame(ctx: &Context, events: Vec<Event>, offset: f32, loaded: f32) -> Option<f32> {
        let mut requested = None;
        let mut out = ctx.run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(280.0, 180.0))),
                events,
                ..Default::default()
            },
            |ui| {
                let track = Rect::from_min_size(Pos2::new(224.0, 12.0), vec2(24.0, 132.0));
                requested = super::Viewport::new(track, 132.0, loaded).scroll(ui, id(), offset);
            },
        );
        out.textures_delta.clear();
        requested
    }

    fn history_rows(n: u8) -> RepoSnapshot {
        RepoSnapshot {
            commits: (0..n)
                .map(|i| CommitSummary {
                    oid: Oid::from_bytes(&[i; 20]).expect("valid synthetic oid"),
                    summary: String::new(),
                    author: Signature {
                        name: String::new(),
                        email: String::new(),
                        time: 0,
                        offset_minutes: 0,
                    },
                    parents: Vec::new(),
                })
                .collect(),
            ..RepoSnapshot::default()
        }
    }

    #[test]
    fn dense_overview_keeps_bounded_lane_turns_and_head_without_a_ref_label() {
        let mut snapshot = history_rows(250);
        let head = snapshot.commits[249].oid;
        snapshot.head.branch = Some("main".into());
        snapshot.head.oid = Some(head);
        snapshot.refs.insert(
            snapshot.commits[248].oid,
            vec![RefLabel {
                name: "v1".into(),
                kind: RefKind::Tag,
            }],
        );
        snapshot.graph.push(GraphRow {
            lane: 1,
            color: 2,
            segments: vec![Segment {
                from_lane: 1,
                from: LineEnd::Mid,
                to_lane: 3,
                to: LineEnd::Bottom,
                color: 4,
            }],
            ..GraphRow::default()
        });
        let overview = Overview::build(&snapshot);
        assert_eq!(overview.bucket_count, MAX_BUCKETS);
        assert_eq!(
            overview.strokes,
            [
                LaneStroke {
                    start: (1, 0),
                    end: (1, 1),
                    color: 2
                },
                LaneStroke {
                    start: (1, 0),
                    end: (3, 1),
                    color: 4
                },
            ],
        );
        assert_eq!(
            overview.references,
            [
                (MAX_BUCKETS - 2, RefKind::Tag),
                (MAX_BUCKETS - 1, RefKind::Head)
            ],
        );
    }

    #[test]
    fn compact_overview_coalesces_only_uninterrupted_straight_runs_of_one_color() {
        let mut buckets: Vec<_> = (0..MAX_BUCKETS)
            .map(|_| {
                let mut bucket = Bucket::default();
                bucket.lanes[0] = Some(1);
                bucket.turns[0] = Some(Turn { to: 1, color: 3 });
                bucket
            })
            .collect();
        buckets[2].lanes[0] = None;
        buckets[3].lanes[0] = Some(2);
        let overview = Overview::compact(&buckets);
        // 128 straight strokes would have been emitted before coalescing, less the one gap.
        // Keep all turns: each must still end at the same bucket and lane as before.
        assert_eq!(overview.strokes.len(), 3 + MAX_BUCKETS);
        assert_eq!(
            overview.strokes[..3],
            [
                LaneStroke {
                    start: (0, 0),
                    end: (0, 2),
                    color: 1
                },
                LaneStroke {
                    start: (0, 3),
                    end: (0, 4),
                    color: 2
                },
                LaneStroke {
                    start: (0, 4),
                    end: (0, MAX_BUCKETS),
                    color: 1
                },
            ],
        );
        for (i, stroke) in overview.strokes[3..].iter().enumerate() {
            assert_eq!(
                *stroke,
                LaneStroke {
                    start: (0, i),
                    end: (1, i + 1),
                    color: 3
                }
            );
        }
    }

    /// The selected commit's mark never touches the viewport's outline, wherever the list is
    /// scrolled to: it sat over the outline's left side and chipped it.
    #[test]
    fn the_selection_mark_never_touches_the_viewport_outline() {
        let ctx = Context::default();
        let snapshot = Arc::new(history_rows(200));
        let p = crate::ui::theme::ThemeId::Midnight.palette();
        let track = Rect::from_min_size(Pos2::new(224.0, 12.0), vec2(32.0, 160.0));
        let view = super::Viewport::new(track, 160.0, 2000.0);
        for row in [0, 1, 40, 99, 100, 198, 199] {
            for step in 0..=60_u8 {
                let offset = 1840.0 * f32::from(step) / 60.0;
                let mut out = ctx.run_ui(RawInput::default(), |ui| {
                    let source = super::GraphSource {
                        snapshot: &snapshot,
                        generation: 1,
                        selected: Some(snapshot.commits[row].oid),
                    };
                    view.paint(ui, id(), offset, source, p);
                });
                out.textures_delta.clear();
                let rects: Vec<_> = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::Shape::Rect(r) => Some(r),
                        _ => None,
                    })
                    .collect();
                let outline = rects
                    .iter()
                    .position(|r| r.stroke.color == p.focus)
                    .expect("the viewport's outline");
                let mark = rects
                    .iter()
                    .position(|r| r.fill == p.text)
                    .expect("the selected commit's mark");
                let (box_, tick) = (rects[outline].rect, rects[mark].rect);
                assert!(
                    box_.shrink(1.9).contains_rect(tick) || !box_.expand(0.9).intersects(tick),
                    "row {row} at {offset}: {tick:?} touches {box_:?}"
                );
                assert!(
                    track.contains_rect(tick),
                    "row {row}: {tick:?} left the track"
                );
                assert!(
                    mark < outline,
                    "the outline is drawn whole, over everything"
                );
            }
        }
    }

    #[test]
    fn overview_cache_reuses_lanes_on_selection_changes_but_not_snapshot_changes() {
        let ctx = Context::default();
        let snapshot = Arc::new(history_rows(5));
        let selected = snapshot.commits[2].oid;
        let (overview, row) = current_overview(&ctx, id(), &snapshot, 0, None);
        assert_eq!(row, None);
        let (same, row) = current_overview(&ctx, id(), &snapshot, 0, Some(selected));
        assert!(Arc::ptr_eq(&same, &overview));
        assert_eq!(row, Some(2));
        let (updated, row) = current_overview(&ctx, id(), &snapshot, 1, Some(selected));
        assert!(!Arc::ptr_eq(&updated, &overview));
        assert_eq!(row, Some(2));
        assert_eq!(Arc::strong_count(&snapshot), 1);

        let mut newer = snapshot.as_ref().clone();
        newer.commits.rotate_left(1);
        let (updated_again, row) =
            current_overview(&ctx, id(), &Arc::new(newer), 1, Some(selected));
        assert!(!Arc::ptr_eq(&updated_again, &updated));
        assert_eq!(row, Some(1));
    }

    #[test]
    fn viewport_drag_holds_its_grab_offset_and_scale_when_more_history_arrives() {
        let ctx = Context::default();
        let offset = 300.0;
        let track = Rect::from_min_size(Pos2::new(224.0, 12.0), vec2(24.0, 132.0));
        let inside = super::Viewport::new(track, 132.0, 660.0)
            .thumb(offset)
            .center();
        assert_eq!(viewport_frame(&ctx, vec![], offset, 660.0), None);
        assert_eq!(
            viewport_frame(&ctx, pointer(inside, true), offset, 660.0),
            Some(offset)
        );
        // The next older page arrives while the pointer stays still.
        assert_eq!(viewport_frame(&ctx, vec![], offset, 1320.0), Some(offset));
        let moved = Pos2::new(190.0, inside.y - 20.0);
        let requested = viewport_frame(&ctx, vec![Event::PointerMoved(moved)], offset, 1320.0)
            .expect("a captured drag continues outside the gutter");
        assert!((requested - 200.0).abs() < 0.01);
        let released = viewport_frame(&ctx, pointer(moved, false), requested, 1320.0)
            .expect("the release keeps the final scroll point");
        assert!((released - requested).abs() < 0.01);
        assert_eq!(
            viewport_frame(&ctx, vec![Event::PointerMoved(inside)], released, 1320.0),
            None,
        );
    }

    #[test]
    fn clicking_the_track_seeks_without_dragging() {
        let ctx = Context::default();
        let point = Pos2::new(235.0, 144.0);
        assert_eq!(viewport_frame(&ctx, vec![], 0.0, 660.0), None);
        assert_eq!(
            viewport_frame(&ctx, pointer(point, true), 0.0, 660.0),
            Some(528.0)
        );
        assert_eq!(
            viewport_frame(&ctx, pointer(point, false), 528.0, 660.0),
            Some(528.0)
        );
    }

    /// The wheel scrolls the list over the overview too, and only there.
    #[test]
    fn the_wheel_scrolls_from_the_overview() {
        let wheel = |y| Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, y),
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
        };
        for (at, scrolls) in [
            (Pos2::new(235.0, 100.0), true),
            (Pos2::new(60.0, 100.0), false),
        ] {
            let ctx = Context::default();
            viewport_frame(&ctx, vec![Event::PointerMoved(at)], 200.0, 660.0);
            let mut to = viewport_frame(&ctx, vec![wheel(-30.0)], 200.0, 660.0);
            for _ in 0..10 {
                to = to.or(viewport_frame(&ctx, vec![], 200.0, 660.0));
            }
            assert_eq!(to.is_some_and(|to| to > 200.0), scrolls, "{at:?}: {to:?}");
        }
    }

    #[test]
    fn a_nonfocusable_click_still_blurs_the_previous_widget() {
        let ctx = initialized();
        click(&ctx, GUTTER_POINT, false);
        assert!(!ctx.memory(|memory| memory.has_focus(focus_id())));
    }

    #[test]
    fn a_live_gutter_can_keep_focus_without_protecting_a_different_click() {
        let ctx = initialized();
        click(&ctx, GUTTER_POINT, true);
        assert!(ctx.memory(|memory| memory.has_focus(focus_id())));
        click(&ctx, OTHER_POINT, true);
        assert!(!ctx.memory(|memory| memory.has_focus(focus_id())));
    }
}
