//! The backup series on `/metrics` (`docs/embedded-postgres-operations.md`
//! §8.5), through `brocanth-observe`.
//!
//! [`register`] adds the series to an observer's registry and sets them
//! from a [`BackupsHandle`] before each scrape. Nothing here lists the
//! store: a scrape reads the archiver's and the scheduler's status, which
//! are in memory. The missing segments come from the scheduler's own
//! listing, once a minute (E59).
//!
//! | Series | Type | Value |
//! |---|---|---|
//! | `brocanth_db_archive_lag_seconds` | gauge | the age of the oldest WAL file in the spool |
//! | `brocanth_db_archive_spool_bytes` | gauge | the WAL waiting in the spool |
//! | `brocanth_db_archive_failures_total` | counter | puts, deletions and listings of the archiver that failed |
//! | `brocanth_db_archive_missing_segments` | gauge | WAL segments missing from the recovery window |
//! | `brocanth_db_base_backup_age_seconds` | gauge | the time since the newest base backup stopped; with none, since the backups started in this process (E60) |
//! | `brocanth_db_base_backup_duration_seconds` | gauge | how long the last base backup of this process ran |
//! | `brocanth_db_fenced` | gauge | 1 once the fence tripped (E23), else 0 |
//! | `brocanth_db_replica_lag_bytes{slot}` | gauge | per replication slot: the standby's replay lag while it streams, else the WAL its slot holds; no value for an invalidated slot (E96) |
//!
//! The replica series reads the server's slots at each scrape (one `psql`
//! on the local socket); a slot that is gone leaves the series.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::SystemTime;

use brocanth_db::embedded::replication::ReplicaSlot;
use brocanth_observe::metrics::FloatGauge;
use brocanth_observe::Metrics;
use prometheus_client::metrics::counter::Counter;
use prometheus_client::metrics::family::Family;
use prometheus_client::metrics::gauge::Gauge;

use crate::base::BackupJson;
use crate::monitor::{BackupsHandle, BackupsMonitor, BackupsState};

/// The values of the backup series at one instant.
#[derive(Debug, Clone, PartialEq)]
pub struct BackupSample {
    /// `brocanth_db_archive_lag_seconds`.
    pub archive_lag_seconds: f64,
    /// `brocanth_db_archive_spool_bytes`.
    pub archive_spool_bytes: u64,
    /// `brocanth_db_archive_failures_total`.
    pub archive_failures_total: u64,
    /// `brocanth_db_archive_missing_segments`.
    pub archive_missing_segments: u64,
    /// `brocanth_db_base_backup_age_seconds`: with no base backup, the
    /// time since the backups started in this process (E60).
    pub base_backup_age_seconds: f64,
    /// `brocanth_db_base_backup_duration_seconds`: zero before the first
    /// one this process takes.
    pub base_backup_duration_seconds: f64,
    /// `brocanth_db_fenced`.
    pub fenced: bool,
}

impl BackupSample {
    /// The values `monitor` reads at `now`.
    pub fn of(monitor: &BackupsMonitor, now: SystemTime) -> Self {
        let archiver = monitor.archiver();
        let base = monitor.base().unwrap_or_default();
        // With no base backup, the chain has had none since the backups
        // started here at least: a lower bound that an alert on twice
        // `base_backup_every` still trips (E60).
        let since = base
            .last
            .as_ref()
            .and_then(BackupJson::stopped)
            .unwrap_or(monitor.started);
        // A time in the future (a clock that went back) is fresh.
        let base_backup_age_seconds = now.duration_since(since).map_or(0.0, |a| a.as_secs_f64());
        Self {
            archive_lag_seconds: archiver.lag.as_secs_f64(),
            archive_spool_bytes: archiver.spool_bytes,
            archive_failures_total: archiver.failures_total,
            archive_missing_segments: base.missing_segments.unwrap_or(0),
            base_backup_age_seconds,
            base_backup_duration_seconds: base.last_duration.map_or(0.0, |d| d.as_secs_f64()),
            fenced: monitor.is_fenced(),
        }
    }
}

