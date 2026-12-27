//! The clock of the timing tests: the CPU time of the test's thread, and
//! the median ratio of paired samples.
//!
//! A timing test asserts that two paths do the same work: the same argon2
//! hash, the same store calls. Wall time also counts the time the thread
//! waits for a core. Under load (load average 200 on 12 cores) that wait is
//! most of a sample, and two medians of wall time differ by more than 2x
//! for the same work. The CPU time of the thread counts the work only. Each
//! timing test runs on Tokio's current-thread runtime against the memory
//! store, and the hasher spawns no thread, so all the work of a call runs on
//! the test's thread.
//!
//! A core can also be fast or slow (performance and efficiency cores), and
//! the scheduler moves the thread between them. So the samples come in
//! pairs, the two paths back to back, and the statistic is the median of
//! the ratios of the pairs. Without the fix a test guards against, the
//! ratio is in the hundreds.

use std::future::Future;
use std::time::Duration;

/// The CPU time this thread has used.
pub fn thread_cpu() -> Duration {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `t` is a valid, writable `timespec`.
    let rc = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
    assert_eq!(rc, 0, "clock_gettime(CLOCK_THREAD_CPUTIME_ID) failed");
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

/// The CPU time that `f` uses on this thread.
pub fn cpu<T>(f: impl FnOnce() -> T) -> Duration {
    let start = thread_cpu();
    let _ = f();
    thread_cpu() - start
}

/// The CPU time that `f` uses on this thread, up to its end. Run it on a
/// current-thread runtime, so that no other thread polls it.
pub async fn cpu_async<F: Future>(f: F) -> Duration {
    let start = thread_cpu();
    let _ = f.await;
    thread_cpu() - start
}

/// The median of `a / b` over the pairs.
pub fn median_ratio(pairs: &[(Duration, Duration)]) -> f64 {
    let mut ratios: Vec<f64> = pairs
        .iter()
        .map(|(a, b)| a.as_secs_f64() / b.as_secs_f64().max(f64::EPSILON))
        .collect();
    ratios.sort_unstable_by(f64::total_cmp);
    ratios[ratios.len() / 2]
}

/// The median of each side of the pairs, for the failure message.
pub fn medians(pairs: &[(Duration, Duration)]) -> (Duration, Duration) {
    let median = |mut side: Vec<Duration>| {
        side.sort_unstable();
        side[side.len() / 2]
    };
    (
        median(pairs.iter().map(|p| p.0).collect()),
        median(pairs.iter().map(|p| p.1).collect()),
    )
}
