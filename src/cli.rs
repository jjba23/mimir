//! Command line interface: `mimir [--source DIR...] [--out DIR] [--no-video] [--only NAME...] [-j N]`.
//!
//! Pipeline: list project directories → wipe the output directory (with safety checks) → analyze every project in
//! parallel → term statistics → optional videos → cross-project insights → markdown site → HTML on disk.

use std::collections::HashSet;
use std::ffi::OsString;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::Parser;
use rayon::prelude::*;

use crate::model::{Edge, Project};
use crate::{analyze, deep, html, llm, media, render};

/// Marker file that identifies a directory as a previous atlas output (safe to wipe).
pub const MARKER: &str = ".mimir";

/// Parsed command line.
#[derive(Debug, Parser)]
#[command(
    name = "mimir",
    version,
    about = "Analyze projects and generate docs, diagrams, glossary and videos."
)]
pub struct Cli {
    /// One or more directories whose subdirectories are projects (default: ~/Work)
    #[arg(long, num_args = 1.., value_name = "DIR")]
    pub source: Vec<PathBuf>,
    /// Output directory; WIPED at the start of every run
    #[arg(long, default_value = "~/Documents/mimir", value_name = "DIR")]
    pub out: PathBuf,
    /// Skip video generation (much faster)
    #[arg(long)]
    pub no_video: bool,
    /// Never download Mermaid (use a cached copy or the CDN); also enabled by `MIMIR_OFFLINE=1`
    #[arg(long)]
    pub offline: bool,
    /// Analyze only these project directory names
    #[arg(long, num_args = 0.., value_name = "NAME")]
    pub only: Vec<String>,
    /// Ask an OpenAI-compatible model to explain domain terms (needs `MIMIR_LLM_URL`)
    #[arg(long)]
    pub llm: bool,
    /// Parallel workers (default: CPU count)
    #[arg(short = 'j', long, value_name = "N")]
    pub jobs: Option<usize>,
    /// Also write all analyzed projects as JSON to this file (debugging aid)
    #[arg(long, value_name = "FILE")]
    pub dump_json: Option<PathBuf>,
}

/// Expand a leading `~` using `home`.
#[must_use]
pub fn expand_tilde_with(p: &Path, home: Option<&Path>) -> PathBuf {
    match (p.strip_prefix("~"), home) {
        (Ok(rest), Some(h)) => h.join(rest),
        _ => p.to_path_buf(),
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Expand a leading `~` using `$HOME`.
#[must_use]
pub fn expand_tilde(p: &Path) -> PathBuf {
    expand_tilde_with(p, home_dir().as_deref())
}

/// Absolute, `.`/`..`-free path with symlinks resolved as far as the path exists (like Python's `Path.resolve()`).
fn resolve(p: &Path, cwd: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    };
    let mut norm = PathBuf::new();
    for c in abs.components() {
        match c {
            Component::ParentDir => {
                norm.pop();
            }
            Component::CurDir => {}
            other => norm.push(other.as_os_str()),
        }
    }
    let mut existing = norm.clone();
    let mut tail = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name().map(OsString::from) else {
            break;
        };
        tail.push(name);
        existing.pop();
    }
    let mut base = existing.canonicalize().unwrap_or(existing);
    base.extend(tail.iter().rev());
    base
}

/// Delete the previous output so no stale pages survive. Refuses anything that is not clearly an atlas output dir.
///
/// # Errors
/// When `out` is protected (home, root, working directory, a source or a parent of one, or contains one), is a file,
/// or is a non-empty directory that does not look like a previous atlas; or on IO errors.
pub fn clean_output(out: &Path, sources: &[PathBuf]) -> Result<()> {
    let cwd = std::env::current_dir().context("determining the working directory")?;
    let home = home_dir().unwrap_or_else(|| PathBuf::from("/"));
    clean_output_in(out, sources, &home, &cwd)
}