/// The series, registered once.
#[derive(Clone, Default)]
struct Series {
    lag: FloatGauge,
    spool: Gauge,
    failures: Counter,
    /// The failure count the counter holds, so a refresh adds the rest.
    counted: Arc<AtomicU64>,
    missing: Gauge,
    age: FloatGauge,
    duration: FloatGauge,
    fenced: Gauge,
    replica_lag: Family<Vec<(String, String)>, Gauge>,
}

impl Series {
    fn set(&self, sample: &BackupSample) {
        self.lag.set(sample.archive_lag_seconds);
        self.spool.set(clamp(sample.archive_spool_bytes));
        // The archiver's count only grows while it runs: the counter takes
        // what it has not counted yet.
        let before = self
            .counted
            .fetch_max(sample.archive_failures_total, Ordering::AcqRel);
        if sample.archive_failures_total > before {
            self.failures.inc_by(sample.archive_failures_total - before);
        }
        self.missing.set(clamp(sample.archive_missing_segments));
        self.age.set(sample.base_backup_age_seconds);
        self.duration.set(sample.base_backup_duration_seconds);
        self.fenced.set(i64::from(sample.fenced));
    }
}

impl Series {
    /// One value per slot that measures a lag; a slot that is gone, or
    /// invalidated, leaves the series.
    fn set_replicas(&self, slots: &[ReplicaSlot]) {
        self.replica_lag.clear();
        for slot in slots {
            if let Some(lag) = slot.lag_bytes() {
                self.replica_lag
                    .get_or_create(&vec![("slot".to_string(), slot.name.clone())])
                    .set(clamp(lag));
            }
        }
    }
}

fn clamp(n: u64) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Adds the backup series to `metrics`, and sets them from `handle` before
/// each scrape. While the backups are not running, the series keep their
/// last values. A standby sets none until its promotion: the backup age of
/// a chain it does not write would raise the alert of §8.5 (E82).
pub fn register(metrics: &Metrics, handle: BackupsHandle) {
    let series = series(metrics);
    metrics.on_scrape(move || {
        let (series, handle) = (series.clone(), handle.clone());
        async move {
            if let BackupsState::Running(monitor) = handle.state() {
                if !monitor.is_standby() {
                    series.set(&BackupSample::of(&monitor, SystemTime::now()));
                }
                // A failed read keeps the last values: the tab shows why. A
                // standby has no slot: the query answers none.
                if let Ok(slots) = monitor.replicas().await {
                    series.set_replicas(&slots);
                }
            }
        }
    });
}

/// The series, registered in `metrics`.
fn series(metrics: &Metrics) -> Series {
    let series = Series::default();
    metrics.register(
        "brocanth_db_archive_lag_seconds",
        "How long the oldest WAL file has waited in the spool; what a lost volume loses beyond archive_timeout",
        series.lag.clone(),
    );
    metrics.register(
        "brocanth_db_archive_spool_bytes",
        "The WAL waiting in the spool for the store",
        series.spool.clone(),
    );
    metrics.register(
        "brocanth_db_archive_failures",
        "Puts, deletions and listings of the WAL archiver that failed since the start",
        series.failures.clone(),
    );
    metrics.register(
        "brocanth_db_archive_missing_segments",
        "WAL segments missing from the recovery window of the chain, from the scheduler's listing each minute",
        series.missing.clone(),
    );
    metrics.register(
        "brocanth_db_base_backup_age_seconds",
        "Time since the newest base backup on the server's timeline stopped; with none, since the backups started",
        series.age.clone(),
    );
    metrics.register(
        "brocanth_db_base_backup_duration_seconds",
        "How long the last base backup of this process ran, WAL wait included",
        series.duration.clone(),
    );
    metrics.register(
        "brocanth_db_fenced",
        "1 once another server took this backup chain over: archiving and base backups stopped",
        series.fenced.clone(),
    );
    metrics.register(
        "brocanth_db_replica_lag_bytes",
        "Per replication slot: the standby's replay lag while it streams, else the WAL its slot holds on the primary",
        series.replica_lag.clone(),
    );
    series
}

