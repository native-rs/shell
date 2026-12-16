use native_shell_guard::{Outcome, Timeouts, supervise_file};
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let flag = args.next();
    let config = args.next();
    if flag.as_deref() != Some(std::ffi::OsStr::new("--config"))
        || config.is_none()
        || args.next().is_some()
    {
        eprintln!("Usage: ShellGuard --config <absolute path to config.json>");
        return ExitCode::from(64);
    }
    match supervise_file(config.unwrap().as_ref(), Timeouts::default()) {
        Ok(outcome) => {
            println!("{}", serde_json::to_string(&outcome).unwrap());
            ExitCode::from(match outcome {
                Outcome::RequestedExit | Outcome::SessionEnding { .. } => 0,
                Outcome::StockStartedUnverified { .. } => 10,
                Outcome::StockStartFailed => 11,
                Outcome::ManualRecoveryRequired => 12,
            })
        }
        Err(error) => {
            eprintln!("ShellGuard refused or could not complete its operation: {error}");
            ExitCode::from(13)
        }
    }
}
