//! Opt-in timings of real core reads on the deterministic big repository fixture.

use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canopy_core::{DiffSource, MissingObjects, Repo, Whitespace, graph};

mod support;
use support::isolate_git;

const PAGE: usize = 2_000;
const DIFF_CONTEXT: u32 = 3;
const MERGE_PATH: &str = "src/merge.rs";

fn sample<T>(run: &mut impl FnMut() -> T, check: &mut impl FnMut(&T)) -> Duration {
    let start = Instant::now();
    let result = black_box(run());
    let elapsed = start.elapsed();
    check(&result);
    elapsed
}

#[expect(
    clippy::print_stderr,
    reason = "the isolation wrapper forwards stderr to the benchmark driver"
)]
fn measure<T>(name: &str, samples: usize, mut run: impl FnMut() -> T, mut check: impl FnMut(&T)) {
    let first = sample(&mut run, &mut check);
    let mut warm: Vec<_> = (0..samples).map(|_| sample(&mut run, &mut check)).collect();
    warm.sort_unstable();
    let median = warm[samples / 2];
    let p95 = warm[(samples * 95).div_ceil(100) - 1];
    eprintln!(
        "CANOPY_PERF {name} {} {} {}",
        first.as_nanos(),
        median.as_nanos(),
        p95.as_nanos()
    );
}

#[expect(
    clippy::expect_used,
    reason = "failed repository setup is a failed benchmark"
)]
fn open(path: &Path) -> Repo {
    Repo::open(path).expect("open the big fixture")
}

#[test]
#[ignore = "runs only through tools/benchmark-core.py against generated fixtures"]
fn core_performance() {
    isolate_git!(core_performance);
    let path = PathBuf::from(std::env::var_os("CANOPY_PERF_REPO").expect("fixture from driver"));
    let total: usize = std::env::var("CANOPY_PERF_COMMITS")
        .expect("total commits from driver")
        .parse()
        .expect("numeric total");
    let samples: usize = std::env::var("CANOPY_PERF_SAMPLES")
        .expect("samples from driver")
        .parse()
        .expect("numeric sample count");
    assert!((3..=999).contains(&samples) && samples % 2 == 1);
    assert!(total > PAGE);
    assert!(path.join(".git/canopy-fixture").is_file());

    let repo = open(&path);
    measure(
        "snapshot-page",
        samples,
        || repo.snapshot(PAGE),
        |snapshot| {
            let snapshot = snapshot.as_ref().expect("full snapshot");
            assert_eq!((snapshot.commits.len(), snapshot.graph.len()), (PAGE, PAGE));
            assert!(snapshot.truncated && snapshot.status_unavailable.is_none());
        },
    );

    let repo = open(&path);
    measure(
        "snapshot-all",
        samples,
        || repo.snapshot(total),
        |snapshot| {
            let snapshot = snapshot.as_ref().expect("full snapshot");
            assert_eq!(
                (snapshot.commits.len(), snapshot.graph.len()),
                (total, total)
            );
            assert!(!snapshot.truncated && snapshot.status_unavailable.is_none());
        },
    );

    for (name, limit, truncated) in [("history-page", PAGE, true), ("history-all", total, false)] {
        let repo = open(&path);
        measure(
            name,
            samples,
            || repo.commits(limit),
            |history| {
                let (commits, more) = history.as_ref().expect("history walk");
                assert_eq!((commits.len(), *more), (limit, truncated));
            },
        );
    }

    let repo = open(&path);
    let (history, _) = repo.commits(total).expect("graph input");
    for (name, limit) in [("graph-page", PAGE), ("graph-all", total)] {
        measure(
            name,
            samples,
            || {
                graph::layout(
                    history[..limit]
                        .iter()
                        .map(|c| (c.oid, c.parents.as_slice())),
                )
            },
            |rows| assert_eq!(rows.len(), limit),
        );
    }

    // Every measured fixture ends at a merge that modifies src/merge.rs.
    let repo = open(&path);
    let oid = repo
        .head()
        .expect("fixture HEAD")
        .oid
        .expect("merge commit");
    measure(
        "commit-details",
        samples,
        || repo.commit_details(oid, MissingObjects::Fail),
        |details| {
            let details = details.as_ref().expect("commit details");
            assert_eq!(details.oid, oid);
            assert_eq!(details.parents.len(), 2);
            assert!(details.files.iter().any(|file| file.path == MERGE_PATH));
        },
    );

    let repo = open(&path);
    let source = DiffSource::Commit(oid);
    measure(
        "file-diff",
        samples,
        || {
            repo.file_diff(
                &source,
                MERGE_PATH,
                None,
                DIFF_CONTEXT,
                Whitespace::Show,
                MissingObjects::Fail,
            )
        },
        |diff| {
            let diff = diff.as_ref().expect("file diff");
            assert_eq!((diff.additions, diff.deletions), (1, 1));
            assert_eq!(diff.hunks.len(), 1);
        },
    );
}