#[cfg(test)]
mod tests {
    use super::*;
    use brocanth_observe::{ObserveConfig, Observer};

    fn value(text: &str, name: &str) -> String {
        text.lines()
            .find_map(|line| line.strip_prefix(&format!("{name} ")))
            .unwrap_or_else(|| panic!("no {name} in\n{text}"))
            .to_string()
    }

    fn sample(failures: u64) -> BackupSample {
        BackupSample {
            archive_lag_seconds: 12.5,
            archive_spool_bytes: 33_554_432,
            archive_failures_total: failures,
            archive_missing_segments: 2,
            base_backup_age_seconds: 3600.0,
            base_backup_duration_seconds: 95.0,
            fenced: true,
        }
    }

    #[test]
    fn each_series_has_its_name_and_its_value() {
        let observer = Observer::new(ObserveConfig::new("backups")).expect("an observer");
        let series = series(observer.metrics());
        series.set(&sample(3));
        let text = observer.metrics().encode();
        assert_eq!(value(&text, "brocanth_db_archive_lag_seconds"), "12.5");
        assert_eq!(value(&text, "brocanth_db_archive_spool_bytes"), "33554432");
        assert_eq!(value(&text, "brocanth_db_archive_failures_total"), "3");
        assert_eq!(value(&text, "brocanth_db_archive_missing_segments"), "2");
        assert_eq!(
            value(&text, "brocanth_db_base_backup_age_seconds"),
            "3600.0"
        );
        assert_eq!(
            value(&text, "brocanth_db_base_backup_duration_seconds"),
            "95.0"
        );
        assert_eq!(value(&text, "brocanth_db_fenced"), "1");
        assert!(
            text.contains("# TYPE brocanth_db_archive_failures counter"),
            "{text}"
        );
    }

    #[test]
    fn the_failure_counter_adds_what_it_has_not_counted() {
        let observer = Observer::new(ObserveConfig::new("backups")).expect("an observer");
        let series = series(observer.metrics());
        series.set(&sample(3));
        series.set(&sample(3));
        series.set(&sample(5));
        let text = observer.metrics().encode();
        assert_eq!(value(&text, "brocanth_db_archive_failures_total"), "5");
    }

    #[test]
    fn the_replica_lag_is_one_value_per_slot_that_measures_one() {
        let observer = Observer::new(ObserveConfig::new("backups")).expect("an observer");
        let series = series(observer.metrics());
        let slot = |name: &str, replay: Option<u64>, retained: Option<u64>| ReplicaSlot {
            name: name.to_string(),
            active: replay.is_some(),
            wal_status: if retained.is_some() {
                "reserved"
            } else {
                "lost"
            }
            .to_string(),
            invalidation_reason: String::new(),
            retained_bytes: retained,
            client: None,
            replay_lag_bytes: replay,
            replay_lag_ms: None,
        };
        series.set_replicas(&[
            slot("brocanth_eu", Some(0), Some(16_384)),
            slot("brocanth_us", None, Some(33_554_432)),
            slot("brocanth_old", None, None),
        ]);
        let text = observer.metrics().encode();
        assert!(
            text.contains("brocanth_db_replica_lag_bytes{slot=\"brocanth_eu\"} 0"),
            "{text}"
        );
        assert!(
            text.contains("brocanth_db_replica_lag_bytes{slot=\"brocanth_us\"} 33554432"),
            "{text}"
        );
        assert!(
            !text.contains("brocanth_old"),
            "an invalidated slot measures nothing"
        );
        // A slot that is gone leaves the series.
        series.set_replicas(&[]);
        assert!(!observer.metrics().encode().contains("slot=\""));
    }

    #[test]
    fn an_unfenced_server_reads_zero() {
        let observer = Observer::new(ObserveConfig::new("backups")).expect("an observer");
        let series = series(observer.metrics());
        let mut fine = sample(0);
        fine.fenced = false;
        series.set(&fine);
        let text = observer.metrics().encode();
        assert_eq!(value(&text, "brocanth_db_fenced"), "0");
    }
}
