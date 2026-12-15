//! Independent, non-installing rehearsal only. Never runs Shell, Explorer or system tools.
//! Uses a test-owned child and virtual monotonic milliseconds, not a live OS session.
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;
use std::process::Command;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Decision {
    Stop,
    Retry,
    RequireRecovery,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Journal {
    recent: Vec<u64>,
    latched: bool,
}

impl Journal {
    fn after_exit(&mut self, now: u64, confirmed_shutdown: bool) -> Decision {
        if confirmed_shutdown {
            return Decision::Stop;
        }
        // Every unexpected termination counts, including exit 0 and post-READY exits.
        if self.latched || self.recent.last().is_some_and(|&last| now < last) {
            self.latched = true;
            return Decision::RequireRecovery;
        }
        self.recent.retain(|&t| now.saturating_sub(t) < 60_000);
        self.recent.push(now);
        self.latched = self.recent.len() >= 3;
        if self.latched {
            Decision::RequireRecovery
        } else {
            Decision::Retry
        }
    }
}

// Re-read from disk on every event: a new supervisor may not reset its retry budget.
// Pre-provisioned QA journal only; absent or invalid evidence never grants a retry.
fn recorded_exit(path: &Path, now: u64) -> Decision {
    let update = || -> std::io::Result<Decision> {
        let mut journal: Journal = serde_json::from_slice(&std::fs::read(path)?)?;
        let decision = journal.after_exit(now, false);
        let mut next = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
        serde_json::to_writer(&mut next, &journal)?;
        next.as_file().sync_all()?;
        next.persist(path)?;
        Ok(decision)
    };
    update().unwrap_or(Decision::RequireRecovery)
}

#[test]
#[ignore = "spawned only by the parent test in this executable"]
fn owned_child() {
    let Some(code) = std::env::var("NATIVE_QA_CHILD_RESULT").ok() else {
        return;
    };
    let code = match code.as_str() {
        "0" => 0,
        "77" => 77,
        _ => panic!("unexpected fixture input"),
    };
    println!("SESSION_FIXTURE_READY");
    std::io::stdout().flush().unwrap();
    std::process::exit(code);
}

#[test]
fn rapid_ready_exit_cycles_do_not_escape_the_budget() {
    for code in [0, 77] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("journal.json");
        std::fs::write(&path, serde_json::to_vec(&Journal::default()).unwrap()).unwrap();
        for step in 1..=3 {
            let child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "owned_child", "--ignored", "--nocapture"])
                .env("NATIVE_QA_CHILD_RESULT", code.to_string())
                .output()
                .unwrap();
            assert!(String::from_utf8_lossy(&child.stdout).contains("SESSION_FIXTURE_READY"));
            assert_eq!(child.status.code(), Some(code));
            let expected = if step == 3 {
                Decision::RequireRecovery
            } else {
                Decision::Retry
            };
            assert_eq!(recorded_exit(&path, step * 3001), expected);
        }
        // No fourth launch, even when the 60s window has expired.
        assert_eq!(recorded_exit(&path, 120_000), Decision::RequireRecovery);
    }
}

#[test]
fn missing_or_damaged_evidence_does_not_authorize_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("damaged");
    assert_eq!(recorded_exit(&path, 1), Decision::RequireRecovery);
    std::fs::write(&path, b"{").unwrap();
    assert_eq!(recorded_exit(&path, 1), Decision::RequireRecovery);
}

#[test]
fn expiry_time_reversal_and_confirmed_shutdown_are_distinct() {
    let mut budget = Journal::default();
    assert_eq!(budget.after_exit(1, true), Decision::Stop);
    assert_eq!(budget.after_exit(2, false), Decision::Retry);
    assert_eq!(budget.after_exit(3, false), Decision::Retry);
    assert_eq!(budget.after_exit(60_002, false), Decision::Retry);
    assert_eq!(budget.after_exit(60_001, false), Decision::RequireRecovery);
    assert_eq!(budget.after_exit(60_005, true), Decision::Stop);
}

#[test]
fn one_good_explorer_probe_is_not_a_complete_recovery() {
    struct Receipt {
        policy_restored: bool,
        desktop_responsive: bool,
        taskbar_usable: bool,
        work_areas_restored: bool,
        next_sign_in_verified: bool,
    }
    impl Receipt {
        fn complete(&self) -> bool {
            self.policy_restored
                && self.desktop_responsive
                && self.taskbar_usable
                && self.work_areas_restored
                && self.next_sign_in_verified
        }
    }
    for mask in 0..32 {
        let outcome = Receipt {
            policy_restored: mask & 1 != 0,
            desktop_responsive: mask & 2 != 0,
            taskbar_usable: mask & 4 != 0,
            work_areas_restored: mask & 8 != 0,
            next_sign_in_verified: mask & 16 != 0,
        };
        assert_eq!(outcome.complete(), mask == 31);
    }
}
