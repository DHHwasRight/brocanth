//! `brocanth.lock`: what the generator wrote into each file of the
//! developer's (`docs/module-versions.md`, §3.2).
//!
//! `brocanth add` and `brocanth remove` rewrite a file of the developer's
//! only while nobody has edited it. Without a record, "unedited" can only
//! mean "holds what the installed generator writes", and after a brocanth
//! that changed a template every untouched file reads as edited. The lock
//! records the hash of the text the generator wrote last time, so a file
//! that still holds it is unedited, whichever generator wrote it.
//!
//! * One row per **theirs** file ([`listed`]). Owned files carry their own
//!   digest; shared files are add-only; `migrations/mod.rs` belongs to the
//!   `migrate` tool.
//! * The hash is of the **generator's** text, never of the developer's
//!   (MV5): a file written with a `--<module>.<option>` choice records the
//!   text without it, so the choice reads as an edit and is kept.
//! * The hash is [`owned::digest`], FNV-1a 64 (MV6).
//!
//! The file is owned: a header, and a digest line at the bottom.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use toml_edit::DocumentMut;

use crate::owned::{self, Kind};
use crate::ui::Diagnostic;

/// Where the lock lives, beside `brocanth.toml`.
pub const PATH: &str = "brocanth.lock";

/// The version of the lock's own layout.
const FORMAT: i64 = 1;

/// What the generator wrote into one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    /// [`hash`] of the generator's text.
    pub hash: String,
    /// The modules that wrote into the file: `brocanth` for the core, then
    /// each module whose absence changes the file.
    pub by: Vec<String>,
}

/// The whole lock.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Lock {
    /// The CLI version, and the commit it was built from when known.
    pub generator: String,
    /// One row per file of the developer's that the generator wrote.
    pub files: BTreeMap<String, Row>,
    /// Manual steps nobody has marked done, by `<module>@<revision>`.
    /// Always empty until `brocanth upgrade` (phase 4) writes them; `add`
    /// and `remove` carry the rows over.
    pub pending: BTreeMap<String, String>,
}

/// `0.1.0+ddf45a7a`: this CLI's version and the commit it was built from.
/// The version alone where the commit is left out (a golden).
pub fn generator() -> String {
    match crate::COMMIT {
        Some(commit) => format!("{}+{commit}", env!("CARGO_PKG_VERSION")),
        None => env!("CARGO_PKG_VERSION").to_string(),
    }
}

/// Whether the lock has a row for `path`: a file of the developer's, and
/// not the migration list.
pub fn listed(path: &str) -> bool {
    owned::kind(path) == Kind::Theirs && path != owned::MIGRATOR
}

/// The hash the lock records for `text`.
pub fn hash(text: &str) -> String {
    owned::digest(text)
}

impl Lock {
    /// The lock as text, without its header and digest (`owned::stamp`
    /// adds them).
    pub fn render(&self) -> String {
        let mut out = format!(
            "format = {FORMAT}\ngenerator = {}\n\n[files]\n",
            brocanth_scaffold::toml_string(&self.generator)
        );
        for (path, row) in &self.files {
            let by: Vec<String> = row
                .by
                .iter()
                .map(|m| brocanth_scaffold::toml_string(m))
                .collect();
            out.push_str(&format!(
                "{} = {{ hash = \"{}\", by = [{}] }}\n",
                brocanth_scaffold::toml_string(path),
                row.hash,
                by.join(", ")
            ));
        }
        out.push_str("\n[pending]\n");
        for (step, what) in &self.pending {
            out.push_str(&format!(
                "{} = {}\n",
                brocanth_scaffold::toml_string(step),
                brocanth_scaffold::toml_string(what)
            ));
        }
        out
    }

