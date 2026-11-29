//! The benchmark the About page offers: a handful of fixed operations, timed,
//! so two machines (or two versions) can be compared without a profiler.
//!
//! Everything runs in a folder of its own under the system temporary directory
//! and is deleted afterwards: the test writes no user data and touches no
//! indexed folder. The counts are small enough to finish in seconds and large
//! enough that the filesystem's caches do not flatter a slow disk completely.
//!
//! The I/O is synchronous on purpose: the caller runs it on a background
//! thread, and a benchmark that awaits between phases measures the wrong thing.
#![allow(clippy::disallowed_methods)]

use std::fs;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::time::{Duration, Instant};

/// How many files the create, list and copy phases make.
pub(super) const FILES: usize = 400;
/// The size of the file hashed, in bytes.
const HASH_BYTES: usize = 32 * 1024 * 1024;
const CHUNK: usize = 1024 * 1024;

/// Which operation a reading belongs to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Phase {
    Create,
    List,
    Copy,
    Hash,
}

impl Phase {
    /// The number of items the phase worked on (files, entries, bytes).
    pub(super) fn items(self) -> u64 {
        match self {
            Self::Create | Self::List | Self::Copy => FILES as u64,
            Self::Hash => HASH_BYTES as u64,
        }
    }
}

/// One measured phase, already reduced to "how much per second".
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Reading {
    pub(super) phase: Phase,
    pub(super) per_second: f64,
}

/// Runs every phase, in order. A phase that fails is reported on its own; the
/// others still run, because one broken operation says nothing about the rest.
pub(super) fn run() -> Vec<Result<Reading, String>> {
    let root = std::env::temp_dir().join(format!("nohrs-speed-test-{}", std::process::id()));
    let result = run_in(&root);
    let _ = fs::remove_dir_all(&root);
    result
}

fn run_in(root: &Path) -> Vec<Result<Reading, String>> {
    let files = root.join("files");
    let copies = root.join("copies");
    let big = root.join("big.bin");
    let mut results = Vec::with_capacity(4);

    results.push(
        time(Phase::Create, || make_files(&files, FILES))
            .map_err(|error| format!("create: {error}")),
    );
    results.push(time(Phase::List, || list_dir(&files)).map_err(|error| format!("list: {error}")));
    results.push(
        time(Phase::Copy, || copy_files(&files, &copies, FILES))
            .map_err(|error| format!("copy: {error}")),
    );
    results.push(time(Phase::Hash, || hash_file(&big)).map_err(|error| format!("hash: {error}")));
    results
}

/// Times `work` and turns the duration into items per second.
fn time(phase: Phase, work: impl FnOnce() -> std::io::Result<()>) -> std::io::Result<Reading> {
    let started = Instant::now();
    work()?;
    let elapsed = started.elapsed();
    Ok(Reading {
        phase,
        per_second: rate(phase.items(), elapsed),
    })
}

/// `items` in `elapsed`, per second; a duration too small to measure reports
/// zero rather than infinity.
fn rate(items: u64, elapsed: Duration) -> f64 {
    if elapsed.is_zero() {
        return 0.0;
    }
    items as f64 / elapsed.as_secs_f64()
}

fn make_files(directory: &Path, count: usize) -> std::io::Result<()> {
    fs::create_dir_all(directory)?;
    for index in 0..count {
        fs::write(directory.join(format!("file-{index:04}.dat")), [])?;
    }
    Ok(())
}

fn list_dir(directory: &Path) -> std::io::Result<()> {
    let mut seen = 0usize;
    for entry in fs::read_dir(directory)? {
        entry?;
        seen += 1;
    }
    if seen != FILES {
        return Err(std::io::Error::other(format!(
            "expected {FILES} entries, found {seen}"
        )));
    }
    Ok(())
}

fn copy_files(from: &Path, to: &Path, count: usize) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for index in 0..count {
        let name = format!("file-{index:04}.dat");
        fs::copy(from.join(&name), to.join(&name))?;
    }
    Ok(())
}

/// Writes `HASH_BYTES` of varied bytes and hashes them, so the reading covers
/// writing, reading and the digest together.
fn hash_file(path: &Path) -> std::io::Result<()> {
    use sha2::{Digest as _, Sha256};
    {
        let mut file = fs::File::create(path)?;
        let mut chunk = vec![0u8; CHUNK];
        let mut written = 0usize;
        while written < HASH_BYTES {
            for (index, byte) in chunk.iter_mut().enumerate() {
                *byte = (written + index) as u8;
            }
            file.write_all(&chunk)?;
            written += chunk.len();
        }
    }
    let mut file = fs::File::open(path)?;
    let mut digest = Sha256::new();
    let mut chunk = vec![0u8; CHUNK];
    loop {
        let read = file.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        digest.update(&chunk[..read]);
    }
    let _ = digest.finalize();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The temporary folder is real I/O; use fewer files so the suite stays fast.
    #[test]
    fn a_run_reports_every_phase_with_a_positive_rate() {
        let root =
            std::env::temp_dir().join(format!("nohrs-speed-test-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        // The phases use `FILES`, which is the real benchmark size; a 400-file
        // create/copy is still well under a second on any disk this runs on.
        let results = run_in(&root);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(results.len(), 4);
        let phases: Vec<Phase> = results
            .iter()
            .filter_map(|result| result.as_ref().ok().map(|reading| reading.phase))
            .collect();
        assert_eq!(
            phases,
            vec![Phase::Create, Phase::List, Phase::Copy, Phase::Hash],
            "{results:?}"
        );
        for result in results {
            let reading = result.expect("every phase ran");
            assert!(
                reading.per_second > 0.0,
                "{:?} reported {}",
                reading.phase,
                reading.per_second
            );
        }
    }

    #[test]
    fn a_phase_that_cannot_run_is_reported_on_its_own() {
        // A file where the `files` folder should go makes create and list fail,
        // while the hash phase still has its own file to work on.
        let root =
            std::env::temp_dir().join(format!("nohrs-speed-test-broken-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("files"), b"not a folder").unwrap();
        let results = run_in(&root);
        let _ = fs::remove_dir_all(&root);
        assert_eq!(results.len(), 4);
        assert!(results[0].is_err(), "creating into a file cannot work");
        assert!(results[1].is_err(), "listing a file cannot work");
        assert!(results[3].is_ok(), "the hash phase is independent");
    }

    #[test]
    fn the_rate_is_items_over_the_time_it_took() {
        assert_eq!(rate(100, Duration::from_secs(2)), 50.0);
        assert_eq!(rate(100, Duration::ZERO), 0.0);
    }
}
