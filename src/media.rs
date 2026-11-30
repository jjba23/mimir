//! Slide-based explainer videos: HTML slides → headless Chrome screenshots → ffmpeg.
//!
//! Port of `workatlas/media.py`. Every video is built in its own temporary directory with its own Chrome profile, so
//! videos can be rendered in parallel. Failures (no Chrome, Chrome crashes, ffmpeg errors) never panic: a video that
//! cannot be produced is simply not counted.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use rayon::prelude::*;

use crate::html::escape;
use crate::model::{Edge, Project, Terms};
use crate::render::{KINDS, concepts, kind_label, svg_language_bar, svg_system};
use crate::textutil::prefix;

/// Well-known Chrome-family binaries on macOS, tried in order before `$PATH`.
pub const CHROME_CANDIDATES: [&str; 3] = [
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
];

/// Maximum Chrome processes running at once (Chrome is heavy).
const MAX_VIDEO_THREADS: usize = 4;
/// Give up on a single screenshot after this long.
const SHOT_TIMEOUT: Duration = Duration::from_secs(60);
/// Give up on the ffmpeg encode after this long.
const FFMPEG_TIMEOUT: Duration = Duration::from_secs(120);

const SLIDE_HEAD: &str = "<!doctype html><meta charset=utf-8><style>
html,body{margin:0;width:1280px;height:720px;overflow:hidden;font-family:-apple-system,Helvetica,Arial,sans-serif;color:#e2e8f0;
background:radial-gradient(circle at 20% 10%,#312e81,#0b1120 60%)}
.s{padding:56px 72px;box-sizing:border-box;height:720px}h1{font-size:56px;margin:0 0 8px;background:linear-gradient(90deg,#818cf8,#f472b6);
-webkit-background-clip:text;color:transparent}h2{font-size:38px;margin:0 0 24px;color:#a5b4fc}p,li{font-size:26px;line-height:1.45;color:#cbd5e1}
.k{display:inline-block;margin:6px 10px 6px 0;padding:8px 18px;border-radius:999px;background:#1e293b;border:1px solid #334155;font-size:22px}
.big{font-size:84px;font-weight:700;color:#fff}.row{display:flex;gap:56px}.foot{position:absolute;bottom:24px;right:40px;color:#64748b;font-size:18px}
svg{max-width:100%;max-height:560px}</style><body><div class=s>";
const SLIDE_TAIL: &str = "</div><div class=foot>Work Atlas</div></body>";

/// One slide: HTML body and how many seconds it stays on screen.
pub type Slide = (String, f64);

/// Full HTML document of a slide with the given body.
#[must_use]
pub fn slide_html(body: &str) -> String {
    format!("{SLIDE_HEAD}{body}{SLIDE_TAIL}")
}

/// `1234567` → `1,234,567`.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Locate `name` on `$PATH`.
fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Path of a usable Chrome/Edge/Chromium binary, if any.
pub fn find_chrome() -> Option<PathBuf> {
    CHROME_CANDIDATES
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
        .or_else(|| which("google-chrome"))
        .or_else(|| which("chromium"))
}

/// Whether both Chrome and ffmpeg are installed.
#[must_use]
pub fn available() -> bool {
    find_chrome().is_some() && which("ffmpeg").is_some()
}

/// Run `cmd` to completion with a timeout, discarding its output; kills it on timeout.
///
/// Returns `Ok(true)` on a successful exit, `Ok(false)` on failure or timeout.
///
/// # Errors
/// Fails when the process cannot be spawned (e.g. the binary is missing) or waited on.
pub fn run_with_timeout(cmd: &mut Command, timeout: Duration) -> Result<bool> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("spawning process")?;
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().context("waiting for process")? {
            return Ok(status.success());
        }
        if start.elapsed() > timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

/// A uniquely named temporary directory that is removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self> {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!(
            "workatlas-{}-{nanos}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        Ok(Self(dir))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Screenshot an HTML document with headless Chrome into `png`; `tmp` holds the page and the Chrome profile.
///
/// # Errors
/// Fails when the page cannot be written or Chrome cannot be started; a Chrome crash or timeout is not an error
/// here (the caller checks that `png` exists).
pub fn shot(chrome: &Path, html: &str, png: &Path, tmp: &Path) -> Result<()> {
    let stem = png.file_stem().and_then(|s| s.to_str()).unwrap_or("slide");
    let page = tmp.join(format!("{stem}.html"));
    std::fs::write(&page, html).with_context(|| format!("writing {}", page.display()))?;
    let mut cmd = Command::new(chrome);
    cmd.args([
        "--headless=new",
        "--disable-gpu",
        "--hide-scrollbars",
        "--window-size=1280,720",
    ])
    .arg(format!("--user-data-dir={}", tmp.join("profile").display()))
    .arg(format!("--screenshot={}", png.display()))
    .arg(format!("file://{}", page.display()));
    run_with_timeout(&mut cmd, SHOT_TIMEOUT)?;
    Ok(())
}

/// Contents of the ffmpeg concat list: each image with its duration; the last image is repeated without one
/// (ffmpeg ignores the duration of the final entry otherwise).
#[must_use]
pub fn concat_list(frames: &[(PathBuf, f64)]) -> String {
    let mut lines: Vec<String> = frames
        .iter()
        .map(|(p, d)| format!("file '{}'\nduration {d:.1}", p.display()))
        .collect();
    if let Some((last, _)) = frames.last() {
        lines.push(format!("file '{}'", last.display()));
    }
    lines.join("\n")
}

fn try_make_video(slides: &[Slide], out: &Path, chrome: &Path) -> Result<()> {
    if slides.is_empty() {
        bail!("no slides");
    }
    let tmp = TempDir::new()?;
    let mut frames = Vec::with_capacity(slides.len());
    for (i, (body, dur)) in slides.iter().enumerate() {
        let png = tmp.0.join(format!("s{i:02}.png"));
        shot(chrome, &slide_html(body), &png, &tmp.0)?;
        if !png.exists() {
            bail!("chrome produced no screenshot for slide {i}");
        }
        frames.push((png, *dur));
    }
    let list = tmp.0.join("list.txt");
    std::fs::write(&list, concat_list(&frames))
        .with_context(|| format!("writing {}", list.display()))?;
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let mut cmd = Command::new("ffmpeg");
    cmd.args([
        "-y",
        "-loglevel",
        "error",
        "-f",
        "concat",
        "-safe",
        "0",
        "-i",
    ])
    .arg(&list)
    .args(["-vf", "fps=25,format=yuv420p", "-c:v", "libx264"])
    .arg(out);
    if run_with_timeout(&mut cmd, FFMPEG_TIMEOUT)? {
        Ok(())
    } else {
        bail!("ffmpeg failed")
    }
}

/// Build one video from slides; `false` when Chrome or ffmpeg fail (never panics).
#[must_use]
pub fn make_video(slides: &[Slide], out: &Path, chrome: &Path) -> bool {
    try_make_video(slides, out, chrome).is_ok()
}

/// Slides describing one project.
#[must_use]
pub fn project_slides(p: &Project) -> Vec<Slide> {
    let summary = p
        .meta
        .description
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or(&p.meta.readme_summary);
    let desc = escape(&prefix(summary, 260));
    let s1 = format!(
        "<h1>{}</h1><h2>{}</h2><p>{desc}</p><div class=row><div><div class=big>{}</div><p>lines of code</p></div>\
         <div><div class=big>{}</div><p>classes</p></div><div><div class=big>{}</div><p>API operations</p></div></div>",
        escape(&p.name),
        kind_label(&p.kind),
        thousands(p.loc_total()),
        p.classes.len(),
        p.endpoints.len()
    );
    let tech = tech_chips(p.notable_deps.iter().chain(&p.tags).take(14));
    let s2 = format!(
        "<h2>Technology</h2>{tech}<div style='margin-top:40px'>{}</div>",
        svg_language_bar(p).replace("#888", "#cbd5e1")
    );
    let mut slides = vec![(s1, 5.0), (s2, 5.0)];
    let cs = concepts(p, 8);
    if !cs.is_empty() {
        let mut items = String::new();
        for c in &cs {
            let doc = escape(&prefix(&c.doc, 90));
            let _ = write!(
                items,
                "<li><b>{}</b> — {}</li>",
                escape(&c.name),
                if doc.is_empty() { "…" } else { &doc }
            );
        }
        slides.push((format!("<h2>Domain concepts</h2><ul>{items}</ul>"), 7.0));
    }
    let mut extra = String::new();
    for (label, list) in [("Kafka", &p.topics), ("MongoDB", &p.collections)] {
        if !list.is_empty() {
            let names = list.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
            let _ = write!(extra, "<p>{label}: {}</p>", escape(&names));
        }
    }
    if !extra.is_empty() {
        slides.push((format!("<h2>Data & messaging</h2>{extra}"), 4.0));
    }
    slides
}

/// `<span class=k>…</span>` chips for the given (escaped here) labels.
fn tech_chips<'a>(labels: impl Iterator<Item = &'a String>) -> String {
    labels.fold(String::new(), |mut acc, t| {
        let _ = write!(acc, "<span class=k>{}</span>", escape(t));
        acc
    })
}

/// Slides for the portfolio overview video.
pub fn overview_slides(projects: &[Project], edges: &[Edge], terms: &Terms) -> Vec<Slide> {
    let mut top: Vec<_> = terms.iter().collect();
    top.sort_by_key(|(_, st)| std::cmp::Reverse(st.score));
    let chips = tech_chips(top.iter().take(14).map(|(t, _)| *t));
    let mut kinds = String::new();
    for k in KINDS {
        let n = projects.iter().filter(|p| p.kind == k).count();
        if n > 0 {
            let _ = write!(kinds, "<li>{}: {n}</li>", kind_label(k));
        }
    }
    let loc: usize = projects.iter().map(Project::loc_total).sum();
    vec![
        (
            format!(
                "<h1>Work Atlas</h1><h2>{} projects · {} lines of code</h2><ul>{kinds}</ul>",
                projects.len(),
                thousands(loc)
            ),
            5.0,
        ),
        (
            format!("<h2>System map</h2>{}", svg_system(projects, edges)),
            7.0,
        ),
        (format!("<h2>The domain in words</h2>{chips}"), 6.0),
    ]
}

/// Render an overview video and one per project into `out/videos`; returns how many videos were produced
/// (0 when Chrome/ffmpeg are unavailable).
#[must_use]
pub fn render_videos(
    projects: &[Project],
    edges: &[Edge],
    terms: &Terms,
    out: &Path,
    jobs: usize,
) -> usize {
    let Some(chrome) = find_chrome() else {
        return 0;
    };
    if which("ffmpeg").is_none() {
        return 0;
    }
    let videos = out.join("videos");
    let mut tasks: Vec<(Vec<Slide>, PathBuf)> = vec![(
        overview_slides(projects, edges, terms),
        videos.join("overview.mp4"),
    )];
    tasks.extend(
        projects
            .iter()
            .map(|p| (project_slides(p), videos.join(format!("{}.mp4", p.name)))),
    );
    // each task is a series of Chrome/ffmpeg subprocesses, so threads parallelise well; Chrome is heavy, so cap the pool
    let threads = jobs.clamp(1, MAX_VIDEO_THREADS);
    let run = || {
        tasks
            .par_iter()
            .filter(|(slides, path)| make_video(slides, path, &chrome))
            .count()
    };
    match rayon::ThreadPoolBuilder::new().num_threads(threads).build() {
        Ok(pool) => pool.install(run),
        Err(_) => tasks
            .iter()
            .filter(|(slides, path)| make_video(slides, path, &chrome))
            .count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::TermStat;

    #[test]
    fn slide_document_wraps_body() {
        let h = slide_html("<h1>x</h1>");
        assert!(h.starts_with("<!doctype html><meta charset=utf-8><style>"));
        assert!(h.contains("html,body{margin:0;width:1280px"));
        assert!(h.contains("<div class=s><h1>x</h1></div><div class=foot>Work Atlas</div>"));
    }

    #[test]
    fn thousands_separator() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn concat_list_repeats_last_frame() {
        let l = concat_list(&[
            (PathBuf::from("/t/a.png"), 5.0),
            (PathBuf::from("/t/b.png"), 7.5),
        ]);
        assert_eq!(
            l,
            "file '/t/a.png'\nduration 5.0\nfile '/t/b.png'\nduration 7.5\nfile '/t/b.png'"
        );
        assert_eq!(concat_list(&[]), "");
    }

    #[test]
    fn temp_dirs_are_unique_and_removed() {
        let (a, b) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        assert_ne!(a.0, b.0);
        let p = a.0.clone();
        assert!(p.is_dir());
        drop(a);
        assert!(!p.exists());
    }

    #[test]
    fn timeout_kills_slow_process() {
        let mut c = Command::new("sleep");
        c.arg("5");
        let t = Instant::now();
        assert!(!run_with_timeout(&mut c, Duration::from_millis(100)).unwrap());
        assert!(t.elapsed() < Duration::from_secs(3));
        assert!(run_with_timeout(&mut Command::new("true"), Duration::from_secs(5)).unwrap());
        assert!(!run_with_timeout(&mut Command::new("false"), Duration::from_secs(5)).unwrap());
    }

    #[test]
    fn missing_binary_is_error_not_panic() {
        let mut c = Command::new("/nonexistent/definitely-missing-binary");
        assert!(run_with_timeout(&mut c, Duration::from_secs(1)).is_err());
    }

    #[test]
    fn make_video_with_broken_chrome_does_not_panic() {
        let dir = std::env::temp_dir().join(format!("wa-media-test-{}", std::process::id()));
        assert!(!make_video(
            &[("<p>x</p>".into(), 1.0)],
            &dir.join("v.mp4"),
            Path::new("/nonexistent/chrome")
        ));
        assert!(!make_video(
            &[],
            &dir.join("v.mp4"),
            Path::new("/nonexistent/chrome")
        ));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn terms_sorted_by_score_in_overview_and_escaped() {
        // overview_slides calls render::svg_system (stub in isolated builds), so only the pure helpers are covered here
        let mut terms = Terms::new();
        terms.insert(
            "a<b".into(),
            TermStat {
                score: 9,
                ..TermStat::default()
            },
        );
        let mut top: Vec<_> = terms.iter().collect();
        top.sort_by_key(|(_, s)| std::cmp::Reverse(s.score));
        assert_eq!(escape(top[0].0), "a&lt;b");
    }
}
