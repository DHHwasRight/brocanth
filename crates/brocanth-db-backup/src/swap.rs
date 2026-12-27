//! The swap of `data.restore/` for `data/` (§3.5 step 7, E14), and its
//! recovery after a crash (§7).
//!
//! A marker, `<dir>/recover.swap`, is written before the first rename and
//! removed after the last. It names the place the old `data/` goes. While
//! it exists, a start is refused (`brocanth-db`), and
//! [`resume_swap`] finishes the swap from whatever state a crash left:
//!
//! ```text
//! marker written ─▶ data/ → data.before-<time>/ ─▶ data.restore/ → data/ ─▶ marker removed
//! ```
//!
//! Each step is a rename or a removal, then an `fsync` of `<dir>`, so a
//! crash leaves the state before or after it, never between.

use std::path::{Path, PathBuf};

use brocanth_db::embedded::{DATA_RESTORE, RECOVER_SWAP};
use serde::{Deserialize, Serialize};

use crate::error::BackupError;

/// What the marker holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwapMarker {
    /// The name the old `data/` takes under `<dir>`, `data.before-<time>`;
    /// `None` when there was no `data/` (a new volume).
    pub before: Option<String>,
    /// When the swap started, RFC 3339 in UTC.
    pub started: String,
}

/// The directories a swap moves, as found on the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwapState {
    /// `data/` exists.
    pub data: bool,
    /// `data.restore/` exists.
    pub restore: bool,
    /// The marker names a `before` directory, and it exists.
    pub before: bool,
    /// The marker names a `before` directory.
    pub before_named: bool,
}

/// The next step of a swap whose marker exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwapStep {
    /// Rename `data/` to the `before` name.
    MoveDataAside,
    /// Rename `data.restore/` to `data/`.
    MoveRestoreIn,
    /// Remove the marker: the swap is done.
    RemoveMarker,
    /// No step fits: a person moved a directory. Nothing is changed.
    Stuck,
}

/// The step after `state`, a pure function of it.
pub fn next_step(state: SwapState) -> SwapStep {
    match (state.data, state.restore) {
        (true, true) if state.before_named && !state.before => SwapStep::MoveDataAside,
        (true, true) => SwapStep::Stuck,
        (false, true) => SwapStep::MoveRestoreIn,
        (true, false) => SwapStep::RemoveMarker,
        (false, false) => SwapStep::Stuck,
    }
}

/// Swaps `<dir>/data.restore/` in for `<dir>/data/`, which becomes
/// `<dir>/data.before-<id>/` when it exists. Returns the old directory.
///
/// # Errors
///
/// [`BackupError::Io`] when the marker cannot be written or a rename
/// fails; the marker then stays, and [`resume_swap`] finishes the swap.
pub fn swap_in(dir: &Path, id: &str, started: &str) -> Result<Option<PathBuf>, BackupError> {
    let before = dir.join("data").is_dir().then(|| {
        let mut name = format!("data.before-{id}");
        let mut n = 1;
        while dir.join(&name).exists() {
            n += 1;
            name = format!("data.before-{id}-{n}");
        }
        name
    });
    let marker = SwapMarker {
        before,
        started: started.to_string(),
    };
    write_marker(dir, &marker)?;
    drive(dir, usize::MAX)?;
    Ok(marker.before.map(|name| dir.join(name)))
}

/// Finishes a swap a crash cut short. `Ok(None)` when no marker exists;
/// otherwise the old `data/` directory, when there was one.
///
/// # Errors
///
/// [`BackupError::Io`], with a `help:` line, when the marker does not read,
/// a rename fails, or the directories are in no state a swap leaves.
pub fn resume_swap(dir: &Path) -> Result<Option<Option<PathBuf>>, BackupError> {
    let Some(marker) = read_marker(dir)? else {
        return Ok(None);
    };
    drive(dir, usize::MAX)?;
    Ok(Some(marker.before.map(|name| dir.join(name))))
}

