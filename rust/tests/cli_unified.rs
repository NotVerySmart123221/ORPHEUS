//! Integration tests for the unified `orpheus` CLI (`play` / `serve` / `doctor` / `check-runtime`).

use std::process::Command;

use orpheus_casc::mini_install::MiniInstall;

fn orpheus_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_orpheus"))
}

#[test]
fn unified_cli_help_lists_all_four_subcommands() {
    let out = orpheus_bin().arg("--help").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    for sub in ["play", "serve", "doctor", "check-runtime"] {
        assert!(stdout.contains(sub), "missing subcommand {sub} in --help");
        let sub_out = orpheus_bin().args([sub, "--help"]).output().unwrap();
        assert!(
            sub_out.status.success(),
            "`orpheus {sub} --help` failed: {}",
            String::from_utf8_lossy(&sub_out.stderr)
        );
    }
}

#[test]
fn check_runtime_rejects_empty_runtime_directory() {
    let empty = tempfile::tempdir().unwrap();
    let out = orpheus_bin()
        .args(["check-runtime", "--runtime"])
        .arg(empty.path())
        .env_remove("ORPHEUS_RUNTIME_DIR")
        .env_remove("ORPHEUS_GAME_DIR")
        .env_remove("ORPHEUS_GAME_EXE")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("missing") || stderr.contains("runtime"),
        "unexpected stderr: {stderr}"
    );
}

#[test]
fn doctor_reports_valid_104319_install_and_missing_runtime() {
    let temp = tempfile::tempdir().unwrap();
    let install_dir = temp.path().join("Overwatch");
    let runtime_dir = temp.path().join("missing-runtime");
    MiniInstall::default().write(&install_dir);

    let out = orpheus_bin()
        .args(["doctor", "--game"])
        .arg(&install_dir)
        .arg("--runtime")
        .arg(&runtime_dir)
        .env_remove("ORPHEUS_RUNTIME_DIR")
        .env_remove("ORPHEUS_GAME_DIR")
        .env_remove("ORPHEUS_GAME_EXE")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("[OK]   Overwatch install:"),
        "expected [OK] install line, got:\n{stdout}"
    );
    assert!(
        stdout.contains("1.74.0.0.104319"),
        "expected 104319 build string, got:\n{stdout}"
    );
    assert!(
        stdout.contains("[FAIL] Runtime pack directory not found"),
        "expected missing runtime line, got:\n{stdout}"
    );
}

#[test]
fn stage_progress_and_terminal_progress_emit_plain_lines_under_env_override() {
    use orpheus_assets::{ProgressEvent, RenderMode, StageProgress, TerminalProgress};
    assert_eq!(
        RenderMode::from_env_and_tty(Some("plain"), true),
        RenderMode::Plain
    );
    let term = TerminalProgress::with_mode(RenderMode::Plain);
    let mut out = Vec::new();
    term.render_to(
        &mut out,
        &ProgressEvent {
            step_index: 1,
            total_steps: 19,
            step_name: "client",
            sub_done: 0,
            sub_total: 1,
            detail: String::new(),
        },
    )
    .unwrap();
    term.finish_to(&mut out, "Derived 104319 runtime").unwrap();
    let stages = StageProgress::with_mode(4, RenderMode::Plain);
    stages
        .stage_to(&mut out, 1, "Checking / deriving 104319 runtime pack")
        .unwrap();
    stages
        .complete_to(&mut out, "Overwatch.exe running")
        .unwrap();
    let text = String::from_utf8(out).unwrap();
    assert!(text.contains("[1/19   0%] client"));
    assert!(text.contains("[done 100%] Derived 104319 runtime"));
    assert!(text.contains("[Stage 1/4   0%] Checking / deriving 104319 runtime pack"));
    assert!(text.contains("[Stage 4/4 100%] Overwatch.exe running"));
}
