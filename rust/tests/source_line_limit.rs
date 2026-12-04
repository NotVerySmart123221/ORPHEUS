//! Source-file physical line-count guardrail and acyclic `orpheus-sim` DAG check.
//!
//! Enforces that every non-test `.rs` source file under `rust/` remains strictly
//! below 1,500 physical lines so oversized monoliths cannot regress, and verifies
//! that `orpheus-sim` maintains zero dependency on `orpheus-lobby`, `orpheus-bnet`,
//! or `orpheus-casc`.

use std::{
    fs,
    path::{Path, PathBuf},
};

const MAX_NON_TEST_LINES: usize = 1_500;

fn is_test_source(path: &Path) -> bool {
    let normalized = path.to_string_lossy().replace('\\', "/");
    if normalized.contains("/tests/") || normalized.contains("/benches/") {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name == "tests.rs" || name.ends_with("_tests.rs") || name.ends_with("_test.rs")
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n == "target") {
                continue;
            }
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

#[test]
fn non_test_rust_source_files_stay_under_1500_lines() {
    let rust_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("rust");
    let mut files = Vec::new();
    collect_rs_files(&rust_root, &mut files);
    assert!(!files.is_empty(), "expected .rs files under rust/");

    let mut violations = Vec::new();
    for path in files {
        if is_test_source(&path) {
            continue;
        }
        let content = fs::read_to_string(&path)
            .unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
        let lines = content.lines().count();
        if lines >= MAX_NON_TEST_LINES {
            let rel = path.strip_prefix(&rust_root).unwrap_or(&path);
            violations.push(format!("{} ({lines} lines)", rel.display()));
        }
    }
    violations.sort();
    assert!(
        violations.is_empty(),
        "Non-test .rs files must be < {MAX_NON_TEST_LINES} physical lines:\n{}",
        violations.join("\n")
    );
}

#[test]
fn orpheus_sim_remains_acyclic_with_zero_lobby_bnet_casc_deps() {
    let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("rust/crates/sim/Cargo.toml");
    let manifest = fs::read_to_string(&manifest_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", manifest_path.display()));
    for forbidden in ["orpheus-lobby", "orpheus-bnet", "orpheus-casc"] {
        assert!(
            !manifest.contains(forbidden),
            "orpheus-sim/Cargo.toml must never depend on {forbidden}"
        );
    }
}
