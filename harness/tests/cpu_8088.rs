//! Checks the processor against tests recorded from a real 8088.
//!
//! The tests come from the SingleStepTests 8088 project and are not kept in
//! this repository. Run `scripts/fetch-testdata.sh` to download them. Without
//! them, this test reports that it was skipped and passes.

use std::path::{Path, PathBuf};

use ferricdos::cpu::CpuModel;
use ferricdos_harness::suite;

fn suite_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/8088/v3")
}

#[test]
fn the_8088_matches_real_hardware() {
    let suite = suite_dir();
    let core = suite.join("minimal/core");
    if !core.is_dir() {
        eprintln!(
            "SKIPPED: the 8088 hardware tests are not downloaded. \
             Run scripts/fetch-testdata.sh to fetch them."
        );
        return;
    }

    let revoked = suite::revoked_hashes(&suite.join("revocation_list.txt"));
    let tally = suite::run(&core, "8088", CpuModel::Intel8088, &revoked, 1, "");

    eprintln!(
        "8088 hardware tests: {} passed, {} failed, \
         {} not implemented yet, {} withdrawn by the suite",
        tally.passed, tally.failed, tally.skipped, tally.withdrawn
    );

    assert!(
        tally.failed == 0,
        "{} tests disagree with real hardware. The first {}:\n{}",
        tally.failed,
        tally.failures.len(),
        tally.failures.join("\n")
    );
    // The 8088 is complete, so an instruction it cannot execute is one it
    // used to be able to.
    assert!(
        tally.skipped == 0,
        "{} tests hit an instruction that is not implemented",
        tally.skipped
    );
    // If nothing ran at all, the runner is broken, not the processor.
    assert!(tally.passed > 0, "no test could be executed");
}
