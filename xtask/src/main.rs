//! `cargo xtask comments [--list | --update]`: the comment ratchet.
//!
//! - no flag: fail if any file's comment lines differ from the baseline;
//! - `--list`: print every comment line as `path:line: text`;
//! - `--update`: lower the baseline to the current counts, refusing growth;
//! - `--init`: write the first baseline, allowing today's comments.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use xtask::comments::{self, Counts, Drift};

const BASELINE: &str = "xtask/comment-baseline.txt";
const SKIPPED_DIRS: [&str; 2] = [".agents/", ".kiro/"];

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match args.as_slice() {
        ["comments"] => check(),
        ["comments", "--list"] => list(),
        ["comments", "--update"] => update(),
        ["comments", "--init"] => init(),
        _ => Err("usage: cargo xtask comments [--list | --update | --init]".to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}

/// Tracked and new, unignored files.
fn files(root: &Path) -> Result<Vec<String>, String> {
    let output = Command::new("git")
        .args(["ls-files", "--cached", "--others", "--exclude-standard"])
        .current_dir(root)
        .output()
        .map_err(|err| format!("cannot run git: {err}"))?;
    if !output.status.success() {
        return Err(format!(
            "git ls-files failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|path| !SKIPPED_DIRS.iter().any(|dir| path.starts_with(dir)))
        .filter(|path| root.join(path).is_file())
        .map(str::to_owned)
        .collect())
}

fn scan(root: &Path) -> Result<Vec<(String, Vec<comments::CommentLine>)>, String> {
    let mut found = Vec::new();
    for path in files(root)? {
        let Ok(source) = std::fs::read_to_string(root.join(&path)) else {
            continue;
        };
        if let Some(lines) = comments::comment_lines(&path, &source) {
            found.push((path, lines));
        }
    }
    Ok(found)
}

fn counts(scanned: &[(String, Vec<comments::CommentLine>)]) -> Counts {
    scanned
        .iter()
        .map(|(path, lines)| (path.clone(), lines.len()))
        .collect()
}

fn baseline(root: &Path) -> Result<Counts, String> {
    let text = match std::fs::read_to_string(root.join(BASELINE)) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("cannot read {BASELINE}: {err}")),
    };
    comments::parse_baseline(&text)
        .map_err(|bad| format!("{BASELINE}:{}: expected `<count> <path>`", bad.line))
}

fn list() -> Result<(), String> {
    let root = root();
    for (path, lines) in scan(&root)? {
        for line in lines {
            println!("{path}:{}: {}", line.line, line.text);
        }
    }
    Ok(())
}

fn check() -> Result<(), String> {
    let root = root();
    let scanned = scan(&root)?;
    let drift = comments::compare(&baseline(&root)?, &counts(&scanned));
    if drift.is_empty() {
        return Ok(());
    }
    let mut report = String::from("comment ratchet failed: code comments are banned\n");
    for item in &drift {
        match item {
            Drift::Grew {
                path,
                allowed,
                found,
            } => {
                report.push_str(&format!(
                    "\n{path}: {found} comment lines, {allowed} allowed. Remove these:\n"
                ));
                let lines = scanned
                    .iter()
                    .find(|(p, _)| p == path)
                    .map(|(_, lines)| lines.as_slice())
                    .unwrap_or_default();
                for line in lines {
                    report.push_str(&format!("  {path}:{}: {}\n", line.line, line.text));
                }
            }
            Drift::Shrank {
                path,
                allowed,
                found,
            } => report.push_str(&format!(
                "\n{path}: {found} comment lines, down from {allowed}. Lock it in with `cargo xtask comments --update`.\n"
            )),
        }
    }
    Err(report)
}

fn update() -> Result<(), String> {
    let root = root();
    let current = counts(&scan(&root)?);
    let grew: Vec<String> = comments::compare(&baseline(&root)?, &current)
        .into_iter()
        .filter_map(|drift| match drift {
            Drift::Grew { path, .. } => Some(path),
            Drift::Shrank { .. } => None,
        })
        .collect();
    if !grew.is_empty() {
        return Err(format!(
            "the baseline only goes down; these files gained comments: {}",
            grew.join(", ")
        ));
    }
    std::fs::write(root.join(BASELINE), comments::format_baseline(&current))
        .map_err(|err| format!("cannot write {BASELINE}: {err}"))
}

fn init() -> Result<(), String> {
    let root = root();
    if root.join(BASELINE).exists() {
        return Err(format!(
            "{BASELINE} exists; use `cargo xtask comments --update`"
        ));
    }
    let current = counts(&scan(&root)?);
    std::fs::write(root.join(BASELINE), comments::format_baseline(&current))
        .map_err(|err| format!("cannot write {BASELINE}: {err}"))
}
