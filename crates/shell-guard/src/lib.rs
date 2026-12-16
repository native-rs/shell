//! Manual, isolated session supervisor; never reads or edits Windows shell policy.
//! Inputs are trusted installer-owned files, not user-supplied commands.
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, Write},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

const MAX_ATTEMPTS: u8 = 3;
const MAX_INPUT: u64 = 64 * 1024;
const TICK: Duration = Duration::from_millis(25);
const READY: u8 = b'R';
const HEARTBEAT: u8 = b'H';
const REQUESTED_EXIT: u8 = b'Q';
const SESSION_ENDING: u8 = b'E';

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub executable: PathBuf,
    #[serde(default)]
    pub arguments: Vec<String>,
}

impl Target {
    fn resolve(&mut self, current: &Path) -> io::Result<()> {
        self.executable = absolute_file(&self.executable)?;
        if self.executable == current || self.arguments.len() > 32 {
            return Err(io::Error::other("invalid target"));
        }
        #[cfg(windows)]
        if !self
            .executable
            .extension()
            .and_then(|it| it.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err(io::Error::other(
                "Windows target must be an .exe, not a script",
            ));
        }
        Ok(())
    }

    fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .args(&self.arguments)
            .current_dir(
                self.executable
                    .parent()
                    .expect("absolute, existing executable"),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub native: Target,
    pub stock: Target,
    pub journal: PathBuf,
}

#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    pub ready: Duration,
    pub heartbeat: Duration,
    pub graceful_exit: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            ready: Duration::from_secs(15),
            heartbeat: Duration::from_secs(15),
            graceful_exit: Duration::from_secs(3),
        }
    }
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    RequestedExit,
    SessionEnding { forced: bool },
    StockStartedUnverified { pid: u32 },
    StockStartFailed,
    ManualRecoveryRequired,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Stage {
    CanTry,
    NativePending,
    RequestedExit,
    SessionEnding,
    StockPending,
    StockStartedUnverified,
    StockStartFailed,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Failure {
    Spawn,
    Exited,
    NotReady,
    Unresponsive,
    MissingQuit,
    Protocol,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct State {
    version: u8,
    attempts: u8,
    stage: Stage,
    failures: Vec<Failure>,
}

struct Journal {
    file: File,
    state: State,
}

impl Journal {
    fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() || path.parent().is_none_or(|p| !p.is_dir()) {
            return Err(io::Error::other(
                "journal must be in an existing isolated absolute directory",
            ));
        }
        if fs::symlink_metadata(path).is_ok_and(|metadata| !metadata.file_type().is_file()) {
            return Err(io::Error::other("journal must be a regular file"));
        }
        let (file, fresh) = match OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(file) => (file, true),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                (OpenOptions::new().read(true).write(true).open(path)?, false)
            }
            Err(error) => return Err(error),
        };
        // One supervisor at a time, released by its OS on exit.
        file.try_lock()
            .map_err(|error| io::Error::other(format!("journal lease: {error}")))?;
        let state = if fresh {
            State {
                version: 1,
                attempts: 0,
                stage: Stage::CanTry,
                failures: Vec::new(),
            }
        } else {
            let state: State = decode(&file)?;
            if state.version != 1
                || state.attempts > MAX_ATTEMPTS
                || state.failures.len() > usize::from(state.attempts)
                || (state.stage == Stage::CanTry
                    && state.failures.len() != usize::from(state.attempts))
            {
                return Err(io::Error::other(
                    "invalid journal; manual recovery required",
                ));
            }
            state
        };
        let mut journal = Self { file, state };
        if fresh {
            journal.persist()?;
        }
        Ok(journal)
    }

    fn persist(&mut self) -> io::Result<()> {
        let payload = serde_json::to_vec(&self.state)?;
        self.file.seek(io::SeekFrom::Start(0))?;
        self.file.set_len(0)?;
        self.file.write_all(&payload)?;
        self.file.sync_all()
    }

    fn mark(&mut self, stage: Stage) -> io::Result<()> {
        self.state.stage = stage;
        self.persist()
    }
}

fn absolute_file(path: &Path) -> io::Result<PathBuf> {
    if !path.is_absolute() {
        return Err(io::Error::other("explicit absolute file path required"));
    }
    let path = path.canonicalize()?;
    if !path.is_file() {
        return Err(io::Error::other("expected an existing file"));
    }
    Ok(path)
}

