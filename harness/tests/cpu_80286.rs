//! Checks the processor against tests recorded from a real 80286 in
//! real mode.
//!
//! The tests come from the SingleStepTests 80286 project and are not
//! kept in this repository. Run `scripts/fetch-testdata.sh 80286` to
//! download them. Without them, this test reports that it was skipped
//! and passes.
//!
//! There are about a million and a half of them. An optimized build
//! (`cargo test --release`) runs them all in about ten seconds. An
//! ordinary build is several times slower, so it runs every tenth
//! test of each file instead, in about twenty seconds. The environment variable
//! `FERRICDOS_EVERY` overrides either: `FERRICDOS_EVERY=1` runs them
//! all. `FERRICDOS_ONLY=F6` runs only the files whose names start
//! that way.

use std::path::{Path, PathBuf};

use ferricdos::cpu::CpuModel;
use ferricdos_harness::suite;

/// How many of the tests to run unless told: one in this many.
const EVERY: usize = if cfg!(debug_assertions) { 10 } else { 1 };

fn suite_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/80286")
}

#[test]
fn the_80286_matches_real_hardware_in_real_mode() {
    let suite = suite_dir();
    let tests = suite.join("v1_real_mode");
    if !tests.is_dir() {
        eprintln!(
            "SKIPPED: the 80286 hardware tests are not downloaded. \
             Run scripts/fetch-testdata.sh 80286 to fetch them."
        );
        return;
    }
    let every = std::env::var("FERRICDOS_EVERY")
        .ok()
        .and_then(|every| every.parse().ok())
        .unwrap_or(EVERY);

    let revoked = suite::revoked_hashes(&suite.join("revocation_list.txt"));
    let only = std::env::var("FERRICDOS_ONLY").unwrap_or_default();
    let tally = suite::run(&tests, "C286", CpuModel::Intel80286, &revoked, every, &only);

    eprintln!(
        "80286 hardware tests, one in {every}: {} passed, {} failed, \
         {} not implemented yet, {} withdrawn by the suite",
        tally.passed, tally.failed, tally.skipped, tally.withdrawn
    );
    for (file, troubles) in &tally.troubled {
        eprintln!("  {file}: {troubles}");
    }

    assert!(
        tally.failed == 0,
        "{} tests disagree with real hardware. The first {}:\n{}",
        tally.failed,
        tally.failures.len(),
        tally.failures.join("\n")
    );
    assert!(
        tally.skipped == 0,
        "{} tests hit an instruction that is not implemented",
        tally.skipped
    );
    assert!(tally.passed > 0, "no test could be executed");
}
