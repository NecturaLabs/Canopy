//! Syntax highlighting for diffs, blame and conflicts with `syntect` (grammars from syntect and bat, through
//! `two-face`), computed on a small pool of highlighter threads shared by every tab, so neither
//! the UI nor a repository thread waits for it. The diff shows as plain text until the result
//! arrives; a request that a newer diff of the same tab superseded is abandoned.
//!
//! A diff is two partial files: the old side (context and removed lines) and the new side
//! (context and added lines). Each side is parsed in order with its own parser state, so
//! multi-line constructs such as block comments and strings carry across lines within a hunk.
//! Every hunk starts from a fresh parser state: a hunk can begin inside a construct the diff
//! does not show (the middle of a block comment), and that must not colour the hunks after it.
//! Grammar scopes map to a handful of [`Token`] kinds; the colours come from the active theme
//! (`Palette::syntax`), never from a syntect theme.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, OnceLock};

use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxReference, SyntaxSet};

use canopy_core::{
    Choice, ConflictFile, ConflictRegion, DiffLine, FileDiff, Hunk, LineKind, Segment,
};

/// What a span of code is, for colouring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Token {
    Keyword,
    String,
    Comment,
    Number,
    Function,
    Type,
    Constant,
}

/// One coloured span: byte range in the line's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub token: Token,
}

/// Spans for every line of a diff: `lines[hunk][line]`. Plain text has no span.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Highlights {
    pub lines: Vec<Vec<Vec<Span>>>,
    /// Grammar name, shown in the diff header.
    pub language: String,
}

/// Diffs larger than this are not highlighted (they would take too long to parse).
const MAX_LINES: usize = 40_000;
/// Lines longer than this (minified code, data) are left plain.
const MAX_LINE_BYTES: usize = 2_000;

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(two_face::syntax::extra_newlines)
}

/// Scope prefixes in priority order, checked from the innermost scope outwards.
fn rules() -> &'static [(Scope, Token)] {
    static RULES: OnceLock<Vec<(Scope, Token)>> = OnceLock::new();
    RULES.get_or_init(|| {
        let table: &[(&str, Token)] = &[
            ("comment", Token::Comment),
            ("punctuation.definition.comment", Token::Comment),
            ("string", Token::String),
            ("constant.character", Token::String),
            ("markup.raw", Token::String),
            ("markup.inline.raw", Token::String),
            ("constant.numeric", Token::Number),
            ("constant.language", Token::Constant),
            ("constant.other", Token::Constant),
            ("support.constant", Token::Constant),
            ("variable.language", Token::Constant),
            ("markup.underline.link", Token::Constant),
            ("entity.name.function", Token::Function),
            ("support.function", Token::Function),
            ("variable.function", Token::Function),
            ("meta.function-call.identifier", Token::Function),
            ("entity.other.attribute-name", Token::Function),
            ("markup.heading", Token::Function),
            ("entity.name.type", Token::Type),
            ("entity.name.class", Token::Type),
            ("entity.name.struct", Token::Type),
            ("entity.name.enum", Token::Type),
            ("entity.name.trait", Token::Type),
            ("entity.name.interface", Token::Type),
            ("entity.other.inherited-class", Token::Type),
            ("support.type", Token::Type),
            ("support.class", Token::Type),
            ("storage.type", Token::Keyword),
            ("storage.modifier", Token::Keyword),
            ("keyword", Token::Keyword),
            ("entity.name.tag", Token::Keyword),
            ("entity.name.section", Token::Function),
        ];
        table
            .iter()
            .filter_map(|(s, t)| Scope::new(s).ok().map(|scope| (scope, *t)))
            .collect()
    })
}

fn classify(stack: &ScopeStack) -> Option<Token> {
    let rules = rules();
    for scope in stack.as_slice().iter().rev() {
        // Operators and punctuation inside other constructs stay plain unless the construct is
        // a string or comment (handled by their own prefixes further out).
        if let Some((_, t)) = rules.iter().find(|(prefix, _)| prefix.is_prefix_of(*scope)) {
            return Some(*t);
        }
    }
    None
}

