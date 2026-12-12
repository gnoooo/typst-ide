//! Preview pipeline benchmark on a real project.
//!
//! usage: cargo run --release -p core --example bench_preview -- ROOT [REPS]
//!
//! ROOT must contain `main.typ`. Each scenario is repeated REPS times (default
//! 5) and the median wall-clock time is printed, with the size of the payload
//! the webview would receive (JSON, as Tauri serializes it).
//!
//! Scenarios mirror what the app does: the first preview after startup,
//! typing at the start / middle / end of the document, reopening the preview,
//! scrolling to pages not rendered yet, a click in the preview, a PDF export.
//! The "visible" pages are the page under the cursor and its two neighbours.
//!
//! Like the app, pages reference their images by URL (served separately);
//! set `BENCH_INLINE_IMAGES=1` to keep them embedded in base64 instead.

use core::compiler::{
    compile_to_pdf, compile_to_preview_html, preview_pages, resolve_click, set_preview_image_base,
    warm_up,
};
use std::time::Instant;

const VISIBLE_AROUND: usize = 1;

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[v.len() / 2]
}

fn rss_mb() -> f64 {
    status_kb("VmRSS:") / 1024.0
}

fn status_kb(key: &str) -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(key))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok())
        })
        .unwrap_or(0.0)
}

fn peak_rss_mb() -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmHWM:"))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok())
        })
        .map(|kb| kb / 1024.0)
        .unwrap_or(0.0)
}

/// One preview refresh as the app does it: compile (prerendering the visible
/// pages), then fetch the visible pages whose hash the preview does not have.
/// Returns (ms, payload bytes, pages sent, page count, jump page).
fn refresh(
    root: &str,
    src: &str,
    cursor: (u32, u32),
    shown: &mut Vec<String>,
) -> (f64, usize, usize, usize, usize) {
    let t = Instant::now();
    // First pass without prerender to know the cursor page, like the app does
    // after a jump: the preview reports the pages it shows around the target.
    let guess: Vec<usize> = shown_visible(shown, cursor_page_hint(shown));
    let layout = compile_to_preview_html(Some(root), src, Some(cursor), &guess)
        .unwrap_or_else(|e| panic!("compile failed: {}", e[0].message));
    let jump = layout.jump_pos.as_ref().map(|j| j.page - 1).unwrap_or(0);
    let n = layout.page_hashes.len();
    let visible: Vec<usize> =
        (jump.saturating_sub(VISIBLE_AROUND)..=(jump + VISIBLE_AROUND).min(n - 1)).collect();
    let requests: Vec<(usize, String)> = visible
        .iter()
        .filter(|&&i| shown.get(i) != Some(&layout.page_hashes[i]))
        .map(|&i| (i, layout.page_hashes[i].clone()))
        .collect();
    let pages = preview_pages(&requests);
    let ms = t.elapsed().as_secs_f64() * 1000.0;
    let bytes =
        serde_json::to_vec(&layout).unwrap().len() + serde_json::to_vec(&pages).unwrap().len();
    // The preview keeps the hashes of the pages it has; others are placeholders.
    let mut next = vec![String::new(); n];
    for (i, h) in shown.iter().enumerate().take(n) {
        if *h == layout.page_hashes[i] {
            next[i] = h.clone();
        }
    }
    for p in &pages {
        next[p.index] = p.hash.clone();
    }
    *shown = next;
    CURSOR_PAGE.with(|c| c.set(jump));
    LAST_TIMINGS.with(|c| {
        c.set((
            layout.timings.world_ms,
            layout.timings.compile_ms,
            layout.timings.svg_ms,
        ))
    });
    (ms, bytes, pages.len(), n, jump + 1)
}