    /// The lock in `text`, stamped or not.
    pub fn parse(text: &str) -> Result<Self, Vec<Diagnostic>> {
        let wrong = |what: String| {
            vec![Diagnostic::error("brocanth.lock", what)
                .at(PATH)
                .help("`brocanth add` and `brocanth remove` write this file; restore it from version control")]
        };
        let doc: DocumentMut = text.parse().map_err(|e| wrong(format!("{e}")))?;
        match doc.get("format").and_then(|f| f.as_integer()) {
            Some(FORMAT) => {}
            Some(n) => {
                return Err(vec![Diagnostic::error(
                    "brocanth.lock",
                    format!("brocanth.lock is format {n}, and this brocanth reads format {FORMAT}"),
                )
                .at(PATH)
                .help("install the brocanth that wrote this project, or a newer one")])
            }
            None => return Err(wrong("no `format`".to_string())),
        }
        let generator = doc
            .get("generator")
            .and_then(|g| g.as_str())
            .unwrap_or_default()
            .to_string();
        let mut files = BTreeMap::new();
        if let Some(table) = doc.get("files").and_then(|t| t.as_table_like()) {
            for (path, item) in table.iter() {
                let hash = item
                    .get("hash")
                    .and_then(|h| h.as_str())
                    .ok_or_else(|| wrong(format!("`[files] \"{path}\"` has no `hash`")))?
                    .to_string();
                let by = item
                    .get("by")
                    .and_then(|b| b.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                files.insert(path.to_string(), Row { hash, by });
            }
        }
        let mut pending = BTreeMap::new();
        if let Some(table) = doc.get("pending").and_then(|t| t.as_table_like()) {
            for (step, item) in table.iter() {
                let what = item
                    .as_str()
                    .ok_or_else(|| wrong(format!("`[pending] \"{step}\"` is not a string")))?;
                pending.insert(step.to_string(), what.to_string());
            }
        }
        Ok(Self {
            generator,
            files,
            pending,
        })
    }

    /// The lock of the project at `root` and its text, or `None` for a
    /// project from before the lock.
    pub fn read(root: &Path) -> Result<Option<(String, Self)>, Vec<Diagnostic>> {
        let full = root.join(PATH);
        let text = match std::fs::read_to_string(&full) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(vec![Diagnostic::error(
                    "read",
                    format!("cannot read {}: {e}", full.display()),
                )
                .help("check that you can read the file")])
            }
        };
        let lock = Self::parse(&text)?;
        Ok(Some((text, lock)))
    }

    /// Whether `current` is what the generator wrote into `path`: `None`
    /// when the lock has no row for it.
    pub fn unedited(&self, path: &str, current: &str) -> Option<bool> {
        self.files.get(path).map(|row| row.hash == hash(current))
    }

    /// The lock after a command, from the one before it (`None` for a
    /// project from before the lock) and the `fresh` lock of the new
    /// generation.
    ///
    /// `written` holds the paths the command wrote, and `after` reads the
    /// text a path holds once the command is done (`None`: absent). A row
    /// moves to the new generator's text only where the file got it: the
    /// command wrote the file, or the file already holds it. A file the
    /// command left alone keeps the row it had, so its base is not lost. A
    /// row goes with its file. A file the developer deleted keeps a row,
    /// so a later run knows it was deleted.
    pub fn next(
        old: Option<&Lock>,
        fresh: &Lock,
        written: &BTreeSet<String>,
        after: impl Fn(&str) -> Option<String>,
    ) -> Lock {
        let empty = BTreeMap::new();
        let old_files = old.map_or(&empty, |l| &l.files);
        let paths: BTreeSet<&String> = fresh.files.keys().chain(old_files.keys()).collect();
        let mut files = BTreeMap::new();
        for path in paths {
            let now = after(path);
            let row = match (fresh.files.get(path), old_files.get(path)) {
                (Some(new), _)
                    if written.contains(path)
                        || now.as_deref().is_some_and(|t| hash(t) == new.hash) =>
                {
                    Some(new)
                }
                (Some(_), Some(was)) => Some(was),
                (Some(new), None) if now.is_none() => Some(new),
                (Some(_), None) => None,
                (None, was) => was.filter(|_| now.is_some()),
            };
            if let Some(row) = row {
                files.insert(path.clone(), row.clone());
            }
        }
        Lock {
            generator: fresh.generator.clone(),
            files,
            pending: old.map(|l| l.pending.clone()).unwrap_or_default(),
        }
    }
}

/// The one test for "unedited" that `add` and `remove` apply to a file of
/// the developer's (`docs/module-versions.md`, §7.1).
///
/// `current` is unedited when it holds the text `lock` records for `path`,
/// whichever generator wrote it: a brocanth that changed a template since
/// does not turn an untouched file into an edit. It is unedited too when it
/// equals `was`, what the installed generator writes for the recorded
/// modules: the only test before the lock, and still a safe one, because
/// that text can be written again (MV27).
pub fn unedited(
    lock: Option<&(String, Lock)>,
    path: &str,
    current: &str,
    was: Option<&str>,
) -> bool {
    was == Some(current) || lock.and_then(|(_, lock)| lock.unedited(path, current)) == Some(true)
}