/// The grammar for `path`, else one recognised from `first_line`.
fn syntax_for<'a>(set: &'a SyntaxSet, path: &str, first_line: &str) -> Option<&'a SyntaxReference> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let ext = name.rsplit_once('.').map(|(_, e)| e);
    ext.and_then(|e| set.find_syntax_by_extension(e))
        .or_else(|| set.find_syntax_by_extension(name))
        .or_else(|| set.find_syntax_by_first_line(first_line))
        .filter(|s| s.name != "Plain Text")
}

/// One side of the diff being parsed.
struct Side {
    state: ParseState,
    stack: ScopeStack,
}

impl Side {
    fn new(syntax: &SyntaxReference) -> Self {
        Self {
            state: ParseState::new(syntax),
            stack: ScopeStack::new(),
        }
    }

    fn line(&mut self, set: &SyntaxSet, text: &str) -> Vec<Span> {
        if text.len() > MAX_LINE_BYTES {
            return Vec::new();
        }
        let mut owned = String::with_capacity(text.len() + 1);
        owned.push_str(text);
        owned.push('\n');
        let Ok(ops) = self.state.parse_line(&owned, set) else {
            return Vec::new();
        };
        let mut spans: Vec<Span> = Vec::new();
        let mut push = |start: usize, end: usize, token: Option<Token>| {
            let end = end.min(text.len());
            let (Some(token), true) = (token, start < end) else {
                return;
            };
            let (Ok(start), Ok(end)) = (u32::try_from(start), u32::try_from(end)) else {
                return;
            };
            match spans.last_mut() {
                Some(last) if last.token == token && last.end == start => last.end = end,
                _ => spans.push(Span { start, end, token }),
            }
        };
        let mut pos = 0;
        for (at, op) in ops {
            if at > pos {
                push(pos, at, classify(&self.stack));
                pos = at;
            }
            if self.stack.apply(&op).is_err() {
                return Vec::new();
            }
        }
        if pos < text.len() {
            push(pos, text.len(), classify(&self.stack));
        }
        spans
    }
}

/// `lines` as one hunk, for the highlighter only.
fn hunk<'a>(lines: impl IntoIterator<Item = (LineKind, &'a str)>) -> Hunk {
    let lines: Vec<DiffLine> = lines
        .into_iter()
        .map(|(kind, text)| DiffLine {
            kind,
            old_no: None,
            new_no: None,
            text: text.to_owned(),
        })
        .collect();
    Hunk {
        header: String::new(),
        old_start: 0,
        old_lines: 0,
        new_start: 1,
        new_lines: u32::try_from(lines.len()).unwrap_or(u32::MAX),
        lines,
    }
}

/// A whole file (`lines` of `path`, top to bottom) as one hunk of added lines, so the
/// highlighter parses it with one parser state from the first line to the last, under the same
/// limits as a diff. The blame view colours its code with it.
pub fn whole_file<'a>(path: &str, lines: impl IntoIterator<Item = &'a str>) -> FileDiff {
    FileDiff {
        path: path.to_owned(),
        hunks: vec![hunk(lines.into_iter().map(|text| (LineKind::Added, text)))],
        ..FileDiff::default()
    }
}

/// The hunks of [`conflict_file`], each the file from top to bottom.
const WITH_SIDES: usize = 0;
const WITH_ANCESTORS: usize = 1;
const WITH_EDITS: usize = 2;

/// The lines of the file's `segment` in one of those hunks: the common text, or what it has for
/// conflict `k`.
fn conflict_lines(
    which: usize,
    segment: &Segment,
    k: usize,
    edits: &[Option<String>],
) -> Vec<(LineKind, String)> {
    let of = |kind: LineKind, lines: &[String]| -> Vec<(LineKind, String)> {
        lines.iter().map(|line| (kind, line.clone())).collect()
    };
    let region = match segment {
        Segment::Common(lines) => return of(LineKind::Context, lines),
        Segment::Conflict(region) => region,
    };
    if which == WITH_SIDES {
        let mut both = of(LineKind::Removed, &region.ours);
        both.extend(of(LineKind::Added, &region.theirs));
        return both;
    }
    let choice = match edits.get(k) {
        Some(Some(text)) if which == WITH_EDITS => Choice::Custom(text.clone()),
        _ if which == WITH_ANCESTORS => Choice::Base,
        _ => Choice::Ours,
    };
    of(LineKind::Added, &region.resolve(&choice))
}

