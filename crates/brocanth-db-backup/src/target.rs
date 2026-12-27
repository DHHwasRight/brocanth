//! What a point-in-time recovery restores (§3.5 steps 2 and 4): the
//! target, the chain, the base backup it starts from, and the WAL it
//! replays. Pure functions over a listing.

use std::collections::BTreeSet;
use std::fmt;
use std::time::SystemTime;

use chrono::{DateTime, Utc};

use crate::base::BackupJson;
use crate::chain::{segment_name, Lsn, WalKind, WAL_SEGMENT_SIZE};
use crate::error::BackupError;
use crate::listing::{ChainListing, StoredWal};

/// Where a recovery stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryTarget {
    /// The last transaction that committed at or before this time
    /// (`--to`, `recovery_target_time`).
    Time(SystemTime),
    /// This WAL position (`--lsn`, `recovery_target_lsn`).
    Lsn(Lsn),
    /// The end of the archive (`--latest`).
    Latest,
    /// The first consistent point of the base backup: what
    /// `db-backup-verify --backup <id>` restores (`recovery_target =
    /// 'immediate'`).
    Immediate,
}

impl RecoveryTarget {
    /// The target of `db-recover`'s flags: exactly one of `--to <time>`,
    /// `--lsn <lsn>` and `--latest`.
    ///
    /// # Errors
    ///
    /// [`BackupError::Config`], with a `help:` line, for none or more than
    /// one of them, a time that is not RFC 3339 with a zone, or an LSN that
    /// is not `hi/lo` in hex.
    pub fn parse(to: Option<&str>, lsn: Option<&str>, latest: bool) -> Result<Self, BackupError> {
        let given = usize::from(to.is_some()) + usize::from(lsn.is_some()) + usize::from(latest);
        if given != 1 {
            return Err(BackupError::config(
                if given == 0 {
                    "db-recover has no target".to_string()
                } else {
                    "db-recover has more than one target".to_string()
                },
                "give one of --to <time> (RFC 3339, such as 2026-12-06T10:15:00Z), --lsn <lsn> \
                 (such as 0/4A000060) or --latest",
            ));
        }
        if let Some(text) = to {
            return parse_target_time(text).map(Self::Time);
        }
        if let Some(text) = lsn {
            return Lsn::parse(text).map(Self::Lsn).ok_or_else(|| {
                BackupError::config(
                    format!("--lsn {text:?} is not a WAL position"),
                    "give it as Postgres writes it: two hex numbers joined by `/`, such as \
                     0/4A000060 (`SELECT pg_current_wal_lsn()` prints one)",
                )
            });
        }
        Ok(Self::Latest)
    }

    /// The `recovery_target*` settings of the server that replays.
    pub fn settings(&self) -> Vec<(String, String)> {
        match self {
            Self::Time(time) => vec![(
                "recovery_target_time".to_string(),
                DateTime::<Utc>::from(*time)
                    .format("%Y-%m-%d %H:%M:%S%.6f+00")
                    .to_string(),
            )],
            Self::Lsn(lsn) => vec![("recovery_target_lsn".to_string(), lsn.to_string())],
            Self::Latest => Vec::new(),
            Self::Immediate => vec![("recovery_target".to_string(), "immediate".to_string())],
        }
    }
}

impl fmt::Display for RecoveryTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Time(time) => write!(
                f,
                "{}",
                DateTime::<Utc>::from(*time).to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true)
            ),
            Self::Lsn(lsn) => write!(f, "LSN {lsn}"),
            Self::Latest => f.write_str("the end of the archive"),
            Self::Immediate => f.write_str("the base backup's consistent point"),
        }
    }
}

/// `--to`: RFC 3339 with a zone (`Z` or an offset), to the microsecond.
fn parse_target_time(text: &str) -> Result<SystemTime, BackupError> {
    DateTime::parse_from_rfc3339(text.trim())
        .map(SystemTime::from)
        .map_err(|e| {
            BackupError::config(
                format!("--to {text:?} is not an RFC 3339 time: {e}"),
                "give the date, the time and the zone, such as 2026-12-06T10:15:00Z (UTC) or \
                 2026-12-06T11:15:00+01:00; a time without a zone is refused, it names no instant",
            )
        })
}