/// Applies at most `steps` steps of the swap the marker describes. A test
/// stops it early, as a crash would.
pub(crate) fn drive(dir: &Path, steps: usize) -> Result<(), BackupError> {
    let Some(marker) = read_marker(dir)? else {
        return Ok(());
    };
    let (data, restore) = (dir.join("data"), dir.join(DATA_RESTORE));
    let before = marker.before.as_ref().map(|name| dir.join(name));
    for _ in 0..steps {
        let state = SwapState {
            data: data.exists(),
            restore: restore.exists(),
            before: before.as_ref().is_some_and(|b| b.exists()),
            before_named: before.is_some(),
        };
        match next_step(state) {
            SwapStep::MoveDataAside => {
                rename(&data, before.as_ref().expect("named"))?;
            }
            SwapStep::MoveRestoreIn => rename(&restore, &data)?,
            SwapStep::RemoveMarker => {
                remove(&dir.join(RECOVER_SWAP))?;
                return sync_dir(dir);
            }
            SwapStep::Stuck => {
                return Err(BackupError::Io {
                    message: format!(
                        "{} names a swap, and the directories are in no state it leaves: data/ \
                         {}, {DATA_RESTORE}/ {}{}",
                        dir.join(RECOVER_SWAP).display(),
                        if state.data { "exists" } else { "is missing" },
                        if state.restore {
                            "exists"
                        } else {
                            "is missing"
                        },
                        before.as_ref().map_or_else(String::new, |b| format!(
                            ", {} {}",
                            b.display(),
                            if state.before { "exists" } else { "is missing" }
                        ))
                    ),
                    help: format!(
                        "put the restored cluster at {} and the old one aside by hand, then \
                         delete {}",
                        data.display(),
                        dir.join(RECOVER_SWAP).display()
                    ),
                })
            }
        }
        sync_dir(dir)?;
    }
    Ok(())
}

fn write_marker(dir: &Path, marker: &SwapMarker) -> Result<(), BackupError> {
    let path = dir.join(RECOVER_SWAP);
    let aside = dir.join(format!("{RECOVER_SWAP}.partial"));
    let body = serde_json::to_vec_pretty(marker).expect("plain data serialises");
    let written = (|| {
        use std::io::Write;
        let mut file = std::fs::File::create(&aside)?;
        file.write_all(&body)?;
        file.sync_all()?;
        std::fs::rename(&aside, &path)
    })();
    written.map_err(|e| io(&path, &e))?;
    sync_dir(dir)
}

fn read_marker(dir: &Path) -> Result<Option<SwapMarker>, BackupError> {
    let path = dir.join(RECOVER_SWAP);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(&path, &e)),
    };
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|e| BackupError::Io {
            message: format!("{} does not read: {e}", path.display()),
            help: format!(
                "finish the swap by hand: the restored cluster is {}, the old one is data/ or \
                 data.before-<time>/; then delete {}",
                dir.join(DATA_RESTORE).display(),
                path.display()
            ),
        })
}

fn rename(from: &Path, to: &Path) -> Result<(), BackupError> {
    std::fs::rename(from, to).map_err(|e| BackupError::Io {
        message: format!(
            "could not rename {} to {}: {e}",
            from.display(),
            to.display()
        ),
        help: "check the directory's permissions; `db-recover --resume` finishes the swap"
            .to_string(),
    })
}

fn remove(path: &Path) -> Result<(), BackupError> {
    std::fs::remove_file(path).map_err(|e| io(path, &e))
}