/// Each segment's lines in hunk `which`, none where the file has nothing to show from it.
fn conflict_segments<'a>(
    which: usize,
    file: &'a ConflictFile,
    edits: &'a [Option<String>],
) -> impl Iterator<Item = Vec<(LineKind, String)>> + 'a {
    let wanted = match which {
        WITH_ANCESTORS => file.regions().any(|region| region.base.is_some()),
        WITH_EDITS => edits.iter().any(Option::is_some),
        _ => true,
    };
    let mut k = 0;
    let segments = file.segments().iter().filter(move |_| wanted);
    segments.map(move |segment| {
        let lines = conflict_lines(which, segment, k, edits);
        k += usize::from(matches!(segment, Segment::Conflict(_)));
        lines
    })
}

/// A conflicted file as a diff of three hunks, each the file from top to bottom, so every
/// version is parsed after the text before it. The first has each conflict's current lines
/// removed and its incoming lines added; the second has the ancestor's lines, and the third the
/// texts in `edits`, written by hand. The last two are empty where the file has none.
pub fn conflict_file(path: &str, file: &ConflictFile, edits: &[Option<String>]) -> FileDiff {
    let hunks = [WITH_SIDES, WITH_ANCESTORS, WITH_EDITS].map(|which| {
        let lines: Vec<_> = conflict_segments(which, file, edits).flatten().collect();
        hunk(lines.iter().map(|(kind, text)| (*kind, text.as_str())))
    });
    FileDiff {
        path: path.to_owned(),
        hunks: hunks.into(),
        ..FileDiff::default()
    }
}

/// The spans of a block of lines: those of one version of a conflict, or of two after each
/// other. A line past the end is plain.
#[derive(Debug, Clone, Copy, Default)]
pub struct LineSpans<'a> {
    first: &'a [Vec<Span>],
    second: &'a [Vec<Span>],
}

impl<'a> LineSpans<'a> {
    pub fn line(self, i: usize) -> &'a [Span] {
        self.first
            .get(i)
            .or_else(|| self.second.get(i.checked_sub(self.first.len())?))
            .map_or(&[], Vec::as_slice)
    }
}

/// The colours of a conflicted file, found by where a line is in it.
#[derive(Debug)]
pub struct ConflictColours {
    /// The highlights of what [`conflict_file`] made of the file.
    highlights: Arc<Highlights>,
    /// Where each segment starts in each hunk.
    starts: [Vec<usize>; 3],
    /// The texts written by hand that were coloured too.
    edits: Vec<Option<String>>,
}

impl ConflictColours {
    pub fn new(
        highlights: Arc<Highlights>,
        file: &ConflictFile,
        edits: Vec<Option<String>>,
    ) -> Self {
        let starts = [WITH_SIDES, WITH_ANCESTORS, WITH_EDITS].map(|which| {
            conflict_segments(which, file, &edits)
                .scan(0, |at, lines| {
                    let start = *at;
                    *at += lines.len();
                    Some(start)
                })
                .collect()
        });
        Self {
            highlights,
            starts,
            edits,
        }
    }

    /// `count` lines of `segment` in hunk `which`, from the segment's line `from` on.
    fn within(&self, which: usize, segment: usize, from: usize, count: usize) -> &[Vec<Span>] {
        let start = self.starts[which].get(segment).map(|start| start + from);
        start
            .and_then(|start| self.highlights.lines.get(which)?.get(start..start + count))
            .unwrap_or_default()
    }

