//! The cold-start reading `S3` of the cold-start gutter plan asks for.
//!
//! Replays the host's own schedule against a real project: batches of eight
//! documents with a 20 ms gap between them (the frontend's `runFlush`), for 60
//! seconds, and asks what a `gutter-actions` request would have had to wait. On
//! a single-threaded wasm component a provider request queues behind the index
//! call in flight, so that wait *is* the remaining duration of the call it lands
//! in — which is why the reading below measures index call durations and derives
//! the wait from them.
//!
//! ```text
//! MPSV_BENCH_ROOT="F:/code/Java/Gitee/SongRenShuo/mybatis-plus-sql-visualizer-demo" \
//!   cargo test --lib --release -- --ignored --nocapture --test-threads=1 bench_coldstart
//! ```
//!
//! **Read it as a shape, not as milliseconds.** The plugin ships as wasm, and
//! the same work is 30–50× slower there: the 102 s sample in §六 of the plan
//! measured `p50 = 2.42 ms, p90 = 6.00 ms, max 110.99 ms`, against
//! `p50 = 0.05 ms, p90 = 0.16 ms, max 9 ms` here. The distribution's *shape* and
//! the ratios between one build and another are what carry over.

use openidea_plugin::indexing::{Document, DocumentIndexer};

use crate::indexer;

fn walk(root: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            // The same directories the indexes themselves refuse.
            if matches!(
                name.as_str(),
                "target"
                    | "build"
                    | "out"
                    | "bin"
                    | "node_modules"
                    | ".git"
                    | ".idea"
                    | ".worktrees"
            ) {
                continue;
            }
            walk(&path, out);
        } else if name.ends_with(".java") || name.ends_with(".xml") {
            out.push(path);
        }
    }
}

fn pct(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.partial_cmp(b).expect("no NaN"));
    let index = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[index]
}

fn counts(values: &[f64]) -> String {
    format!(
        ">=5ms {} >=10ms {} >=20ms {} >=50ms {}",
        values.iter().filter(|v| **v >= 5.0).count(),
        values.iter().filter(|v| **v >= 10.0).count(),
        values.iter().filter(|v| **v >= 20.0).count(),
        values.iter().filter(|v| **v >= 50.0).count(),
    )
}

#[test]
#[ignore = "measurement harness; set MPSV_BENCH_ROOT to a project to replay"]
fn bench_coldstart() {
    let _guard = crate::views::test_state_lock();
    let _host = openidea_plugin::mock::MockHost::install();
    let root = std::env::var("MPSV_BENCH_ROOT").expect("MPSV_BENCH_ROOT");
    let mut files = Vec::new();
    walk(std::path::Path::new(&root), &mut files);
    files.sort();
    indexer::clear_indexes();

    let limit: usize = std::env::var("MPSV_BENCH_DOCS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(12_000);
    let start = std::time::Instant::now();
    let mut spans: Vec<(f64, f64)> = Vec::new();
    let mut plugin = crate::Main;
    let mut next = 0usize;
    'outer: while next < files.len().min(limit) {
        for path in files.iter().skip(next).take(8) {
            let Ok(text) = std::fs::read_to_string(path) else {
                continue;
            };
            let document = Document {
                path: path.to_string_lossy().to_string(),
                text,
                symbols: Vec::new(),
            };
            let from = start.elapsed().as_secs_f64() * 1000.0;
            let _ = DocumentIndexer::index(&mut plugin, &document);
            let to = start.elapsed().as_secs_f64() * 1000.0;
            spans.push((from, to));
            if spans.len() >= limit {
                break 'outer;
            }
        }
        next += 8;
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let wall = start.elapsed().as_secs_f64() * 1000.0;

    let durations: Vec<f64> = spans.iter().map(|(from, to)| to - from).collect();
    println!(
        "== schedule: calls={} wall={wall:.0}ms index_sum={:.0}ms",
        durations.len(),
        durations.iter().sum::<f64>()
    );
    println!(
        "index   p50={:.3} p90={:.3} p99={:.3} max={:.3} {}",
        pct(&durations, 0.50),
        pct(&durations, 0.90),
        pct(&durations, 0.99),
        durations.iter().cloned().fold(0.0, f64::max),
        counts(&durations)
    );

    let mut busy = Vec::new();
    for second in 0..(wall / 1000.0).floor() as usize {
        let (low, high) = (second as f64 * 1000.0, (second + 1) as f64 * 1000.0);
        let mut sum = 0.0;
        for (from, to) in &spans {
            let overlap = to.min(high) - from.max(low);
            if overlap > 0.0 {
                sum += overlap;
            }
        }
        busy.push(sum);
    }
    println!(
        "busy/s  p50={:.0} p90={:.0} max={:.0}  seconds>200ms={}",
        pct(&busy, 0.50),
        pct(&busy, 0.90),
        busy.iter().cloned().fold(0.0, f64::max),
        busy.iter().filter(|b| **b > 200.0).count()
    );

    // The frontend debounces a gutter request by 300 ms: one arrival per 300 ms
    // of the window, and each waits for the call in flight to end.
    let mut waits = Vec::new();
    let mut at = 300.0;
    while at < wall {
        waits.push(
            spans
                .iter()
                .find(|(from, to)| at >= *from && at < *to)
                .map(|(_, to)| to - at)
                .unwrap_or(0.0),
        );
        at += 300.0;
    }
    println!(
        "gutter  n={} p50={:.2} p90={:.2} max={:.2} drops(>50ms)={}",
        waits.len(),
        pct(&waits, 0.50),
        pct(&waits, 0.90),
        waits.iter().cloned().fold(0.0, f64::max),
        waits.iter().filter(|w| **w > 50.0).count()
    );

    let stats = indexer::index_stats();
    println!(
        "index   java {} files / {} methods, xml {} files / {} statements, documents={}",
        stats.java_files,
        stats.java_methods,
        stats.xml_files,
        stats.xml_statements,
        stats.documents
    );
    println!(
        "pacing  deferred={} resumed={} pending={}",
        stats.deferred_documents, stats.resumed_documents, stats.pending_documents
    );
    indexer::clear_indexes();
}