fn decode<T: DeserializeOwned>(input: impl Read) -> io::Result<T> {
    let mut buf = Vec::new();
    input.take(MAX_INPUT + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_INPUT {
        return Err(io::Error::other("input exceeds size limit"));
    }
    Ok(serde_json::from_slice(&buf)?)
}

pub fn supervise_file(config: &Path, timeouts: Timeouts) -> io::Result<Outcome> {
    let config = absolute_file(config)?;
    let parsed: Config = decode(File::open(&config)?)?;
    // Refuse the configuration as a journal before opening in write mode.
    if parsed.journal.canonicalize().is_ok_and(|p| p == config) {
        return Err(io::Error::other("journal aliases configuration"));
    }
    supervise(parsed, timeouts)
}

pub fn supervise(mut config: Config, timeouts: Timeouts) -> io::Result<Outcome> {
    let current = std::env::current_exe()?.canonicalize()?;
    config.native.resolve(&current)?;
    config.stock.resolve(&current)?;
    if config.native.executable == config.stock.executable {
        return Err(io::Error::other(
            "native and stock targets must be different executables",
        ));
    }
    if config.journal.canonicalize().is_ok_and(|p| {
        p == current || p == config.native.executable || p == config.stock.executable
    }) {
        return Err(io::Error::other("journal aliases an executable"));
    }
    let mut journal = Journal::open(&config.journal)?;
    // Interrupted native or stock start is ambiguous: do not start a second process.
    if journal.state.stage != Stage::CanTry {
        return Ok(Outcome::ManualRecoveryRequired);
    }
    while journal.state.attempts < MAX_ATTEMPTS {
        journal.state.attempts += 1;
        journal.mark(Stage::NativePending)?;
        let failure = match config
            .native
            .command()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
        {
            Ok(mut child) => match watch(&mut child, timeouts) {
                Ok(Watch::RequestedExit) => {
                    journal.mark(Stage::RequestedExit)?;
                    return Ok(Outcome::RequestedExit);
                }
                Ok(Watch::SessionEnding { forced }) => {
                    journal.mark(Stage::SessionEnding)?;
                    return Ok(Outcome::SessionEnding { forced });
                }
                Ok(Watch::Fault(reason)) => reason,
                Err(error) => {
                    // Handle is for our child exclusively, not a PID obtained from the OS.
                    let _ = terminate(&mut child);
                    return Err(error);
                }
            },
            Err(_) => Failure::Spawn,
        };
        journal.state.failures.push(failure);
        journal.mark(Stage::CanTry)?;
    }

    journal.mark(Stage::StockPending)?;
    match config.stock.command().spawn() {
        Ok(child) => {
            let pid = child.id();
            journal.mark(Stage::StockStartedUnverified)?;
            Ok(Outcome::StockStartedUnverified { pid })
        }
        Err(_) => {
            journal.mark(Stage::StockStartFailed)?;
            Ok(Outcome::StockStartFailed)
        }
    }
}

fn terminate(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_none() {
        if let Err(error) = child.kill()
            && child.try_wait()?.is_none()
        {
            return Err(error);
        }
        child.wait()?;
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Phase {
    AwaitReady,
    Alive,
    Quit,
    Ending,
}

enum Watch {
    RequestedExit,
    SessionEnding { forced: bool },
    Fault(Failure),
}

fn handle(byte: u8, phase: Phase, timeouts: Timeouts) -> Option<(Phase, Duration)> {
    match (byte, phase) {
        (READY, Phase::AwaitReady) | (HEARTBEAT, Phase::Alive) => {
            Some((Phase::Alive, timeouts.heartbeat))
        }
        (REQUESTED_EXIT, Phase::Alive) => Some((Phase::Quit, timeouts.graceful_exit)),
        (SESSION_ENDING, Phase::AwaitReady | Phase::Alive | Phase::Quit) => {
            Some((Phase::Ending, timeouts.graceful_exit))
        }
        (HEARTBEAT | REQUESTED_EXIT | SESSION_ENDING, Phase::Ending) => None,
        _ => None,
    }
}

fn watch(child: &mut Child, timeouts: Timeouts) -> io::Result<Watch> {
    // Nobody may inherit this write end. The Windows preview treats loss of
    // this pipe as loss of the guard independently of the visible UI loop.
    let _lifetime = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("no child lifetime pipe"))?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("no child protocol pipe"))?;
    let (send, receive) = mpsc::sync_channel(8);
    thread::Builder::new()
        .name("native-child-protocol".into())
        .spawn(move || {
            let mut byte = [0];
            while matches!(stdout.read(&mut byte), Ok(1)) {
                if send.send(byte[0]).is_err() {
                    break;
                }
            }
        })?;
    let mut phase = Phase::AwaitReady;
    let mut deadline = Instant::now() + timeouts.ready;
    let mut closed = false;
    loop {
        if let Some(status) = child.try_wait()? {
            // In fast closures Q can still be in the pipe. Never use exit 0 as
            // consent on its own. Bounded even if inherited stdout stays open.
            for _ in 0..10 {
                match receive.recv_timeout(TICK) {
                    Ok(byte) => match handle(byte, phase, timeouts) {
                        Some((next, _)) => phase = next,
                        None if matches!(phase, Phase::Ending) => (),
                        None => return Ok(Watch::Fault(Failure::Protocol)),
                    },
                    Err(_) => break,
                }
            }
            return Ok(match phase {
                Phase::Ending => Watch::SessionEnding { forced: false },
                Phase::Quit if status.success() => Watch::RequestedExit,
                _ => Watch::Fault(Failure::Exited),
            });
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            terminate(child)?;
            return Ok(match phase {
                Phase::AwaitReady => Watch::Fault(Failure::NotReady),
                Phase::Alive => Watch::Fault(Failure::Unresponsive),
                Phase::Quit => Watch::Fault(Failure::MissingQuit),
                Phase::Ending => Watch::SessionEnding { forced: true },
            });
        }
        let tick = remaining.min(TICK);
        if closed {
            thread::sleep(tick);
            continue;
        }
        match receive.recv_timeout(tick) {
            Ok(byte) => {
                if matches!(phase, Phase::Ending) {
                    // Irrevocable and no byte can extend the cleanup window.
                    continue;
                }
                let Some((next, timeout)) = handle(byte, phase, timeouts) else {
                    terminate(child)?;
                    return Ok(Watch::Fault(Failure::Protocol));
                };
                phase = next;
                deadline = Instant::now() + timeout;
            }
            Err(RecvTimeoutError::Disconnected) => closed = true,
            Err(RecvTimeoutError::Timeout) => (),
        }
    }
}