    /// `count` lines both sides share: those of `segment` from its line `from` on.
    pub fn common(&self, segment: usize, from: usize, count: usize) -> LineSpans<'_> {
        LineSpans {
            first: self.within(WITH_SIDES, segment, from, count),
            second: &[],
        }
    }

    /// The lines `choice` keeps of conflict `k`, `region`, the file's segment `segment`.
    pub fn version(
        &self,
        segment: usize,
        k: usize,
        region: &ConflictRegion,
        choice: &Choice,
    ) -> LineSpans<'_> {
        let side = |from, lines: &[String]| self.within(WITH_SIDES, segment, from, lines.len());
        let ours = side(0, &region.ours);
        let theirs = side(region.ours.len(), &region.theirs);
        let none = &[][..];
        let (first, second) = match choice {
            Choice::Ours => (ours, none),
            Choice::Theirs => (theirs, none),
            Choice::OursThenTheirs => (ours, theirs),
            Choice::TheirsThenOurs => (theirs, ours),
            Choice::Base => {
                let count = region.base.as_ref().map_or(0, Vec::len);
                (self.within(WITH_ANCESTORS, segment, 0, count), none)
            }
            Choice::Custom(text) if self.edits.get(k).and_then(Option::as_ref) == Some(text) => {
                let count = region.resolve(choice).len();
                (self.within(WITH_EDITS, segment, 0, count), none)
            }
            // Written since these colours were made.
            Choice::Custom(_) => (none, none),
        };
        LineSpans { first, second }
    }
}

/// Highlights a diff, or `None` when its language is unknown or it is too large.
#[cfg(test)]
pub fn highlight(diff: &FileDiff) -> Option<Highlights> {
    highlight_until(diff, &|| false)
}

/// Lines parsed between checks for cancellation.
const CHECK_EVERY: usize = 256;

/// Highlights a diff, giving up (`None`) as soon as `cancelled` returns true.
fn highlight_until(diff: &FileDiff, cancelled: &dyn Fn() -> bool) -> Option<Highlights> {
    let total: usize = diff.hunks.iter().map(|h| h.lines.len()).sum();
    if total == 0 || total > MAX_LINES || diff.binary {
        return None;
    }
    let set = syntaxes();
    let first = diff
        .hunks
        .first()
        .and_then(|h| h.lines.first())
        .map_or("", |l| l.text.as_str());
    let syntax = syntax_for(set, &diff.path, first)?;
    let mut lines = Vec::with_capacity(diff.hunks.len());
    for hunk in &diff.hunks {
        // A fresh state per hunk: the text between hunks is unknown.
        let mut old = Side::new(syntax);
        let mut new = Side::new(syntax);
        let mut spans = Vec::with_capacity(hunk.lines.len());
        for (i, line) in hunk.lines.iter().enumerate() {
            if i % CHECK_EVERY == 0 && cancelled() {
                return None;
            }
            spans.push(match line.kind {
                LineKind::Removed => old.line(set, &line.text),
                LineKind::Added => new.line(set, &line.text),
                LineKind::Context => {
                    let s = new.line(set, &line.text);
                    // Keep the old side's parser in step with the shared line.
                    let _ = old.line(set, &line.text);
                    s
                }
            });
        }
        lines.push(spans);
    }
    Some(Highlights {
        lines,
        language: syntax.name.clone(),
    })
}

/// Highlights reused across requests for the same file revision (a refresh after staging, or
/// returning to a file), keyed by the diff's content.
#[derive(Debug, Default)]
pub struct Cache {
    entries: HashMap<u64, Arc<Highlights>>,
    order: Vec<u64>,
}

const CACHE_SIZE: usize = 48;

fn fingerprint(diff: &FileDiff) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    diff.path.hash(&mut h);
    for hunk in &diff.hunks {
        for line in &hunk.lines {
            (line.kind as u8).hash(&mut h);
            line.text.hash(&mut h);
        }
        0xFFu8.hash(&mut h);
    }
    h.finish()
}

impl Cache {
    fn lookup(&self, key: u64) -> Option<Arc<Highlights>> {
        self.entries.get(&key).cloned()
    }

    fn insert(&mut self, key: u64, h: Arc<Highlights>) {
        if self.entries.contains_key(&key) {
            return;
        }
        if self.order.len() >= CACHE_SIZE {
            let old = self.order.remove(0);
            self.entries.remove(&old);
        }
        self.order.push(key);
        self.entries.insert(key, h);
    }
}

