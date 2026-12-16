//! The comment ratchet: code comments are banned, and files that still have
//! some may only lose them.
//!
//! Doc comments (`///`, `//!`, `/** */`, `/*! */`) are API documentation and
//! aren't counted. Every other comment line in Rust, TOML and YAML files is.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use ra_ap_rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};

/// One line of a code comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentLine {
    /// The 1-based line number.
    pub line: usize,
    /// The line's text, trimmed.
    pub text: String,
}

/// The comment lines of a file, or `None` if the file type isn't checked.
#[must_use]
pub fn comment_lines(path: &str, source: &str) -> Option<Vec<CommentLine>> {
    let extension = path.rsplit_once('.').map(|(_, ext)| ext);
    match extension {
        Some("rs") => Some(rust_comment_lines(source)),
        Some("toml" | "yml" | "yaml") => Some(hash_comment_lines(source)),
        _ => None,
    }
}

fn rust_comment_lines(source: &str) -> Vec<CommentLine> {
    let mut lines = Vec::new();
    let mut offset = 0;
    for token in tokenize(source, FrontmatterAllowed::No) {
        let len = usize::try_from(token.len).unwrap_or(usize::MAX);
        let end = offset + len;
        let is_code_comment = matches!(
            token.kind,
            TokenKind::LineComment { doc_style: None }
                | TokenKind::BlockComment {
                    doc_style: None,
                    ..
                }
        );
        if is_code_comment {
            let first_line = source[..offset].matches('\n').count() + 1;
            for (i, text) in source[offset..end].lines().enumerate() {
                lines.push(CommentLine {
                    line: first_line + i,
                    text: text.trim().to_owned(),
                });
            }
        }
        offset = end;
    }
    lines
}

/// Full-line `#` comments. A `#` after a value on the same line isn't seen.
fn hash_comment_lines(source: &str) -> Vec<CommentLine> {
    source
        .lines()
        .enumerate()
        .filter(|(_, text)| text.trim_start().starts_with('#'))
        .map(|(i, text)| CommentLine {
            line: i + 1,
            text: text.trim().to_owned(),
        })
        .collect()
}

/// Comment line counts per file path.
pub type Counts = BTreeMap<String, usize>;

/// A baseline file that doesn't parse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadBaseline {
    /// The 1-based line that doesn't parse.
    pub line: usize,
}

/// Parses a baseline: one `<count> <path>` per line.
///
/// # Errors
///
/// Returns [`BadBaseline`] for a line that isn't a count, a space and a path.
pub fn parse_baseline(text: &str) -> Result<Counts, BadBaseline> {
    let mut counts = Counts::new();
    for (i, line) in text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty())
    {
        let parsed = line
            .split_once(' ')
            .and_then(|(count, path)| Some((count.parse::<usize>().ok()?, path)));
        let Some((count, path)) = parsed else {
            return Err(BadBaseline { line: i + 1 });
        };
        let _previous = counts.insert(path.to_owned(), count);
    }
    Ok(counts)
}

/// Writes a baseline holding every file that still has comments.
#[must_use]
pub fn format_baseline(counts: &Counts) -> String {
    let mut out = String::new();
    for (path, count) in counts.iter().filter(|(_, count)| **count > 0) {
        let _infallible = writeln!(out, "{count} {path}");
    }
    out
}

/// How one file differs from the baseline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Drift {
    /// More comment lines than the baseline allows.
    Grew {
        /// The file.
        path: String,
        /// Lines the baseline allows.
        allowed: usize,
        /// Lines it has.
        found: usize,
    },
    /// Fewer comment lines than the baseline: lock in the progress.
    Shrank {
        /// The file.
        path: String,
        /// Lines the baseline allows.
        allowed: usize,
        /// Lines it has.
        found: usize,
    },
}

/// Every difference between the baseline and the current counts, by path.
#[must_use]
pub fn compare(baseline: &Counts, current: &Counts) -> Vec<Drift> {
    let paths: std::collections::BTreeSet<&String> =
        baseline.keys().chain(current.keys()).collect();
    paths
        .into_iter()
        .filter_map(|path| {
            let allowed = baseline.get(path).copied().unwrap_or(0);
            let found = current.get(path).copied().unwrap_or(0);
            let path = path.clone();
            match found.cmp(&allowed) {
                std::cmp::Ordering::Greater => Some(Drift::Grew {
                    path,
                    allowed,
                    found,
                }),
                std::cmp::Ordering::Less => Some(Drift::Shrank {
                    path,
                    allowed,
                    found,
                }),
                std::cmp::Ordering::Equal => None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(path: &str, source: &str) -> Vec<usize> {
        comment_lines(path, source)
            .expect("checked file type")
            .into_iter()
            .map(|c| c.line)
            .collect()
    }

    #[test]
    fn rust_line_and_block_comments_count_per_line() {
        let source = "fn a() {} // trailing\n// own line\n/* one\n   two */\nfn b() {}\n";

        assert_eq!(lines("x.rs", source), [1, 2, 3, 4]);
    }

    #[test]
    fn rust_doc_comments_are_not_counted() {
        let source = "//! crate docs\n/// item docs\n/** block docs */\nfn a() {}\n//// four slashes is a plain comment\n";

        assert_eq!(lines("x.rs", source), [5]);
    }

    #[test]
    fn comment_markers_inside_strings_are_not_comments() {
        let source = "const A: &str = \"http://x // y /* z */\";\nconst B: &str = r#\"// raw\"#;\nconst C: char = '/';\n";

        assert_eq!(lines("x.rs", source), Vec::<usize>::new());
    }

    #[test]
    fn toml_and_yaml_count_full_line_hash_comments() {
        let source = "# top\n[a]\nb = \"#not\"\n  # indented\n";

        assert_eq!(lines("Cargo.toml", source), [1, 4]);
        assert_eq!(lines("ci.yml", source), [1, 4]);
    }

    #[test]
    fn other_files_are_not_checked() {
        assert_eq!(comment_lines("README.md", "# Title"), None);
        assert_eq!(comment_lines("Cargo.lock", "# generated"), None);
    }

    #[test]
    fn baselines_round_trip_and_drop_clean_files() {
        let counts = Counts::from([("a.rs".to_owned(), 2), ("b c.rs".to_owned(), 0)]);

        let text = format_baseline(&counts);

        assert_eq!(text, "2 a.rs\n");
        assert_eq!(
            parse_baseline(&text),
            Ok(Counts::from([("a.rs".to_owned(), 2)]))
        );
        assert_eq!(
            parse_baseline("2 a.rs\nnope\n"),
            Err(BadBaseline { line: 2 })
        );
    }

    #[test]
    fn growth_and_shrinkage_are_both_drift() {
        let baseline = Counts::from([("old.rs".to_owned(), 3), ("gone.rs".to_owned(), 1)]);
        let current = Counts::from([("old.rs".to_owned(), 2), ("new.rs".to_owned(), 1)]);

        let drift = compare(&baseline, &current);

        assert_eq!(
            drift,
            [
                Drift::Shrank {
                    path: "gone.rs".into(),
                    allowed: 1,
                    found: 0
                },
                Drift::Grew {
                    path: "new.rs".into(),
                    allowed: 0,
                    found: 1
                },
                Drift::Shrank {
                    path: "old.rs".into(),
                    allowed: 3,
                    found: 2
                },
            ]
        );
        assert!(compare(&current, &current).is_empty());
    }
}