/// The lock `add` or `remove` writes, as one more entry of its writes:
/// `None` when it is unchanged.
///
/// `old` is the lock on disk, with its text. `fresh` is the stamped lock of
/// the new generation. `writes` and `deletes` are everything else the
/// command does, by full path under `root`. An edited lock is refused as
/// any owned file is, unless `force`.
pub fn after_command(
    root: &Path,
    old: Option<&(String, Lock)>,
    fresh: &str,
    writes: &[(PathBuf, String, &'static str)],
    deletes: &[PathBuf],
    force: bool,
) -> Result<Option<(PathBuf, String, &'static str)>, Vec<Diagnostic>> {
    if let Some((text, _)) = old {
        match owned::unedited(text) {
            Some(true) => {}
            _ if force => {}
            Some(false) => return Err(vec![crate::commands::add::edited(PATH, text, fresh)]),
            None => return Err(vec![crate::commands::add::unstamped(PATH)]),
        }
    }
    let fresh = Lock::parse(fresh)?;
    let relative = |full: &Path| {
        full.strip_prefix(root)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
    };
    let texts: BTreeMap<String, &str> = writes
        .iter()
        .filter_map(|(full, text, _)| Some((relative(full)?, text.as_str())))
        .collect();
    let written: BTreeSet<String> = texts.keys().cloned().collect();
    let gone: BTreeSet<String> = deletes.iter().filter_map(|full| relative(full)).collect();
    let next = Lock::next(
        old.map(|(_, lock)| lock),
        &fresh,
        &written,
        |path| match texts.get(path) {
            Some(text) => Some((*text).to_string()),
            None if gone.contains(path) => None,
            None => std::fs::read_to_string(root.join(path)).ok(),
        },
    );
    let text = owned::stamp(PATH, &next.render());
    Ok(match old {
        Some((was, _)) if *was == text => None,
        Some(_) => Some((root.join(PATH), text, "rewritten")),
        None => Some((root.join(PATH), text, "written")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str, by: &[&str]) -> Row {
        Row {
            hash: hash(text),
            by: by.iter().map(|b| b.to_string()).collect(),
        }
    }

    fn lock(rows: &[(&str, &str)]) -> Lock {
        Lock {
            generator: "0.1.0".to_string(),
            files: rows
                .iter()
                .map(|(path, text)| (path.to_string(), row(text, &["brocanth"])))
                .collect(),
            pending: BTreeMap::new(),
        }
    }

    #[test]
    fn the_lock_reads_back_what_it_wrote() {
        let mut one = lock(&[
            ("src/pages/index.rs", "a"),
            ("src/pages/users/[id].rs", "b"),
        ]);
        one.pending
            .insert("storage-index@3".into(), "run `brocanth rls make`".into());
        let text = owned::stamp(PATH, &one.render());
        assert!(text.starts_with("# Written by `brocanth`."), "{text}");
        assert_eq!(owned::unedited(&text), Some(true));
        assert_eq!(Lock::parse(&text).expect("a lock"), one);
    }

    #[test]
    fn an_empty_lock_holds_an_empty_pending_table() {
        let text = lock(&[]).render();
        assert!(text.contains("[files]\n\n[pending]\n"), "{text}");
    }

    #[test]
    fn a_lock_of_another_format_is_refused_with_a_help_line() {
        let wrong = Lock::parse("format = 2\n").expect_err("format 2");
        assert!(wrong[0].message.contains("format 2"), "{:?}", wrong[0]);
    }

    #[test]
    fn a_file_is_unedited_when_it_holds_the_recorded_text() {
        let one = lock(&[("src/app.rs", "old template\n")]);
        assert_eq!(one.unedited("src/app.rs", "old template\n"), Some(true));
        assert_eq!(one.unedited("src/app.rs", "my edit\n"), Some(false));
        assert_eq!(one.unedited("src/other.rs", "x"), None);
    }

    #[test]
    fn a_row_moves_only_where_the_file_got_the_new_text() {
        let old = lock(&[
            ("written.rs", "old"),
            ("left.rs", "old"),
            ("equal.rs", "old"),
            ("deleted-by-you.rs", "old"),
            ("gone.rs", "old"),
            ("kept.rs", "old"),
        ]);
        let fresh = lock(&[
            ("written.rs", "new"),
            ("left.rs", "new"),
            ("equal.rs", "new"),
            ("deleted-by-you.rs", "new"),
            ("brand-new.rs", "new"),
            ("edited-no-row.rs", "new"),
        ]);
        let written: BTreeSet<String> = ["written.rs".to_string()].into();
        let disk = |path: &str| match path {
            "written.rs" | "equal.rs" => Some("new".to_string()),
            "left.rs" => Some("my edit".to_string()),
            "kept.rs" => Some("my edit".to_string()),
            "edited-no-row.rs" => Some("mine".to_string()),
            _ => None,
        };
        let next = Lock::next(Some(&old), &fresh, &written, disk);
        let hash_of = |path: &str| next.files.get(path).map(|r| r.hash.clone());
        assert_eq!(hash_of("written.rs"), Some(hash("new")));
        assert_eq!(hash_of("equal.rs"), Some(hash("new")));
        // Left alone: the base it had stays.
        assert_eq!(hash_of("left.rs"), Some(hash("old")));
        // Deleted by the developer and still generated: still recorded.
        assert_eq!(hash_of("deleted-by-you.rs"), Some(hash("old")));
        // No longer generated, and gone: the row goes.
        assert_eq!(hash_of("gone.rs"), None);
        // No longer generated, and kept on disk: the row stays.
        assert_eq!(hash_of("kept.rs"), Some(hash("old")));
        // Generated, absent, no row before: recorded.
        assert_eq!(hash_of("brand-new.rs"), Some(hash("new")));
        // Edited, with no row to say what the generator wrote: no row.
        assert_eq!(hash_of("edited-no-row.rs"), None);
    }
}