/// A diff to highlight, and what to do with the result.
pub struct Request {
    pub diff: Arc<FileDiff>,
    /// True once the request no longer matters (a newer diff was asked for). Checked while
    /// parsing, so a superseded huge diff stops early.
    pub stale: Box<dyn Fn() -> bool + Send>,
    /// Receives the highlights. Not called when the language is unknown, the diff is too large
    /// or the request went stale.
    pub deliver: Box<dyn FnOnce(Arc<Highlights>) + Send>,
}

/// Highlighter threads shared by every tab: two, so one huge file does not hold up the others.
const THREADS: usize = 2;

/// The queue is unbounded and never closed: the threads live as long as the process. A queued
/// request holds its diff until a thread takes it, then a stale one is dropped at once, so the
/// queue only grows while both threads are busy with long files.
fn pool() -> Option<&'static crossbeam_channel::Sender<Request>> {
    static POOL: OnceLock<Option<crossbeam_channel::Sender<Request>>> = OnceLock::new();
    POOL.get_or_init(|| {
        let (jobs, rx) = crossbeam_channel::unbounded::<Request>();
        let cache = Arc::new(Mutex::new(Cache::default()));
        let mut started = 0;
        for i in 0..THREADS {
            let rx = rx.clone();
            let cache = Arc::clone(&cache);
            let spawned = std::thread::Builder::new()
                .name(format!("highlight-{i}"))
                .spawn(move || {
                    while let Ok(req) = rx.recv() {
                        run(req, &cache);
                    }
                });
            match spawned {
                Ok(_) => started += 1,
                Err(e) => tracing::warn!(error = %e, "cannot start a highlighter thread"),
            }
        }
        (started > 0).then_some(jobs)
    })
    .as_ref()
}

fn run(req: Request, cache: &Mutex<Cache>) {
    if (req.stale)() {
        return;
    }
    let key = fingerprint(&req.diff);
    let cached = cache.lock().ok().and_then(|c| c.lookup(key));
    let h = if let Some(h) = cached {
        h
    } else {
        let started = std::time::Instant::now();
        let Some(h) = highlight_until(&req.diff, &*req.stale) else {
            return;
        };
        tracing::debug!(
            lines = req.diff.hunks.iter().map(|h| h.lines.len()).sum::<usize>(),
            ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "highlighted"
        );
        let h = Arc::new(h);
        if let Ok(mut c) = cache.lock() {
            c.insert(key, Arc::clone(&h));
        }
        h
    };
    if !(req.stale)() {
        (req.deliver)(h);
    }
}