thread_local! {
    static LAST_TIMINGS: std::cell::Cell<(u64, u64, u64)> = const { std::cell::Cell::new((0, 0, 0)) };
    static CURSOR_PAGE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn cursor_page_hint(_shown: &[String]) -> usize {
    CURSOR_PAGE.with(|c| c.get())
}

fn shown_visible(shown: &[String], page: usize) -> Vec<usize> {
    if shown.is_empty() {
        return Vec::new();
    }
    (page.saturating_sub(VISIBLE_AROUND)..=(page + VISIBLE_AROUND).min(shown.len() - 1)).collect()
}

/// Line index (0-based) of the paragraph closest to `fraction` of the file.
fn paragraph_line(src: &str, fraction: f64) -> usize {
    let lines: Vec<&str> = src.lines().collect();
    let start = (lines.len() as f64 * fraction) as usize;
    (start..lines.len())
        .chain((0..start).rev())
        .find(|&i| lines[i].len() > 200 && lines[i].starts_with(char::is_uppercase))
        .expect("no paragraph line")
}

/// Inserts `word` at the start of line `line`.
fn insert_at_line(src: &str, line: usize, word: &str) -> String {
    let mut out = String::with_capacity(src.len() + word.len());
    for (i, l) in src.split_inclusive('\n').enumerate() {
        if i == line {
            out.push_str(word);
        }
        out.push_str(l);
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let root = std::fs::canonicalize(&args[1]).unwrap();
    let root = root.to_str().unwrap().to_owned();
    let reps: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(5);
    let base = std::fs::read_to_string(format!("{root}/main.typ")).unwrap();
    if std::env::var("BENCH_INLINE_IMAGES").as_deref() != Ok("1") {
        set_preview_image_base("typst-img://localhost/");
    }

    println!("scenario | median ms | payload KB | pages sent | detail");
    println!("---|---|---|---|---");

    let t = Instant::now();
    warm_up();
    println!(
        "startup warm-up (background) | {:.0} | | |",
        t.elapsed().as_secs_f64() * 1000.0
    );

    // First preview: empty preview, cursor at the top.
    let mut shown = Vec::new();
    let (ms, bytes, sent, n, _) = refresh(&root, &base, (1, 1), &mut shown);
    println!(
        "first preview | {ms:.0} | {:.0} | {sent} | {n} pages, rss {:.0} MB",
        bytes as f64 / 1024.0,
        rss_mb()
    );

    for (label, fraction) in [("start", 0.05), ("middle", 0.5), ("end", 0.95)] {
        let line = paragraph_line(&base, fraction);
        // Settle the preview on that position first (like scrolling there).
        let mut shown = Vec::new();
        let mut src = base.clone();
        refresh(&root, &src, (line as u32 + 1, 1), &mut shown);
        let mut times = Vec::new();
        let mut last = (0, 0, 0);
        for r in 0..reps {
            src = insert_at_line(&src, line, if r % 2 == 0 { "ab " } else { "cde " });
            let (ms, bytes, sent, _, page) = refresh(&root, &src, (line as u32 + 1, 1), &mut shown);
            times.push(ms);
            last = (bytes, sent, page);
        }
        println!(
            "typing at {label} | {:.0} | {:.0} | {} | cursor page {}, world/compile/svg ms {:?}, rss {:.0} MB",
            median(times),
            last.0 as f64 / 1024.0,
            last.1,
            last.2,
            LAST_TIMINGS.with(|c| c.get()),
            rss_mb()
        );
    }

    // Typing that leaves a syntax error (unclosed math) half of the time,
    // like typing `$x` before the closing `$`.
    let line = paragraph_line(&base, 0.5);
    let mut times = Vec::new();
    let mut src = base.clone();
    for r in 0..reps * 2 {
        src = insert_at_line(&src, line, if r % 2 == 0 { "$x " } else { "$ " });
        let t = Instant::now();
        let ok =
            compile_to_preview_html(Some(&root), &src, Some((line as u32 + 1, 1)), &[]).is_ok();
        if !ok {
            times.push(t.elapsed().as_secs_f64() * 1000.0);
        }
    }
    println!(
        "typing, compile with a syntax error | {:.0} | | | rss {:.0} MB",
        median(times),
        rss_mb()
    );

    // Reopening the preview (new window / reload): nothing is shown yet.
    let line = paragraph_line(&base, 0.5);
    let mut times = Vec::new();
    let mut last = (0, 0);
    for _ in 0..reps {
        let mut shown = Vec::new();
        let (ms, bytes, sent, _, _) = refresh(&root, &base, (line as u32 + 1, 1), &mut shown);
        times.push(ms);
        last = (bytes, sent);
    }
    println!(
        "reopen preview (same source) | {:.0} | {:.0} | {} |",
        median(times),
        last.0 as f64 / 1024.0,
        last.1
    );

    // Scrolling: fetch 3 pages never rendered so far.
    let Ok(layout) = compile_to_preview_html(Some(&root), &base, None, &[]) else {
        panic!("compile failed")
    };
    let n = layout.page_hashes.len();
    let mut times = Vec::new();
    let mut bytes = 0;
    for r in 0..reps {
        let first = (n / 3 + r * 7) % (n - 3);
        let req: Vec<(usize, String)> = (first..first + 3)
            .map(|i| (i, layout.page_hashes[i].clone()))
            .collect();
        let t = Instant::now();
        let pages = preview_pages(&req);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        bytes = serde_json::to_vec(&pages).unwrap().len();
    }
    println!(
        "scroll to 3 unrendered pages | {:.1} | {:.0} | 3 |",
        median(times),
        bytes as f64 / 1024.0
    );

    let mut times = Vec::new();
    for _ in 0..reps {
        let t = Instant::now();
        let hit = resolve_click(Some(&root), &base, n / 2, 200.0, 400.0);
        times.push(t.elapsed().as_secs_f64() * 1000.0);
        assert!(hit.is_some() || n < 2);
    }
    println!("click in preview | {:.1} | | |", median(times));

    let mut times = Vec::new();
    let mut size = 0;
    for _ in 0..reps.min(3) {
        let t = Instant::now();
        size = compile_to_pdf(Some(&root), &base, &Default::default())
            .unwrap()
            .len();
        times.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    println!(
        "pdf export | {:.0} | | | {:.1} MB",
        median(times),
        size as f64 / 1048576.0
    );
    println!("\npeak RSS: {:.0} MB", peak_rss_mb());
}
