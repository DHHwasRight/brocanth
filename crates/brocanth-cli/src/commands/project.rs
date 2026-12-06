//! What `check` reads: the project's marker, as TOML text.
//!
//! The configuration is not read here. Only the project knows how it reads
//! its configuration, so the checks on it are the project's own `check`
//! command, and this tool links no configuration loader.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::ui::Diagnostic;

/// A project on disk.
pub struct Project {
    /// The directory holding `brocanth.toml`.
    pub root: PathBuf,
    /// `[modules] enabled`, empty for a marker from before the list.
    pub modules: Vec<String>,
    /// `[modules.<key>] revision`: which output of each module the project
    /// holds. A module with no entry is at revision 0: written before the
    /// record held revisions (`docs/module-versions.md`, §3.4).
    pub revisions: BTreeMap<String, u32>,
    /// `[project] revision`: which output of the core generator the project
    /// holds. `None` before the record held revisions.
    pub core_revision: Option<u32>,
}

impl Project {
    /// The project at or above `dir`, or the working directory.
    pub fn find(dir: Option<&Path>) -> Result<Self, Vec<Diagnostic>> {
        let start = match dir {
            Some(dir) => dir.to_path_buf(),
            None => std::env::current_dir().map_err(|e| {
                vec![
                    Diagnostic::error("cwd", format!("cannot read the current directory: {e}"))
                        .help("`cd` into the project again, or pass it with `-C <DIR>`"),
                ]
            })?,
        };
        let root = super::delegate::project_root(&start)?;
        let marker = root.join(super::delegate::MARKER);
        let text = std::fs::read_to_string(&marker).map_err(|e| {
            vec![
                Diagnostic::error("marker", format!("cannot read the marker: {e}"))
                    .at(marker.display().to_string())
                    .help("check that the file exists and that you can read it"),
            ]
        })?;
        let doc = text.parse::<toml_edit::DocumentMut>().map_err(|e| {
            vec![
                Diagnostic::error("marker", format!("the marker is not TOML: {e}"))
                    .at(marker.display().to_string())
                    .help("`brocanth add` writes this file; restore it from version control"),
            ]
        })?;
        let modules = doc
            .get("modules")
            .and_then(|m| m.get("enabled"))
            .and_then(|e| e.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let revisions = revisions(&doc);
        let core_revision = doc
            .get("project")
            .and_then(|p| p.get("revision"))
            .and_then(|r| r.as_integer())
            .and_then(|r| u32::try_from(r).ok());
        Ok(Self {
            root,
            modules,
            revisions,
            core_revision,
        })
    }

    /// Whether `brocanth.toml` lists this module.
    pub fn has(&self, module: &str) -> bool {
        self.modules.iter().any(|m| m == module)
    }
}

/// `[modules.<key>] revision`, for every module that has one.
pub fn revisions(doc: &toml_edit::DocumentMut) -> BTreeMap<String, u32> {
    doc.get("modules")
        .and_then(|m| m.as_table_like())
        .map(|modules| {
            modules
                .iter()
                .filter_map(|(key, item)| {
                    let revision = item.get("revision")?.as_integer()?;
                    Some((key.to_owned(), u32::try_from(revision).ok()?))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `[modules.<key>] version`, for every module that has one. For a
/// person: the tools compare [`revisions`].
#[cfg(test)]
pub fn versions(doc: &toml_edit::DocumentMut) -> BTreeMap<String, String> {
    doc.get("modules")
        .and_then(|m| m.as_table_like())
        .map(|modules| {
            modules
                .iter()
                .filter_map(|(key, item)| {
                    let version = item.get("version")?.as_str()?;
                    Some((key.to_owned(), version.to_owned()))
                })
                .collect()
        })
        .unwrap_or_default()
}