/// Queues a diff for highlighting on the shared highlighter threads, or highlights it on the
/// calling thread when they could not be started.
pub fn request(req: Request) {
    let req = match pool() {
        Some(jobs) => match jobs.send(req) {
            Ok(()) => return,
            Err(e) => e.0,
        },
        None => req,
    };
    run(req, &Mutex::new(Cache::default()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff(path: &str, lines: &[(LineKind, &str)]) -> FileDiff {
        FileDiff {
            path: path.into(),
            hunks: vec![Hunk {
                header: "@@".into(),
                old_start: 1,
                old_lines: 1,
                new_start: 1,
                new_lines: 1,
                lines: lines
                    .iter()
                    .map(|(kind, text)| DiffLine {
                        kind: *kind,
                        old_no: None,
                        new_no: None,
                        text: (*text).into(),
                    })
                    .collect(),
            }],
            ..FileDiff::default()
        }
    }

    #[expect(
        clippy::string_slice,
        reason = "syntect's spans fall between characters"
    )]
    fn tokens(h: &Highlights, line: usize, text: &str) -> Vec<(String, Token)> {
        h.lines[0][line]
            .iter()
            .map(|s| (text[s.start as usize..s.end as usize].to_owned(), s.token))
            .collect()
    }

    #[test]
    fn highlights_common_languages() {
        let cases = [
            ("src/main.rs", "fn main() { let x = 42; } // done", "Rust"),
            ("app.ts", "const n: number = 1; // note", "TypeScript"),
            ("tool.py", "def run(): return \"ok\"  # note", "Python"),
            ("README.md", "# Title", "Markdown"),
        ];
        for (path, text, language) in cases {
            let h = highlight(&diff(path, &[(LineKind::Added, text)])).expect(path);
            assert_eq!(h.language, language);
            assert!(!h.lines[0][0].is_empty(), "{path} has spans");
        }
        let rust = "fn main() { let x = 42; } // done";
        let h = highlight(&diff("a.rs", &[(LineKind::Added, rust)])).expect("rust");
        let t = tokens(&h, 0, rust);
        assert!(t.contains(&("fn".into(), Token::Keyword)), "{t:?}");
        assert!(t.contains(&("42".into(), Token::Number)), "{t:?}");
        assert!(
            t.iter()
                .any(|(s, k)| *k == Token::Comment && s.contains("done")),
            "{t:?}"
        );
    }

    #[test]
    fn sides_keep_their_own_state() {
        // A block comment opened on the removed side must not swallow added lines.
        let d = diff(
            "x.rs",
            &[
                (LineKind::Removed, "/* old"),
                (LineKind::Added, "let a = 1;"),
                (LineKind::Removed, "end */"),
            ],
        );
        let h = highlight(&d).expect("rust");
        let added = tokens(&h, 1, "let a = 1;");
        assert!(added.contains(&("let".into(), Token::Keyword)), "{added:?}");
        let closing = tokens(&h, 2, "end */");
        assert!(
            closing.iter().all(|(_, k)| *k == Token::Comment),
            "{closing:?}"
        );
    }

    #[test]
    fn unknown_and_huge_files_are_plain() {
        assert!(highlight(&diff("notes.unknownext", &[(LineKind::Added, "hello")])).is_none());
        let long = "x".repeat(MAX_LINE_BYTES + 1);
        let h = highlight(&diff("a.rs", &[(LineKind::Added, &long)])).expect("rust");
        assert!(h.lines[0][0].is_empty(), "{:?}", h.lines[0][0]);
    }

    #[test]
    fn cache_reuses_results() {
        let d = diff("a.rs", &[(LineKind::Added, "fn x() {}")]);
        let mut cache = Cache::default();
        let key = fingerprint(&d);
        assert!(cache.lookup(key).is_none());
        let h = Arc::new(highlight(&d).expect("rust"));
        cache.insert(key, Arc::clone(&h));
        assert!(Arc::ptr_eq(&cache.lookup(key).expect("cached"), &h));
        let other = diff("a.rs", &[(LineKind::Added, "fn y() {}")]);
        assert_ne!(fingerprint(&other), key);
    }

    #[test]
    #[expect(
        clippy::string_slice,
        reason = "syntect's spans fall between characters"
    )]
    fn every_hunk_starts_with_a_fresh_parser() {
        // The first hunk opens a block comment whose end lies outside the diff; the second hunk
        // is ordinary code and must not be coloured as a comment.
        let mut d = diff("x.rs", &[(LineKind::Added, "/* starts here")]);
        let mut second = d.hunks[0].clone();
        second.lines[0].text = "let a = 1;".into();
        d.hunks.push(second);
        let h = highlight(&d).expect("rust");
        let t: Vec<(String, Token)> = h.lines[1][0]
            .iter()
            .map(|s| {
                (
                    "let a = 1;"[s.start as usize..s.end as usize].to_owned(),
                    s.token,
                )
            })
            .collect();
        assert!(t.contains(&("let".into(), Token::Keyword)), "{t:?}");
        assert!(t.iter().all(|(_, k)| *k != Token::Comment), "{t:?}");
        // Within one hunk the comment still carries over to the next line.
        let d = diff(
            "x.rs",
            &[
                (LineKind::Added, "/* open"),
                (LineKind::Added, "let b = 2;"),
            ],
        );
        let h = highlight(&d).expect("rust");
        assert!(!h.lines[0][1].is_empty(), "the comment has no spans");
        assert!(h.lines[0][1].iter().all(|s| s.token == Token::Comment));
    }

    #[test]
    fn requests_deliver_off_thread_and_skip_stale_ones() {
        let d = Arc::new(diff("a.rs", &[(LineKind::Added, "fn x() {}")]));
        let (tx, rx) = crossbeam_channel::unbounded();
        let deliver = |tx: crossbeam_channel::Sender<(std::thread::ThreadId, String)>| {
            Box::new(move |h: Arc<Highlights>| {
                let _ = tx.send((std::thread::current().id(), h.language.clone()));
            })
        };
        request(Request {
            diff: Arc::clone(&d),
            stale: Box::new(|| true),
            deliver: deliver(tx.clone()),
        });
        request(Request {
            diff: d,
            stale: Box::new(|| false),
            deliver: deliver(tx),
        });
        let (thread, language) = rx
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("delivered");
        assert_eq!(language, "Rust");
        assert_ne!(thread, std::thread::current().id());
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(300))
                .is_err(),
            "the stale request delivers nothing"
        );
    }

    /// Every line of a conflicted file finds its own colours: the common text, both sides, the
    /// ancestor, both sides in either order and a text written by hand.
    #[test]
    fn a_conflicted_file_is_coloured_line_by_line() {
        let text = "// top\n<<<<<<< a\nlet a = 1;\n/* open\n||||||| base\nlet b = \"s\";\n=======\nfn c() {}\n>>>>>>> t\nlet d = 2;\n// end\n";
        let file = ConflictFile::parse(text);
        let edits = vec![Some("// mine\n".to_owned())];
        let highlights = highlight(&conflict_file("x.rs", &file, &edits)).expect("rust");
        let colours = ConflictColours::new(Arc::new(highlights), &file, edits);
        let first = |spans: LineSpans<'_>, i| spans.line(i).first().map(|s| s.token);
        let region = file.regions().next().expect("a conflict");
        let version = |choice| colours.version(1, 0, region, &choice);

        assert_eq!(first(colours.common(0, 0, 1), 0), Some(Token::Comment));
        assert_eq!(first(version(Choice::Ours), 0), Some(Token::Keyword));
        assert_eq!(first(version(Choice::Ours), 1), Some(Token::Comment));
        assert_eq!(first(version(Choice::Theirs), 0), Some(Token::Keyword));
        assert!(version(Choice::Theirs).line(1).is_empty(), "past the end");
        assert_eq!(
            version(Choice::OursThenTheirs).line(2),
            version(Choice::Theirs).line(0)
        );
        assert_eq!(
            version(Choice::TheirsThenOurs).line(1),
            version(Choice::Ours).line(0)
        );
        let base = version(Choice::Base).line(0);
        assert!(base.iter().any(|s| s.token == Token::String), "{base:?}");
        let mine = |text: &str| version(Choice::Custom(text.into()));
        assert_eq!(first(mine("// mine\n"), 0), Some(Token::Comment));
        assert!(mine("other").line(0).is_empty(), "not coloured yet");
        // The comment the current side leaves open does not reach the common text after it.
        assert_eq!(first(colours.common(2, 0, 2), 0), Some(Token::Keyword));
        assert_eq!(first(colours.common(2, 1, 1), 0), Some(Token::Comment));

        // Inside a comment that starts before the conflict, every version is a comment.
        let text = "/*\n<<<<<<< a\none\n||||||| base\ntwo\n=======\nthree\n>>>>>>> t\n*/\n";
        let file = ConflictFile::parse(text);
        let edits = vec![Some("four".to_owned())];
        let highlights = highlight(&conflict_file("x.rs", &file, &edits)).expect("rust");
        let colours = ConflictColours::new(Arc::new(highlights), &file, edits);
        let region = file.regions().next().expect("a conflict");
        for choice in [
            Choice::Ours,
            Choice::Theirs,
            Choice::Base,
            Choice::Custom("four".into()),
        ] {
            let spans = colours.version(1, 0, region, &choice);
            assert_eq!(first(spans, 0), Some(Token::Comment), "{choice:?}");
        }
    }

    #[test]
    fn cancelled_highlighting_stops() {
        let d = diff("a.rs", &[(LineKind::Added, "fn x() {}")]);
        assert!(highlight_until(&d, &|| true).is_none());
    }
}