/// [`clean_output`] with explicit home and working directories (testable).
fn clean_output_in(out: &Path, sources: &[PathBuf], home: &Path, cwd: &Path) -> Result<()> {
    let out = resolve(out, cwd);
    let home = resolve(home, cwd);
    let here = resolve(cwd, cwd);
    let srcs: Vec<PathBuf> = sources.iter().map(|s| resolve(s, cwd)).collect();
    let root = out
        .ancestors()
        .last()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let protected = out == root
        || out == home
        || out == here
        || srcs
            .iter()
            .any(|s| *s == out || s.parent() == Some(out.as_path()));
    if protected || srcs.iter().any(|s| s.starts_with(&out)) || here.starts_with(&out) {
        bail!(
            "refusing to clean {}: it contains or equals a source/working directory",
            out.display()
        );
    }
    if out.exists() {
        if !out.is_dir() {
            bail!("{} exists and is not a directory", out.display());
        }
        let looks_like_atlas = out.join(MARKER).exists()
            || (out.join("index.html").exists() && out.join("assets").is_dir());
        let non_empty = std::fs::read_dir(&out)
            .with_context(|| format!("reading {}", out.display()))?
            .next()
            .is_some();
        if non_empty && !looks_like_atlas {
            bail!(
                "refusing to clean {}: it does not look like a mimir output directory \
                 (no {MARKER} marker or index.html + assets/). Pick an empty or previous output dir.",
                out.display()
            );
        }
        std::fs::remove_dir_all(&out).with_context(|| format!("removing {}", out.display()))?;
    }
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let marker = out.join(MARKER);
    std::fs::write(
        &marker,
        "generated by mimir; this directory is wiped on every run\n",
    )
    .with_context(|| format!("writing {}", marker.display()))
}

/// Non-hidden subdirectories of every source, sorted by name, optionally restricted to `only` (empty = all).
/// When several sources contain the same name, the first one wins.
///
/// # Errors
/// When a source directory cannot be read.
pub fn list_project_dirs(sources: &[PathBuf], only: &[String]) -> Result<Vec<PathBuf>> {
    let mut dirs = Vec::new();
    for s in sources {
        for entry in std::fs::read_dir(s)
            .with_context(|| format!("reading source directory {}", s.display()))?
        {
            let path = entry
                .with_context(|| format!("reading {}", s.display()))?
                .path();
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if path.is_dir() && !name.starts_with('.') && (only.is_empty() || only.contains(&name))
            {
                dirs.push(path);
            }
        }
    }
    dirs.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    let mut seen = HashSet::new();
    dirs.retain(|d| seen.insert(d.file_name().map(OsString::from)));
    Ok(dirs)
}

fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| (*s).to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".to_string())
}

/// Analyze every directory in parallel with `jobs` workers. A project whose analysis panics is reported on stderr
/// (`FAILED name`) and skipped. Results keep the order of `dirs`.
pub fn analyze_all<F>(dirs: &[PathBuf], jobs: usize, analyze: F) -> Vec<Project>
where
    F: Fn(&Path, &[String]) -> Project + Sync,
{
    let names: Vec<String> = dirs
        .iter()
        .map(|d| {
            d.file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        })
        .collect();
    let done = AtomicUsize::new(0);
    let total = dirs.len();
    let work = || -> Vec<Option<Project>> {
        dirs.par_iter()
            .zip(names.par_iter())
            .map(|(dir, name)| {
                let result = catch_unwind(AssertUnwindSafe(|| analyze(dir, &names)));
                let i = done.fetch_add(1, Ordering::SeqCst) + 1;
                match result {
                    Ok(p) => {
                        println!("[{i}/{total}] analyzed {name}");
                        Some(p)
                    }
                    Err(e) => {
                        eprintln!("[{i}/{total}] FAILED {name}: {}", panic_message(e.as_ref()));
                        None
                    }
                }
            })
            .collect()
    };
    let results = match rayon::ThreadPoolBuilder::new()
        .num_threads(jobs.max(1))
        .build()
    {
        Ok(pool) => pool.install(work),
        Err(_) => work(),
    };
    results.into_iter().flatten().collect()
}

/// Detach the edges from all projects, keeping only those whose target project was analyzed successfully.
pub fn collect_edges(projects: &mut [Project]) -> Vec<Edge> {
    let known: HashSet<String> = projects.iter().map(|p| p.name.clone()).collect();
    projects
        .iter_mut()
        .flat_map(|p| std::mem::take(&mut p.edges))
        .filter(|e| known.contains(&e.to))
        .collect()
}