/// What a recovery downloads and replays.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestorePlan {
    /// The base backup it starts from.
    pub base: BackupJson,
    /// The WAL objects to download, in archive order: each segment from the
    /// base's start to the end of the run with no gap, on its timeline or a
    /// later one, and every history file.
    pub wal: Vec<StoredWal>,
    /// The last segment of that run.
    pub last_segment: String,
    /// The first segment missing after the run, when the store holds WAL
    /// past it: a replay stops there.
    pub gap: Option<String>,
}

/// The base backup and the WAL for `target` in `listing`, or the base
/// backup `backup` names. A time target needs a base backup that stopped at
/// or before it, an LSN target one whose stop LSN is at or before it.
///
/// # Errors
///
/// [`BackupError::Config`], with a `help:` line, when the chain has no
/// complete base backup, `backup` names none, the target is before the
/// window, in the future, or past the end of the archive (an LSN, or
/// `--latest` with a gap), or the base backup's own WAL is not all in the
/// store.
pub fn plan_restore(
    listing: &ChainListing,
    target: &RecoveryTarget,
    backup: Option<&str>,
    now: SystemTime,
) -> Result<RestorePlan, BackupError> {
    let root = listing.chain.root();
    let Some(oldest) = listing.backups.first() else {
        return Err(BackupError::config(
            format!("the chain {root} has no complete base backup"),
            "a restore starts from a base backup: the application takes one at its start when the \
             chain has none; `db-backups` lists what the store holds",
        ));
    };
    if let RecoveryTarget::Time(time) = target {
        if *time > now {
            return Err(BackupError::config(
                format!("the target {target} is in the future"),
                "give a past time, or --latest for the end of the archive",
            ));
        }
    }
    let suits = |b: &BackupJson| match target {
        RecoveryTarget::Time(time) => b.stopped().is_some_and(|stop| stop <= *time),
        RecoveryTarget::Lsn(lsn) => Lsn::parse(&b.stop_lsn).is_some_and(|stop| stop <= *lsn),
        RecoveryTarget::Latest | RecoveryTarget::Immediate => true,
    };
    let base = match backup {
        Some(id) => {
            let Some(found) = listing.backups.iter().find(|b| b.id == id) else {
                let ids: Vec<&str> = listing.backups.iter().map(|b| b.id.as_str()).collect();
                return Err(BackupError::config(
                    format!("the chain {root} has no complete base backup {id}"),
                    format!("pass one of {}; `db-backups` lists them", ids.join(", ")),
                ));
            };
            if !suits(found) {
                return Err(BackupError::config(
                    format!("the base backup {id} is consistent only after the target {target}"),
                    format!(
                        "pass an older base backup, or a target after {} ({})",
                        found.stop_time, found.stop_lsn
                    ),
                ));
            }
            found
        }
        None => listing
            .backups
            .iter()
            .rev()
            .find(|b| suits(b))
            .ok_or_else(|| {
                BackupError::config(
                    format!("the target {target} is before the recovery window of {root}"),
                    format!(
                    "the window starts when the oldest base backup is consistent: {} ({}); give a \
                     later target, `db-backups` prints the window",
                    oldest.stop_time, oldest.stop_lsn
                ),
                )
            })?,
    };
    let (Some(start), Some(stop)) = (
        base.start_segment(),
        Lsn::parse(&base.stop_lsn).map(Lsn::prev_segment),
    ) else {
        return Err(BackupError::config(
            format!("the backup.json of {} has no readable LSN range", base.id),
            "restore from another base backup: pass --backup <id>; `db-backups` lists them",
        ));
    };
    let segments: Vec<&StoredWal> = listing
        .wal
        .iter()
        .filter(|w| w.name.kind() == WalKind::Segment && w.name.timeline() >= base.timeline)
        .filter(|w| w.name.segment().is_some_and(|s| s >= start))
        .collect();
    let held: BTreeSet<u64> = segments.iter().filter_map(|w| w.name.segment()).collect();
    let mut end = start;
    while held.contains(&end) {
        end += 1;
    }
    // `end` is the first number missing.
    let timeline_of = |number: u64| {
        segments
            .iter()
            .filter(|w| w.name.segment() == Some(number))
            .map(|w| w.name.timeline())
            .max()
            .unwrap_or(base.timeline)
    };
    let missing = segment_name(timeline_of(end.saturating_sub(1)), end);
    if end <= stop {
        return Err(BackupError::config(
            format!(
                "the store misses the WAL segment {missing}, which the base backup {} needs to be \
                 consistent",
                base.id
            ),
            "restore from another base backup (pass --backup <id>), or a target it reaches; \
             `db-backups` names the gap",
        ));
    }
    let last = end - 1;
    let gap = held.range(end..).next().is_some().then(|| missing.clone());
    let end_lsn = Lsn(end * WAL_SEGMENT_SIZE);
    match target {
        RecoveryTarget::Latest if gap.is_some() => {
            return Err(BackupError::config(
                format!(
                    "the store misses the WAL segment {missing}: a replay to the end of the archive \
                     stops before it, and the WAL after it is lost"
                ),
                format!(
                    "recover to the last position before the gap with --lsn {end_lsn}, after you \
                     check that the segment is gone from the store"
                ),
            ));
        }
        RecoveryTarget::Lsn(lsn) if lsn.segment() > last => {
            return Err(BackupError::config(
                format!("the target {target} is past the end of the archive, {end_lsn}"),
                "give an earlier --lsn, or --latest for the end of the archive; `db-backups` \
                 prints the window",
            ));
        }
        _ => {}
    }
    let wal = listing
        .wal
        .iter()
        .filter(|w| match w.name.kind() {
            WalKind::History => true,
            WalKind::Segment => {
                w.name.timeline() >= base.timeline
                    && w.name
                        .segment()
                        .is_some_and(|s| (start..=last).contains(&s))
            }
            WalKind::Partial | WalKind::Backup => false,
        })
        .cloned()
        .collect();
    Ok(RestorePlan {
        base: base.clone(),
        wal,
        last_segment: segment_name(timeline_of(last), last),
        gap,
    })
}

