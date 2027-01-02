//! Runs a whole directory of recorded single-instruction tests.
//!
//! The suites from the SingleStepTests project all have the same
//! shape: a directory of MOO files, one for each form of instruction,
//! and a list of tests their authors have since withdrawn. This runs
//! every test in such a directory and keeps count.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use ferricdos::cpu::CpuModel;

use crate::moo::{self, Register};
use crate::single_step::{Bench, Outcome};

/// How many failures to describe before only counting them.
const FAILURES_TO_SHOW: usize = 20;

/// What came of running a directory of tests.
#[derive(Debug, Default)]
pub struct Tally {
    pub passed: usize,
    pub failed: usize,
    /// Tests of an instruction the processor could not execute.
    pub skipped: usize,
    /// Tests the suite's authors have withdrawn.
    pub withdrawn: usize,
    /// The first few failures, described.
    pub failures: Vec<String>,
    /// Each file that had a test fail or be skipped, with how many did.
    pub troubled: Vec<(String, usize)>,
}

/// The hashes in a suite's list of withdrawn tests. A suite with no
/// such file has withdrawn nothing.
pub fn revoked_hashes(list: &Path) -> HashSet<String> {
    fs::read_to_string(list)
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_ascii_lowercase)
        .collect()
}

/// The flags a suite's `metadata.json` says the instructions of one
/// file leave undefined, as a mask that clears them.
///
/// The later suites describe every opcode in that file, and for some
/// instructions it names more undefined flags than the mask inside
/// the MOO file does. A file is named for its opcode, such as
/// `69.MOO.gz`, or for its opcode and the reg field that picks one
/// instruction of a group, such as `F6.6.MOO.gz`.
fn undefined_flags(metadata: &serde_json::Value, file_name: &str) -> Option<u16> {
    let mut parts = file_name.split('.');
    let opcode = &metadata["opcodes"][parts.next()?];
    let entry = match parts.next()? {
        "MOO" => opcode,
        reg => &opcode["reg"][reg],
    };
    entry["flags-mask"].as_u64().map(|mask| mask as u16)
}

/// The MOO files in a directory, in order of name.
pub fn test_files(dir: &Path) -> Vec<PathBuf> {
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

/// Runs the tests in every MOO file of a directory.
///
/// `cpu` is the name the files must give for the processor they were
/// recorded on. `every` thins the tests out: 1 runs them all, and 10
/// runs every tenth test of each file. `only` picks out the files
/// whose names start with it, and an empty one picks them all.
pub fn run(
    dir: &Path,
    cpu: &str,
    model: CpuModel,
    revoked: &HashSet<String>,
    every: usize,
    only: &str,
) -> Tally {
    let mut tally = Tally::default();
    let metadata = fs::read_to_string(dir.join("metadata.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());

    for path in test_files(dir) {
        let file_name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !file_name.starts_with(only) {
            continue;
        }
        let mut file = moo::read_gz_file(&path)
            .unwrap_or_else(|error| panic!("could not read {file_name}: {error}"));
        let listed = metadata
            .as_ref()
            .and_then(|metadata| undefined_flags(metadata, &file_name));
        if let Some(mask) = listed {
            let own = file.masks.get(Register::Flags).unwrap_or(0xFFFF);
            file.masks.set(Register::Flags, own & mask);
        }
        assert_eq!(file.cpu, cpu, "{file_name} was recorded on another CPU");
        let mut troubles = 0;
        let mut bench = Bench::new(model);

        for test in file.tests.iter().step_by(every.max(1)) {
            if revoked.contains(&test.hash_hex()) {
                tally.withdrawn += 1;
                continue;
            }

            match bench.run(test, &file.masks) {
                Outcome::Passed => tally.passed += 1,
                Outcome::Skipped(_) => {
                    tally.skipped += 1;
                    troubles += 1;
                }
                Outcome::Failed(differences) => {
                    tally.failed += 1;
                    troubles += 1;
                    if tally.failures.len() < FAILURES_TO_SHOW {
                        tally.failures.push(format!(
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
        if troubles > 0 {
            tally.troubled.push((file_name, troubles));
        }
    }

    tally
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata() -> serde_json::Value {
        serde_json::json!({
            "opcodes": {
                "69": { "status": "normal", "flags-mask": 0xF72A },
                "90": { "status": "normal" },
                "F6": {
                    "reg": {
                        "6": { "status": "normal", "flags-mask": 0xF72A },
                        "0": { "status": "normal" }
                    }
                }
            }
        })
    }

    #[test]
    fn a_file_named_for_an_opcode_gets_that_opcodes_mask() {
        assert_eq!(undefined_flags(&metadata(), "69.MOO.gz"), Some(0xF72A));
    }

    #[test]
    fn a_file_named_for_a_member_of_a_group_gets_that_members_mask() {
        assert_eq!(undefined_flags(&metadata(), "F6.6.MOO.gz"), Some(0xF72A));
    }

    #[test]
    fn an_instruction_with_no_undefined_flags_has_no_mask() {
        assert_eq!(undefined_flags(&metadata(), "90.MOO.gz"), None);
        assert_eq!(undefined_flags(&metadata(), "F6.0.MOO.gz"), None);
    }

    #[test]
    fn a_file_the_metadata_does_not_know_has_no_mask() {
        assert_eq!(undefined_flags(&metadata(), "D7.MOO.gz"), None);
        assert_eq!(undefined_flags(&metadata(), "F6.7.MOO.gz"), None);
        assert_eq!(undefined_flags(&serde_json::Value::Null, "69.MOO.gz"), None);
    }

    #[test]
    fn a_suite_with_no_list_has_withdrawn_nothing() {
        let missing = Path::new(env!("CARGO_MANIFEST_DIR")).join("no-such-list.txt");
        assert!(revoked_hashes(&missing).is_empty());
    }
}