/// Parse the command line (including argv[0]).
///
/// # Errors
/// The clap error (also used for `--help` / `--version`).
pub fn parse_args<I: IntoIterator<Item = OsString>>(args: I) -> Result<Cli, clap::Error> {
    Cli::try_parse_from(args)
}

/// Run the CLI with the given arguments (including argv[0]); returns the process exit code.
///
/// # Errors
/// Fails on unrecoverable errors (unwritable output directory, refused clean, ...).
pub fn run<I: IntoIterator<Item = OsString>>(args: I) -> Result<u8> {
    let cli = match parse_args(args) {
        Ok(c) => c,
        Err(e) => {
            e.print().context("printing usage")?;
            return Ok(u8::try_from(e.exit_code()).unwrap_or(2));
        }
    };
    let out = expand_tilde(&cli.out);
    let sources: Vec<PathBuf> = if cli.source.is_empty() {
        vec![expand_tilde(Path::new("~/Work"))]
    } else {
        cli.source.iter().map(|s| expand_tilde(s)).collect()
    };
    let dirs = list_project_dirs(&sources, &cli.only)?;
    if dirs.is_empty() {
        eprintln!("no projects found");
        return Ok(1);
    }
    clean_output(&out, &sources)?;

    let t0 = Instant::now();
    let default_jobs = std::thread::available_parallelism().map_or(4, usize::from);
    let jobs = cli.jobs.unwrap_or(default_jobs).clamp(1, dirs.len());
    let mut projects = analyze_all(&dirs, jobs, analyze::analyze_linked);
    let edges = collect_edges(&mut projects);
    let terms = analyze::term_stats(&projects);
    if let Some(path) = &cli.dump_json {
        let json = serde_json::to_string_pretty(&projects).context("serializing projects")?;
        std::fs::write(path, json).with_context(|| format!("writing {}", path.display()))?;
    }
    let t1 = Instant::now();

    let mut nvid = 0;
    if !cli.no_video {
        println!("rendering videos ...");
        nvid = media::render_videos(&projects, &edges, &terms, &out, jobs);
        if nvid == 0 {
            println!("  (Chrome/ffmpeg unavailable or failed; skipped)");
        }
    }
    let t2 = Instant::now();
    let mut insights = deep::insights(&projects);
    let offline = cli.offline || html::offline();
    insights.llm = llm::enrich(&projects, &terms, cli.llm, offline);
    let site = render::build_site(&projects, &edges, &terms, &insights, nvid > 0);
    html::write_site_opts(&out, &site, &projects, jobs, offline)?;
    let t3 = Instant::now();
    println!(
        "done: {} projects, {} relations, {nvid} videos -> {}/index.html (analyze {:.1}s, video {:.1}s, render {:.1}s, {jobs} workers)",
        projects.len(),
        edges.len(),
        out.display(),
        (t1 - t0).as_secs_f64(),
        (t2 - t1).as_secs_f64(),
        (t3 - t2).as_secs_f64(),
    );
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Cli {
        parse_args(
            std::iter::once("mimir")
                .chain(a.iter().copied())
                .map(OsString::from),
        )
        .unwrap()
    }

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        let home = root.join("home");
        let cwd = root.join("cwd");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        (t, root, home, cwd)
    }

    #[test]
    fn parse_defaults() {
        let c = args(&[]);
        assert!(c.source.is_empty() && c.only.is_empty() && !c.no_video);
        assert_eq!(c.out, PathBuf::from("~/Documents/mimir"));
        assert_eq!(c.jobs, None);
        assert_eq!(c.dump_json, None);
    }

    #[test]
    fn parse_all_options() {
        let c = args(&[
            "--source",
            "a",
            "b",
            "--out",
            "o",
            "--no-video",
            "--only",
            "x",
            "y",
            "-j",
            "3",
            "--dump-json",
            "d.json",
        ]);
        assert_eq!(c.source, [PathBuf::from("a"), PathBuf::from("b")]);
        assert_eq!(c.out, PathBuf::from("o"));
        assert!(c.no_video);
        assert_eq!(c.only, ["x", "y"]);
        assert_eq!(c.jobs, Some(3));
        assert_eq!(c.dump_json, Some(PathBuf::from("d.json")));
        assert_eq!(args(&["--jobs", "7"]).jobs, Some(7));
    }

    #[test]
    fn parse_empty_only_and_errors() {
        assert_eq!(args(&["--only"]).only, [] as [std::string::String; 0]);
        assert!(parse_args(["mimir", "--bogus"].map(OsString::from)).is_err());
        assert!(parse_args(["mimir", "-j", "x"].map(OsString::from)).is_err());
    }

    #[test]
    fn version_flag_reports_version() {
        let e = parse_args(["mimir", "--version"].map(OsString::from)).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::DisplayVersion);
        assert!(e.to_string().contains(env!("CARGO_PKG_VERSION")));
    }

    #[test]
    fn run_help_and_bad_args_exit_codes() {
        assert_eq!(run(["mimir", "--help"].map(OsString::from)).unwrap(), 0);
        assert_eq!(run(["mimir", "--nope"].map(OsString::from)).unwrap(), 2);
    }

    #[test]
    fn tilde_expansion() {
        let h = Path::new("/home/u");
        assert_eq!(
            expand_tilde_with(Path::new("~/Work"), Some(h)),
            PathBuf::from("/home/u/Work")
        );
        assert_eq!(
            expand_tilde_with(Path::new("~"), Some(h)),
            PathBuf::from("/home/u")
        );
        assert_eq!(
            expand_tilde_with(Path::new("/a/~b"), Some(h)),
            PathBuf::from("/a/~b")
        );
        assert_eq!(
            expand_tilde_with(Path::new("~x/y"), Some(h)),
            PathBuf::from("~x/y")
        );
        assert_eq!(
            expand_tilde_with(Path::new("~/Work"), None),
            PathBuf::from("~/Work")
        );
    }

    #[test]
    fn resolve_handles_dotdot_and_missing() {
        let (_t, root, _h, cwd) = setup();
        assert_eq!(
            resolve(Path::new("../cwd/./x/y"), &cwd),
            root.join("cwd/x/y")
        );
        assert_eq!(resolve(Path::new("/"), &cwd), PathBuf::from("/"));
    }

    #[test]
    fn clean_creates_nonexistent_dir_with_marker() {
        let (_t, root, home, cwd) = setup();
        let out = root.join("new/deep/out");
        clean_output_in(&out, &[root.join("src")], &home, &cwd).unwrap();
        assert!(out.join(MARKER).is_file());
    }

    #[test]
    fn clean_accepts_empty_existing_dir() {
        let (_t, root, home, cwd) = setup();
        let out = root.join("out");
        std::fs::create_dir(&out).unwrap();
        clean_output_in(&out, &[], &home, &cwd).unwrap();
        assert!(out.join(MARKER).exists());
    }

    #[test]
    fn clean_wipes_previous_atlas_by_marker() {
        let (_t, root, home, cwd) = setup();
        let out = root.join("out");
        std::fs::create_dir_all(out.join("projects")).unwrap();
        std::fs::write(out.join(MARKER), "x").unwrap();
        std::fs::write(out.join("projects/stale.html"), "x").unwrap();
        clean_output_in(&out, &[], &home, &cwd).unwrap();
        assert!(!out.join("projects").exists());
        assert!(out.join(MARKER).exists());
    }

    #[test]
    fn clean_wipes_previous_atlas_by_index_and_assets() {
        let (_t, root, home, cwd) = setup();
        let out = root.join("out");
        std::fs::create_dir_all(out.join("assets")).unwrap();
        std::fs::write(out.join("index.html"), "x").unwrap();
        clean_output_in(&out, &[], &home, &cwd).unwrap();
        assert!(!out.join("index.html").exists());
    }

    #[test]
    fn clean_refuses_foreign_dir() {
        let (_t, root, home, cwd) = setup();
        let out = root.join("docs");
        std::fs::create_dir(&out).unwrap();
        std::fs::write(out.join("precious.txt"), "x").unwrap();
        let err = clean_output_in(&out, &[], &home, &cwd)
            .unwrap_err()
            .to_string();
        assert!(err.contains("does not look like a mimir"), "{err}");
        assert!(out.join("precious.txt").exists());
        // index.html alone (no assets/) is not enough either
        std::fs::write(out.join("index.html"), "x").unwrap();
        assert!(clean_output_in(&out, &[], &home, &cwd).is_err());
    }

    #[test]
    fn clean_refuses_file() {
        let (_t, root, home, cwd) = setup();
        let f = root.join("file");
        std::fs::write(&f, "x").unwrap();
        assert!(
            clean_output_in(&f, &[], &home, &cwd)
                .unwrap_err()
                .to_string()
                .contains("not a directory")
        );
    }

    #[test]
    fn clean_refuses_source_and_parent_of_source() {
        let (_t, root, home, cwd) = setup();
        let src = root.join("work/projects");
        std::fs::create_dir_all(&src).unwrap();
        let srcs = [src.clone()];
        assert!(clean_output_in(&src, &srcs, &home, &cwd).is_err());
        assert!(clean_output_in(&root.join("work"), &srcs, &home, &cwd).is_err());
        assert!(clean_output_in(&root, &srcs, &home, &cwd).is_err());
        assert!(src.is_dir());
    }

    #[test]
    fn clean_refuses_home_root_and_cwd_and_ancestors() {
        let (_t, root, home, cwd) = setup();
        assert!(clean_output_in(&home, &[], &home, &cwd).is_err());
        assert!(clean_output_in(Path::new("/"), &[], &home, &cwd).is_err());
        assert!(clean_output_in(&cwd, &[], &home, &cwd).is_err());
        assert!(
            clean_output_in(&root, &[], &home, &cwd).is_err(),
            "contains the cwd"
        );
        assert!(clean_output_in(Path::new("."), &[], &home, &cwd).is_err());
    }

    #[test]
    fn clean_allows_dir_inside_a_source() {
        let (_t, root, home, cwd) = setup();
        let src = root.join("src");
        std::fs::create_dir(&src).unwrap();
        let out = src.join("atlas-out");
        clean_output_in(&out, &[src], &home, &cwd).unwrap();
        assert!(out.join(MARKER).exists());
    }

    #[test]
    fn list_dirs_sorted_filtered_and_deduped() {
        let (_t, root, _h, _c) = setup();
        let (a, b) = (root.join("a"), root.join("b"));
        for d in ["a/zeta", "a/alpha", "a/.hidden", "b/mid", "b/alpha"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(a.join("file.txt"), "x").unwrap();
        let dirs = list_project_dirs(&[a.clone(), b.clone()], &[]).unwrap();
        let names: Vec<_> = dirs
            .iter()
            .map(|d| d.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, ["alpha", "mid", "zeta"]);
        assert_eq!(dirs[0], a.join("alpha"), "first source wins");
        let only = list_project_dirs(&[a, b], &["mid".to_string(), "nope".to_string()]).unwrap();
        assert_eq!(only, [root.join("b/mid")]);
        assert!(list_project_dirs(&[root.join("missing")], &[]).is_err());
    }

    #[test]
    fn analyze_all_isolates_panics_and_keeps_order() {
        let dirs: Vec<PathBuf> = ["c", "boom", "a", "b"].iter().map(PathBuf::from).collect();
        let ps = analyze_all(&dirs, 3, |d, names| {
            let name = d.file_name().unwrap().to_str().unwrap();
            assert_eq!(names.len(), 4);
            assert!(name != "boom", "kaboom");
            Project {
                name: name.into(),
                ..Project::default()
            }
        });
        let names: Vec<_> = ps.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["c", "a", "b"]);
    }

    #[test]
    fn edges_to_failed_projects_dropped() {
        let e = |from: &str, to: &str| Edge {
            from: from.into(),
            to: to.into(),
            weight: 1,
            evidence: vec![],
        };
        let mut ps = vec![
            Project {
                name: "a".into(),
                edges: vec![e("a", "b"), e("a", "gone")],
                ..Project::default()
            },
            Project {
                name: "b".into(),
                edges: vec![e("b", "a")],
                ..Project::default()
            },
        ];
        let edges = collect_edges(&mut ps);
        assert_eq!(edges.len(), 2);
        assert!(edges.iter().all(|e| e.to != "gone"));
        assert!(ps.iter().all(|p| p.edges.is_empty()));
    }

    #[test]
    fn run_without_projects_returns_one() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().to_str().unwrap();
        let code = run([
            "mimir",
            "--source",
            src,
            "--out",
            "/nonexistent-never-created/out",
        ]
        .map(OsString::from))
        .unwrap();
        assert_eq!(code, 1);
        assert!(!Path::new("/nonexistent-never-created").exists());
    }
}
