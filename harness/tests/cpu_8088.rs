//! Checks the processor against tests recorded from a real 8088.
//!
//! The tests come from the SingleStepTests 8088 project and are not kept in
//! this repository. Run `scripts/fetch-testdata.sh` to download them. Without
//! them, this test reports that it was skipped and passes.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use ferricdos::cpu::CpuModel;
use ferricdos_harness::moo;
use ferricdos_harness::single_step::{self, Outcome};

/// How many failures to describe before only counting them.
const FAILURES_TO_SHOW: usize = 20;

fn suite_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../testdata/8088/v3")
}

/// The hashes of tests the suite's authors have withdrawn as faulty.
fn revoked_hashes(suite: &Path) -> HashSet<String> {
    let path = suite.join("revocation_list.txt");
    let list = fs::read_to_string(&path).unwrap_or_else(|error| {
        panic!(
            "could not read {}: {error}. Run scripts/fetch-testdata.sh again.",
            path.display()
        )
    });

    list.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_ascii_lowercase)
        .collect()
}

fn test_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|error| panic!("could not list {}: {error}", dir.display()))
        .map(|entry| entry.expect("a directory entry").path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.ends_with(".MOO.gz"))
        })
        .collect();
    files.sort();
    files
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

    let revoked = revoked_hashes(&suite);
    let files = test_files(&core);
    assert!(!files.is_empty(), "no test files in {}", core.display());

    let mut passed = 0usize;
    let mut skipped = 0usize;
    let mut withdrawn = 0usize;
    let mut failed = 0usize;
    let mut failures = Vec::new();

    for path in &files {
        let file_name = path.file_name().unwrap().to_string_lossy();
        let file = moo::read_gz_file(path)
            .unwrap_or_else(|error| panic!("could not read {file_name}: {error}"));
        assert_eq!(file.cpu, "8088", "{file_name} was recorded on another CPU");

        for test in &file.tests {
            if revoked.contains(&test.hash_hex()) {
                withdrawn += 1;
                continue;
            }

            match single_step::run(test, &file.masks, CpuModel::Intel8088) {
                Outcome::Passed => passed += 1,
                Outcome::Skipped(_) => skipped += 1,
                Outcome::Failed(differences) => {
                    failed += 1;
                    if failures.len() < FAILURES_TO_SHOW {
                        failures.push(format!(
                            "{file_name} test {} ({}, bytes {:02X?}):\n    {}",
                            test.index,
                            test.name,
                            test.bytes,
                            differences.join("\n    ")
                        ));
                    }
                }
            }
        }
    }

    eprintln!(
        "8088 hardware tests: {passed} passed, {failed} failed, \
         {skipped} not implemented yet, {withdrawn} withdrawn by the suite"
    );

    assert!(
        failed == 0,
        "{failed} tests disagree with real hardware. The first {}:\n{}",
        failures.len(),
        failures.join("\n")
    );
    // The 8088 is complete, so an instruction it cannot execute is one it
    // used to be able to.
    assert!(
        skipped == 0,
        "{skipped} tests hit an instruction that is not implemented"
    );
    // If nothing ran at all, the runner is broken, not the processor.
    assert!(passed > 0, "no test could be executed");
}
