//! The generator behind `brocanth create`, as a library, for one caller: the
//! tests of a module crate.
//!
//! The binary is `src/main.rs`. This target compiles the same modules a
//! second time and exposes only [`testing`]. A module crate takes it as a
//! dev-dependency and generates a project with its own module in it,
//! without a fork of the CLI. `brocanth_scaffold::testing` holds the checks
//! to run on the result.
//!
//! The unit tests stay in the binary target (`cargo test -p brocanth-cli
//! --bin brocanth`), so this target does not run them a second time.

// The binary uses every command; this target uses the generator alone.
#![allow(dead_code, unused_imports)]

mod choices;
mod commands;
mod explain;
mod git;
mod lock;
mod modules;
mod owned;
mod questions;
mod resolve;
mod revisions;
mod tui;
mod ui;
mod wizard;

/// No commit in `brocanth.lock`'s `generator`: this target generates for
/// tests and goldens, which must not change with each commit.
pub(crate) const COMMIT: Option<&str> = None;

/// Generate a project from module keys, with modules the CLI does not have.
pub mod testing {
    use brocanth_scaffold::Module;

    /// Every module this CLI was built with, in the order the chooser lists
    /// them. For a check that must cover each module, so a new one cannot
    /// be left out.
    pub fn modules() -> &'static [&'static dyn Module] {
        crate::modules::ALL
    }

    /// The files `brocanth create <name> --with <picks>` writes, with each
    /// module in `extra` beside the modules this CLI was built with.
    ///
    /// A module in `extra` replaces the CLI's module with the same key, so
    /// a module crate tests the module it compiles. `picks` names every
    /// module of the project, `extra` ones included. The brocanth crates
    /// come from the repository, as `create` writes them, so the result is
    /// the same on every machine and fits a golden file.
    ///
    /// What follows from the registry and not from the picks is left out:
    /// the receipt in `Cargo.toml` (the comment block that lists each
    /// module not chosen), and the `**Absent:**` line of `AGENTS.md` with
    /// the digest it changes. A new module elsewhere changed them in every
    /// golden of every crate; the CLI's own goldens still hold them
    /// (docs/tooling.md, "Two suites"). [`generate_for_build`] keeps them.
    ///
    /// # Errors
    ///
    /// Every diagnostic `create` prints for these picks, one per line, each
    /// with its `help:` line.
    pub fn generate(
        name: &str,
        picks: &[&'static str],
        extra: &[&'static dyn Module],
    ) -> Result<Vec<(String, String)>, String> {
        generated(name, picks, extra, None).map(crate::revisions::without_the_registry)
    }

    /// [`generate`], with the brocanth crates as path dependencies on the
    /// checkout this CLI was compiled from, as `--brocanth-path` writes
    /// them. For `brocanth_scaffold::testing::build`: the result builds
    /// against the code under test. It holds an absolute path, so it does
    /// not fit a golden file.
    ///
    /// # Errors
    ///
    /// As [`generate`], and when the checkout cannot be found.
    pub fn generate_for_build(
        name: &str,
        picks: &[&'static str],
        extra: &[&'static dyn Module],
    ) -> Result<Vec<(String, String)>, String> {
        let checkout = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            // `--brocanth-path` names the core crate; its siblings follow.
            .join("../brocanth")
            .canonicalize()
            .map_err(|e| {
                format!(
                    "error: cannot find the brocanth checkout: {e}\n  \
                     help: build against a checkout of brocanth, not a published crate"
                )
            })?;
        generated(name, picks, extra, Some(checkout.display().to_string()))
    }

    /// The revision and the fingerprint of what it writes, for each module
    /// in `extra`: what `brocanth_scaffold::testing::revisions` compares
    /// with the module crate's `tests/revisions.toml`
    /// (`docs/module-versions.md`, MV3). A module that writes nothing (a
    /// blocked one) is left out.
    ///
    /// ```ignore
    /// brocanth_scaffold::testing::revisions(
    ///     concat!(env!("CARGO_MANIFEST_DIR"), "/tests/revisions.toml"),
    ///     &brocanth_cli::testing::fingerprints(&[&brocanth_robots::scaffold::Robots]),
    /// );
    /// ```
    pub fn fingerprints(extra: &[&'static dyn Module]) -> Vec<(&'static str, u32, String)> {
        crate::modules::with_extra(extra, || {
            extra
                .iter()
                .map(|module| module.manifest())
                .filter_map(|m| crate::revisions::module(m.key).map(|fp| (m.key, m.revision, fp)))
                .collect()
        })
    }

    /// Moves the admin of generated `files` to `to`, as a person does: the
    /// `mount_at` field of `src/modules/admin.rs`, and nothing else. Every
    /// reader of the path, the route table test too, reads that field.
    ///
    /// For a test that proves a module reads `admin`'s `mount_at` and does
    /// not copy it (`docs/module-config.md` §9).
    ///
    /// # Errors
    ///
    /// When `files` has no admin at the default path.
    pub fn move_admin(files: &mut [(String, String)], to: &str) -> Result<(), String> {
        let path = "src/modules/admin.rs";
        let from = "mount_at: \"/admin\"";
        let (_, text) = files.iter_mut().find(|(p, _)| p == path).ok_or_else(|| {
            format!("error: {path} is not generated\n  help: pick `admin` in the test")
        })?;
        if !text.contains(from) {
            return Err(format!(
                "error: {path} does not hold {from}\n  \
                 help: move the admin of a project generated with its default path"
            ));
        }
        *text = text.replace(from, &format!("mount_at: {to:?}"));
        Ok(())
    }

    fn generated(
        name: &str,
        picks: &[&'static str],
        extra: &[&'static dyn Module],
        local: Option<String>,
    ) -> Result<Vec<(String, String)>, String> {
        // The generator takes a key it does not know for a bug in itself;
        // here it is a typo in a test.
        // A word may bind a named store: `storage-s3@public`.
        let unknown: Vec<&str> = crate::modules::with_extra(extra, || {
            let known = crate::modules::keys();
            picks
                .iter()
                .map(|word| word.split_once('@').map_or(*word, |(key, _)| key))
                .filter(|key| !known.contains(key))
                .collect()
        });
        if !unknown.is_empty() {
            return Err(format!(
                "error[module]: no module has the key {}\n  \
                 help: pass the module under test in `extra`, or check the spelling",
                unknown
                    .iter()
                    .map(|k| format!("`{k}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let words: Vec<String> = picks.iter().map(|word| word.to_string()).collect();
        let (picks, named) =
            crate::modules::with_extra(extra, || crate::resolve::split_words(&words))
                .map_err(|wrong| rendered(&wrong))?;
        let answers = crate::commands::create::Answers {
            name: name.to_string(),
            title: crate::ui::title_case(name),
            picks,
            local,
            git: false,
            named,
        };
        crate::modules::with_extra(extra, || crate::commands::create::scaffold(&answers))
            .map_err(|wrong| rendered(&wrong))
    }

    /// Each diagnostic on its lines, with its notes and its `help:` line.
    fn rendered(wrong: &[crate::ui::Diagnostic]) -> String {
        wrong
            .iter()
            .map(|d| {
                let mut out = format!(
                    "error[{}]: {}",
                    d.code.as_deref().unwrap_or("create"),
                    d.message
                );
                for (kind, text) in &d.notes {
                    out.push_str(&format!("\n  {kind}: {text}"));
                }
                out
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}