/// The chain a recovery restores, from every chain under the prefix: the
/// one `wanted` names, else the local cluster's, else the only one of this
/// Postgres major.
///
/// # Errors
///
/// [`BackupError::Config`], with the chains in the `help:` line, when none
/// fits or several do.
pub fn choose_chain(
    chains: Vec<ChainListing>,
    major: u32,
    wanted: Option<u64>,
    local: Option<u64>,
) -> Result<ChainListing, BackupError> {
    let mut ours: Vec<ChainListing> = chains
        .into_iter()
        .filter(|c| c.chain.major() == Some(major))
        .collect();
    let names = |list: &[ChainListing]| {
        list.iter()
            .map(|c| c.chain.root().to_string())
            .collect::<Vec<_>>()
            .join(", ")
    };
    if ours.is_empty() {
        return Err(BackupError::config(
            format!("the store holds no Postgres {major} backup chain under the prefix"),
            "check `store` and `prefix` under [db_embedded_backup]; `db-backups` lists the chains",
        ));
    }
    if let Some(id) = wanted {
        let all = names(&ours);
        return ours
            .into_iter()
            .find(|c| c.chain.system_identifier() == Some(id))
            .ok_or_else(|| {
                BackupError::config(
                    format!("the store holds no chain of the cluster {id}"),
                    format!("pass the system identifier of one of: {all}"),
                )
            });
    }
    if let Some(id) = local {
        if let Some(index) = ours
            .iter()
            .position(|c| c.chain.system_identifier() == Some(id))
        {
            return Ok(ours.swap_remove(index));
        }
    }
    if ours.len() == 1 {
        return Ok(ours.remove(0));
    }
    Err(BackupError::config(
        format!(
            "the store holds {} Postgres {major} chains under the prefix",
            ours.len()
        ),
        format!(
            "pass the system identifier of the cluster to restore (the number after `pg{major}-`): \
             {}",
            names(&ours)
        ),
    ))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::time::Duration;

    use brocanth_db::embedded::ClusterIdentity;

    use super::*;
    use crate::base::{format_time, BACKUP_JSON_FORMAT};
    use crate::chain::{Chain, WalName};
    use crate::codec::Encryption;

    fn at(seconds: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(1_796_522_400 + seconds)
    }

    fn backup(id: &str, timeline: u32, start: u64, stop: u64, stopped: u64) -> BackupJson {
        let start_lsn = Lsn(start * WAL_SEGMENT_SIZE + 0x28);
        let stop_lsn = Lsn(stop * WAL_SEGMENT_SIZE + 0x100);
        BackupJson {
            format: BACKUP_JSON_FORMAT,
            id: id.to_string(),
            label: format!("brocanth-{id}"),
            object: "base.tar.zst".to_string(),
            postgres_version: "18.7.0".to_string(),
            system_identifier: "7441892203011542817".to_string(),
            timeline,
            start_lsn: start_lsn.to_string(),
            stop_lsn: stop_lsn.to_string(),
            start_wal: segment_name(timeline, start),
            stop_wal: segment_name(timeline, stop),
            start_time: format_time(at(stopped - 10)),
            stop_time: format_time(at(stopped)),
            plain_bytes: 1,
            stored_bytes: 1,
            sha256: String::new(),
            encryption: "none".to_string(),
            recipients: Vec::new(),
        }
    }

    fn listing(backups: Vec<BackupJson>, wal: &[&str]) -> ChainListing {
        let identity = ClusterIdentity {
            system_identifier: 7_441_892_203_011_542_817,
            timeline: 1,
            major: 18,
        };
        let chain = Chain::new("app", &identity).unwrap();
        let wal = wal
            .iter()
            .map(|name| {
                let name = WalName::parse(name).unwrap();
                StoredWal {
                    path: chain.wal_object(&name, &Encryption::None),
                    name,
                    size: 1,
                }
            })
            .collect();
        ChainListing {
            chain,
            backups,
            incomplete: Vec::new(),
            damaged: Vec::new(),
            base_objects: BTreeMap::new(),
            wal,
        }
    }

    fn names(plan: &RestorePlan) -> Vec<&str> {
        plan.wal.iter().map(|w| w.name.as_str()).collect()
    }

    const SEGMENTS: [&str; 6] = [
        "000000010000000000000002",
        "000000010000000000000003",
        "000000010000000000000004",
        "000000010000000000000005",
        "000000010000000000000006",
        "000000010000000000000007",
    ];

    #[test]
    fn a_target_parses_from_one_flag() {
        assert_eq!(
            RecoveryTarget::parse(Some("2026-12-06T02:00:00Z"), None, false).unwrap(),
            RecoveryTarget::Time(at(0))
        );
        assert_eq!(
            RecoveryTarget::parse(Some("2026-12-06T03:00:00+01:00"), None, false).unwrap(),
            RecoveryTarget::Time(at(0))
        );
        let fraction = RecoveryTarget::parse(Some("2026-12-06T02:00:00.25Z"), None, false).unwrap();
        assert_eq!(
            fraction.settings(),
            [(
                "recovery_target_time".to_string(),
                "2026-12-06 02:00:00.250000+00".to_string()
            )]
        );
        assert_eq!(fraction.to_string(), "2026-12-06T02:00:00.250Z");
        assert_eq!(
            RecoveryTarget::parse(None, Some("0/4A000060"), false).unwrap(),
            RecoveryTarget::Lsn(Lsn(0x4A00_0060))
        );
        assert_eq!(
            RecoveryTarget::parse(None, None, true).unwrap(),
            RecoveryTarget::Latest
        );
        assert!(RecoveryTarget::Latest.settings().is_empty());
        assert_eq!(
            RecoveryTarget::Immediate.settings(),
            [("recovery_target".to_string(), "immediate".to_string())]
        );
        for (to, lsn, latest, says) in [
            (None, None, false, "no target"),
            (Some("2026-12-06T02:00:00Z"), None, true, "more than one"),
            (None, Some("0/1"), true, "more than one"),
            (Some("2026-12-06T02:00:00"), None, false, "not an RFC 3339"),
            (Some("yesterday"), None, false, "not an RFC 3339"),
            (None, Some("4A000060"), false, "not a WAL position"),
        ] {
            let error = RecoveryTarget::parse(to, lsn, latest)
                .expect_err(says)
                .to_string();
            assert!(error.contains(says), "{error}");
            assert!(error.contains("help: "), "{error}");
        }
    }

    #[test]
    fn a_time_picks_the_newest_base_backup_that_stopped_before_it() {
        let chain = listing(
            vec![backup("a", 1, 2, 2, 100), backup("b", 1, 5, 5, 400)],
            &SEGMENTS,
        );
        let now = at(10_000);
        let inside_first = RecoveryTarget::Time(at(200));
        let plan = plan_restore(&chain, &inside_first, None, now).unwrap();
        assert_eq!(plan.base.id, "a");
        // Every segment to the end: a time names no segment, and the replay
        // needs a commit past the target to stop there (E44).
        assert_eq!(names(&plan), SEGMENTS);
        assert_eq!(plan.last_segment, "000000010000000000000007");
        assert_eq!(plan.gap, None);
        let after_second = RecoveryTarget::Time(at(400));
        let plan = plan_restore(&chain, &after_second, None, now).unwrap();
        assert_eq!(plan.base.id, "b");
        assert_eq!(names(&plan), &SEGMENTS[3..]);

        let before = plan_restore(&chain, &RecoveryTarget::Time(at(99)), None, now)
            .expect_err("before the window")
            .to_string();
        assert!(before.contains("before the recovery window"), "{before}");
        assert!(before.contains("2026-12-06T02:01:40Z"), "{before}");
        let future = plan_restore(&chain, &RecoveryTarget::Time(at(20_000)), None, now)
            .expect_err("the future")
            .to_string();
        assert!(future.contains("in the future"), "{future}");
    }

    #[test]
    fn an_lsn_picks_by_the_stop_lsn_and_refuses_one_past_the_end() {
        let chain = listing(
            vec![backup("a", 1, 2, 2, 100), backup("b", 1, 5, 5, 400)],
            &SEGMENTS,
        );
        let now = at(10_000);
        let in_four = RecoveryTarget::Lsn(Lsn(4 * WAL_SEGMENT_SIZE + 10));
        assert_eq!(
            plan_restore(&chain, &in_four, None, now).unwrap().base.id,
            "a"
        );
        let in_six = RecoveryTarget::Lsn(Lsn(6 * WAL_SEGMENT_SIZE));
        assert_eq!(
            plan_restore(&chain, &in_six, None, now).unwrap().base.id,
            "b"
        );
        let past = RecoveryTarget::Lsn(Lsn(8 * WAL_SEGMENT_SIZE));
        let error = plan_restore(&chain, &past, None, now)
            .expect_err("past the end")
            .to_string();
        assert!(
            error.contains("past the end of the archive, 0/8000000"),
            "{error}"
        );
        let early = RecoveryTarget::Lsn(Lsn(2 * WAL_SEGMENT_SIZE));
        assert!(plan_restore(&chain, &early, None, now).is_err());
    }

    #[test]
    fn latest_takes_the_newest_and_a_gap_is_refused_or_cuts_the_run() {
        let now = at(10_000);
        let whole = listing(
            vec![backup("a", 1, 2, 2, 100), backup("b", 1, 5, 5, 400)],
            &SEGMENTS,
        );
        let plan = plan_restore(&whole, &RecoveryTarget::Latest, None, now).unwrap();
        assert_eq!(plan.base.id, "b");
        // A named backup, replayed to its consistent point (verify).
        let plan = plan_restore(&whole, &RecoveryTarget::Immediate, Some("a"), now).unwrap();
        assert_eq!(plan.base.id, "a");
        let error = plan_restore(&whole, &RecoveryTarget::Latest, Some("c"), now)
            .expect_err("no such backup")
            .to_string();
        assert!(error.contains("pass one of a, b"), "{error}");

        // Segment 4 is gone.
        let holed: Vec<&str> = SEGMENTS
            .iter()
            .copied()
            .filter(|s| !s.ends_with('4'))
            .collect();
        let gap = listing(vec![backup("a", 1, 2, 2, 100)], &holed);
        let error = plan_restore(&gap, &RecoveryTarget::Latest, None, now)
            .expect_err("a gap")
            .to_string();
        assert!(
            error.contains("misses the WAL segment 000000010000000000000004"),
            "{error}"
        );
        assert!(error.contains("--lsn 0/4000000"), "{error}");
        // A time may be before the gap: the run up to it goes, and Postgres
        // judges.
        let plan = plan_restore(&gap, &RecoveryTarget::Time(at(200)), None, now).unwrap();
        assert_eq!(names(&plan), &SEGMENTS[..2]);
        assert_eq!(plan.gap.as_deref(), Some("000000010000000000000004"));

        // The base backup's own range is missing.
        let short = listing(vec![backup("a", 1, 2, 3, 100)], &SEGMENTS[..1]);
        let error = plan_restore(&short, &RecoveryTarget::Latest, None, now)
            .expect_err("the base's WAL")
            .to_string();
        assert!(error.contains("needs to be consistent"), "{error}");

        let empty = listing(Vec::new(), &SEGMENTS);
        let error = plan_restore(&empty, &RecoveryTarget::Latest, None, now)
            .expect_err("no base backup")
            .to_string();
        assert!(error.contains("no complete base backup"), "{error}");
    }

    #[test]
    fn a_timeline_switch_takes_the_later_timeline_and_every_history() {
        let now = at(10_000);
        let wal = [
            "000000010000000000000002",
            "000000010000000000000003",
            "000000010000000000000004.partial",
            "00000002.history",
            "000000020000000000000004",
            "000000020000000000000005",
            "000000010000000000000001",
        ];
        let chain = listing(vec![backup("a", 1, 2, 2, 100)], &wal);
        let plan = plan_restore(&chain, &RecoveryTarget::Latest, None, now).unwrap();
        assert_eq!(
            names(&plan),
            [
                "000000010000000000000002",
                "000000010000000000000003",
                "00000002.history",
                "000000020000000000000004",
                "000000020000000000000005",
            ]
        );
        assert_eq!(plan.last_segment, "000000020000000000000005");
        // A base backup on timeline 2 skips timeline 1's segments.
        let chain = listing(vec![backup("b", 2, 4, 4, 100)], &wal);
        let plan = plan_restore(&chain, &RecoveryTarget::Latest, None, now).unwrap();
        assert_eq!(
            names(&plan),
            [
                "00000002.history",
                "000000020000000000000004",
                "000000020000000000000005"
            ]
        );
    }

    #[test]
    fn the_chain_is_the_named_one_the_local_one_or_the_only_one() {
        let other = |id: u64, major: u32| {
            let identity = ClusterIdentity {
                system_identifier: id,
                timeline: 1,
                major,
            };
            let mut l = listing(Vec::new(), &[]);
            l.chain = Chain::new("app", &identity).unwrap();
            l
        };
        let pick = |chains, wanted, local| {
            choose_chain(chains, 18, wanted, local).map(|c| c.chain.system_identifier())
        };
        assert_eq!(pick(vec![other(1, 18)], None, None).unwrap(), Some(1));
        assert_eq!(
            pick(vec![other(1, 18), other(2, 17)], None, Some(9)).unwrap(),
            Some(1)
        );
        assert_eq!(
            pick(vec![other(1, 18), other(2, 18)], None, Some(2)).unwrap(),
            Some(2)
        );
        assert_eq!(
            pick(vec![other(1, 18), other(2, 18)], Some(1), Some(2)).unwrap(),
            Some(1)
        );
        let error = pick(vec![other(1, 18), other(2, 18)], None, None)
            .expect_err("two chains")
            .to_string();
        assert!(error.contains("app/pg18-1, app/pg18-2"), "{error}");
        let error = pick(vec![other(1, 18)], Some(3), None)
            .expect_err("no such chain")
            .to_string();
        assert!(error.contains("no chain of the cluster 3"), "{error}");
        assert!(pick(vec![other(2, 17)], None, None).is_err());
    }
}
