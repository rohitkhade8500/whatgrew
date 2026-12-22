#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsString;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;

use whatgrew::model::{parse_record_seconds, DriveLetter};
use whatgrew::platform::record_drive;
use whatgrew::{replay_file, serialize_session_result, CoreError};

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Replay { path: OsString },
    Record { drive: DriveLetter, seconds: u64 },
}

fn parse_args<I>(args: I) -> Result<Command, CoreError>
where
    I: IntoIterator<Item = OsString>,
{
    let mut iter = args.into_iter();
    let Some(verb_os) = iter.next() else {
        return Err(CoreError::InvalidArguments);
    };
    let verb = verb_os.to_str().ok_or(CoreError::InvalidArguments)?;

    match verb {
        "replay" => {
            let Some(path) = iter.next() else {
                return Err(CoreError::InvalidArguments);
            };
            if path.is_empty() || iter.next().is_some() {
                return Err(CoreError::InvalidArguments);
            }
            Ok(Command::Replay { path })
        }
        "record" => {
            let mut drive: Option<DriveLetter> = None;
            let mut seconds: Option<u64> = None;

            while let Some(flag_os) = iter.next() {
                let flag = flag_os.to_str().ok_or(CoreError::InvalidArguments)?;
                match flag {
                    "--drive" => {
                        if drive.is_some() {
                            return Err(CoreError::InvalidArguments);
                        }
                        let val_os = iter.next().ok_or(CoreError::InvalidArguments)?;
                        let val = val_os.to_str().ok_or(CoreError::InvalidDrive)?;
                        drive = Some(DriveLetter::parse(val)?);
                    }
                    "--seconds" => {
                        if seconds.is_some() {
                            return Err(CoreError::InvalidArguments);
                        }
                        let val_os = iter.next().ok_or(CoreError::InvalidArguments)?;
                        let val = val_os.to_str().ok_or(CoreError::InvalidDuration)?;
                        seconds = Some(parse_record_seconds(val)?);
                    }
                    _ => return Err(CoreError::InvalidArguments),
                }
            }

            let drive = drive.ok_or(CoreError::InvalidArguments)?;
            let seconds = seconds.ok_or(CoreError::InvalidArguments)?;
            Ok(Command::Record { drive, seconds })
        }
        _ => Err(CoreError::InvalidArguments),
    }
}

#[cfg(windows)]
fn execute_record(drive: DriveLetter, seconds: u64) -> Result<whatgrew::SessionResult, CoreError> {
    use whatgrew::{CancelToken, ConsoleCtrlGuard};

    if let Some(guard) = ConsoleCtrlGuard::install() {
        record_drive(drive, seconds, guard.cancel_flag())
    } else {
        let cancel = CancelToken::new();
        record_drive(drive, seconds, &cancel)
    }
}

#[cfg(not(windows))]
fn execute_record(drive: DriveLetter, seconds: u64) -> Result<whatgrew::SessionResult, CoreError> {
    let cancel = whatgrew::CancelToken::new();
    record_drive(drive, seconds, &cancel)
}

fn run() -> Result<String, CoreError> {
    let command = parse_args(env::args_os().skip(1))?;
    let result = match command {
        Command::Replay { path } => replay_file(Path::new(&path))?,
        Command::Record { drive, seconds } => execute_record(drive, seconds)?,
    };
    Ok(serialize_session_result(&result))
}

fn main() -> ExitCode {
    match run() {
        Ok(json) => {
            let mut stdout = std::io::stdout().lock();
            if stdout.write_all(json.as_bytes()).is_err() || stdout.flush().is_err() {
                let _ = writeln!(std::io::stderr().lock(), "{}", CoreError::OutputError);
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            let _ = writeln!(std::io::stderr().lock(), "{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os_args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn parses_replay_with_spaces_in_path() {
        let cmd = parse_args(os_args(&["replay", "folder with spaces/session file.json"])).unwrap();
        assert_eq!(
            cmd,
            Command::Replay {
                path: OsString::from("folder with spaces/session file.json"),
            }
        );
    }

    #[test]
    fn parses_record_flags_in_either_order() {
        let a = parse_args(os_args(&["record", "--drive", "c:", "--seconds", "15"])).unwrap();
        let b = parse_args(os_args(&["record", "--seconds", "15", "--drive", "C:"])).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn rejects_invalid_commands_flags_and_values() {
        assert_eq!(parse_args(os_args(&[])), Err(CoreError::InvalidArguments));
        assert_eq!(
            parse_args(os_args(&["unknown"])),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args(os_args(&["replay"])),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args(os_args(&["replay", ""])),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args(os_args(&["replay", "a.json", "extra"])),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args(os_args(&["record", "--drive", "C:"])),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args(os_args(&["record", "--seconds", "15"])),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args(os_args(&[
                "record",
                "--drive",
                "C:",
                "--drive",
                "D:",
                "--seconds",
                "15",
            ])),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args(os_args(&["record", "--drive", "C:\\", "--seconds", "15"])),
            Err(CoreError::InvalidDrive)
        );
        assert_eq!(
            parse_args(os_args(&["record", "--drive", "C:", "--seconds", "0"])),
            Err(CoreError::InvalidDuration)
        );
        assert_eq!(
            parse_args(os_args(&["record", "--drive", "C:", "--seconds", "301"])),
            Err(CoreError::InvalidDuration)
        );
    }
}
