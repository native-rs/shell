use native_shell_guard::{Config, Outcome, Target, Timeouts, supervise};
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::{Write, stdout},
    path::{Path, PathBuf},
    process::{self, Command},
    time::{Duration, Instant},
};

fn fixture(mode: &str, path: &Path) -> ! {
    let append = |name| {
        let f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .unwrap();
        writeln!(&f, "{name}").unwrap();
    };
    if mode == "stock" {
        append("stock");
        process::exit(0);
    }
    append("native");
    let send = |bytes| {
        stdout().write_all(bytes).unwrap();
        stdout().flush().unwrap();
    };
    match mode {
        "quit" => {
            send(b"RHQ");
            process::exit(0);
        }
        "session" => {
            send(b"RHE");
            process::exit(77); // OS may terminate a child after confirmed session end.
        }
        "session-hang" => send(b"RHE"),
        "zero" => {
            send(b"R");
            process::exit(0);
        }
        "crash" => {
            send(b"R");
            process::exit(77);
        }
        "no-ready" => (),
        "hang" => send(b"R"),
        "quit-no-exit" => send(b"RHQ"),
        "invalid" => send(b"Q"),
        _ => panic!("invalid native fixture"),
    }
    std::thread::sleep(Duration::from_secs(8));
    process::exit(78);
}

struct Harness {
    _temp: tempfile::TempDir,
    log: PathBuf,
    config: Config,
    timeouts: Timeouts,
}

impl Harness {
    fn new(mode: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        // Copy only our test executable; no actual Shell, Explorer, system
        // tools, credentials, policy, account or UI are involved.
        let executables = ["owned-native.exe", "owned-stock.exe"].map(|n| temp.path().join(n));
        let current = std::env::current_exe().unwrap();
        for path in &executables {
            fs::copy(&current, path).unwrap();
        }
        let log = temp.path().join("spawn-log.txt");
        let target = |index: usize, mode: &str| Target {
            executable: executables[index].clone(),
            arguments: vec![
                "--owned-child-fixture".into(),
                mode.into(),
                log.to_str().unwrap().into(),
            ],
        };
        let config = Config {
            native: target(0, mode),
            stock: target(1, "stock"),
            journal: temp.path().join("session-journal.json"),
        };
        Self {
            _temp: temp,
            log,
            config,
            timeouts: Timeouts {
                ready: Duration::from_millis(750),
                heartbeat: Duration::from_millis(200),
                graceful_exit: Duration::from_millis(200),
            },
        }
    }

    fn result(&self) -> Outcome {
        supervise(self.config.clone(), self.timeouts).unwrap()
    }

    fn journal(&self) -> Value {
        serde_json::from_slice(&fs::read(&self.config.journal).unwrap()).unwrap()
    }

    fn log(&self, expected: &[&str]) {
        let until = Instant::now() + Duration::from_secs(4);
        loop {
            let actual = fs::read_to_string(&self.log).unwrap_or_default();
            if actual.lines().eq(expected.iter().copied()) {
                return;
            }
            assert!(
                Instant::now() < until,
                "local spawn log {actual:?}; expected {expected:?}"
            );
            std::thread::sleep(Duration::from_millis(30));
        }
    }
}

fn fallback_case(mode: &str, reason: &str) {
    let fixture = Harness::new(mode);
    assert!(matches!(
        fixture.result(),
        Outcome::StockStartedUnverified { .. }
    ));
    let state = fixture.journal();
    assert_eq!(state["attempts"], 3);
    assert_eq!(state["stage"], "stock_started_unverified");
    assert_eq!(
        state["failures"],
        serde_json::json!([reason, reason, reason])
    );
    fixture.log(&["native", "native", "native", "stock"]);
    assert_eq!(fixture.result(), Outcome::ManualRecoveryRequired);
    fixture.log(&["native", "native", "native", "stock"]);
    println!("PASS {mode}: 3 attempts, one stock launch unverified, persistent stop");
}

fn main() {
    let args: Vec<_> = std::env::args_os().collect();
    if args.get(1).is_some_and(|it| it == "--owned-child-fixture") {
        assert_eq!(args.len(), 4);
        fixture(args[2].to_str().unwrap(), Path::new(&args[3]));
    }
    for (mode, reason) in [
        ("zero", "exited"),
        ("crash", "exited"),
        ("no-ready", "not_ready"),
        ("hang", "unresponsive"),
        ("quit-no-exit", "missing_quit"),
        ("invalid", "protocol"),
    ] {
        fallback_case(mode, reason);
    }

    let clean = Harness::new("quit");
    assert_eq!(clean.result(), Outcome::RequestedExit);
    assert_eq!(clean.journal()["attempts"], 1);
    clean.log(&["native"]);
    println!("PASS explicit exit, no fallback");

    for (mode, forced) in [("session", false), ("session-hang", true)] {
        let session = Harness::new(mode);
        assert_eq!(session.result(), Outcome::SessionEnding { forced });
        assert_eq!(session.journal()["attempts"], 1);
        assert_eq!(session.journal()["stage"], "session_ending");
        session.log(&["native"]);
        assert_eq!(session.result(), Outcome::ManualRecoveryRequired);
        session.log(&["native"]);
        println!("PASS {mode}: confirmed session end never retries or invokes test fallback");
    }

    let occupied = Harness::new("quit");
    let lease = File::create_new(&occupied.config.journal).unwrap();
    fs::write(
        &occupied.config.journal,
        r#"{"version":1,"attempts":1,"stage":"native_pending","failures":[]}"#,
    )
    .unwrap();
    lease.try_lock().unwrap();
    assert!(supervise(occupied.config.clone(), occupied.timeouts).is_err());
    drop(lease);
    assert_eq!(occupied.result(), Outcome::ManualRecoveryRequired);
    occupied.log(&[]);
    println!("PASS concurrent lease and interrupted native launch never duplicate a child");

    let invalid = Harness::new("quit");
    fs::write(&invalid.config.journal, "{}").unwrap();
    assert!(supervise(invalid.config.clone(), invalid.timeouts).is_err());
    invalid.log(&[]);
    let mut relative = invalid.config.clone();
    relative.native.executable = PathBuf::from("do-not-run.exe");
    assert!(supervise(relative, invalid.timeouts).is_err());
    println!("PASS invalid journal and relative path refused");

    let mut refused = Harness::new("zero");
    let bogus = refused._temp.path().join("not-executable.exe");
    fs::write(&bogus, "not a binary").unwrap();
    refused.config.stock.executable = bogus;
    assert_eq!(refused.result(), Outcome::StockStartFailed);
    assert_eq!(refused.journal()["stage"], "stock_start_failed");
    refused.log(&["native", "native", "native"]);
    println!("PASS failed stock spawn is not claimed as recovery");

    let cli = Harness::new("zero");
    let file = cli._temp.path().join("test-config.json");
    fs::write(&file, serde_json::to_vec(&cli.config).unwrap()).unwrap();
    let command = Command::new(env!("CARGO_BIN_EXE_ShellGuard"))
        .args([std::ffi::OsStr::new("--config"), file.as_os_str()])
        .output()
        .unwrap();
    assert_eq!(command.status.code(), Some(10), "{command:?}");
    let outcome: Outcome = serde_json::from_slice(&command.stdout).unwrap();
    assert!(matches!(outcome, Outcome::StockStartedUnverified { .. }));
    cli.log(&["native", "native", "native", "stock"]);
    println!("PASS exact CLI config and non-success code for unverified recovery");
}