/// Makes the renames in `dir` durable.
fn sync_dir(dir: &Path) -> Result<(), BackupError> {
    #[cfg(unix)]
    {
        std::fs::File::open(dir)
            .and_then(|d| d.sync_all())
            .map_err(|e| io(dir, &e))
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

fn io(path: &Path, e: &std::io::Error) -> BackupError {
    BackupError::Io {
        message: format!("{}: {e}", path.display()),
        help: "check the directory's permissions and free space; `db-recover --resume` finishes \
               a swap the marker names"
            .to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_state_has_one_next_step() {
        let state = |data, restore, before, before_named| SwapState {
            data,
            restore,
            before,
            before_named,
        };
        assert_eq!(
            next_step(state(true, true, false, true)),
            SwapStep::MoveDataAside
        );
        assert_eq!(next_step(state(true, true, true, true)), SwapStep::Stuck);
        assert_eq!(next_step(state(true, true, false, false)), SwapStep::Stuck);
        assert_eq!(
            next_step(state(false, true, true, true)),
            SwapStep::MoveRestoreIn
        );
        assert_eq!(
            next_step(state(false, true, false, false)),
            SwapStep::MoveRestoreIn
        );
        assert_eq!(
            next_step(state(true, false, true, true)),
            SwapStep::RemoveMarker
        );
        assert_eq!(next_step(state(false, false, true, true)), SwapStep::Stuck);
    }

    /// `data/` with `old`, and `data.restore/` with `new`.
    fn volume(with_data: bool) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        if with_data {
            std::fs::create_dir(dir.path().join("data")).unwrap();
            std::fs::write(dir.path().join("data/PG_VERSION"), "old").unwrap();
        }
        std::fs::create_dir(dir.path().join(DATA_RESTORE)).unwrap();
        std::fs::write(dir.path().join(DATA_RESTORE).join("PG_VERSION"), "new").unwrap();
        dir
    }

    fn read(path: PathBuf) -> String {
        std::fs::read_to_string(path).unwrap()
    }

    #[test]
    fn a_swap_moves_the_old_cluster_aside_and_the_restored_one_in() {
        let dir = volume(true);
        let before = swap_in(dir.path(), "20261227T101500Z", "2026-12-27T10:15:00Z")
            .unwrap()
            .expect("an old cluster");
        assert_eq!(before, dir.path().join("data.before-20261227T101500Z"));
        assert_eq!(read(dir.path().join("data/PG_VERSION")), "new");
        assert_eq!(read(before.join("PG_VERSION")), "old");
        assert!(!dir.path().join(DATA_RESTORE).exists());
        assert!(!dir.path().join(RECOVER_SWAP).exists());
        assert_eq!(resume_swap(dir.path()).unwrap(), None);

        // A second recovery in the same second takes another name.
        std::fs::create_dir(dir.path().join(DATA_RESTORE)).unwrap();
        let again = swap_in(dir.path(), "20261227T101500Z", "2026-12-27T10:15:00Z")
            .unwrap()
            .unwrap();
        assert_eq!(again, dir.path().join("data.before-20261227T101500Z-2"));

        // A new volume has no data/ to keep.
        let fresh = volume(false);
        assert_eq!(swap_in(fresh.path(), "x", "t").unwrap(), None);
        assert_eq!(read(fresh.path().join("data/PG_VERSION")), "new");
    }

    #[test]
    fn a_crash_after_each_step_is_finished_by_resume() {
        for (with_data, steps) in [(true, 0), (true, 1), (true, 2), (false, 0), (false, 1)] {
            let dir = volume(with_data);
            let marker = SwapMarker {
                before: with_data.then(|| "data.before-x".to_string()),
                started: "t".to_string(),
            };
            write_marker(dir.path(), &marker).unwrap();
            // The crash: the swap stops after `steps` steps.
            drive(dir.path(), steps).unwrap();
            assert!(
                dir.path().join(RECOVER_SWAP).exists(),
                "{with_data} {steps}"
            );
            let resumed = resume_swap(dir.path()).unwrap().expect("a marker");
            assert_eq!(resumed, marker.before.map(|b| dir.path().join(b)));
            assert_eq!(read(dir.path().join("data/PG_VERSION")), "new");
            if with_data {
                assert_eq!(read(dir.path().join("data.before-x/PG_VERSION")), "old");
            }
            assert!(!dir.path().join(DATA_RESTORE).exists());
            assert!(!dir.path().join(RECOVER_SWAP).exists());
        }
    }

    #[test]
    fn a_state_no_swap_leaves_is_refused_and_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        write_marker(
            dir.path(),
            &SwapMarker {
                before: Some("data.before-x".to_string()),
                started: "t".to_string(),
            },
        )
        .unwrap();
        let error = resume_swap(dir.path()).expect_err("stuck").to_string();
        assert!(error.contains("data/ is missing"), "{error}");
        assert!(error.contains("help: "), "{error}");
        assert!(dir.path().join(RECOVER_SWAP).exists());

        std::fs::write(dir.path().join(RECOVER_SWAP), "not json").unwrap();
        let error = resume_swap(dir.path()).expect_err("unread").to_string();
        assert!(error.contains("does not read"), "{error}");
    }
}
