#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use whatgrew::model::{parse_record_seconds, DriveLetter, MAX_FOLDERS};
use whatgrew::{
    record_drive_with_folders, replay_file_any, serialize_session_document, CoreError, RawSample,
    SampleObserver, ScanStatusObserver, StopToken,
};

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Replay {
        path: OsString,
    },
    Record {
        drive: DriveLetter,
        seconds: u64,
        folders: Vec<PathBuf>,
    },
}

struct NoopSampleObserver;

impl SampleObserver for NoopSampleObserver {
    fn on_sample(&mut self, _sample: &RawSample) {}
}

struct NoopScanStatusObserver;

impl ScanStatusObserver for NoopScanStatusObserver {
    fn on_scan_state(&mut self, _active: bool, _finishing: bool) {}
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
            let mut folders: Vec<PathBuf> = Vec::new();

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
                    "--folder" => {
                        let val_os = iter.next().ok_or(CoreError::InvalidArguments)?;
                        if val_os.is_empty() {
                            return Err(CoreError::FolderUnreadable);
                        }
                        if folders.len() >= MAX_FOLDERS {
                            return Err(CoreError::TooManyFolders);
                        }
                        folders.push(PathBuf::from(val_os));
                    }
                    _ => return Err(CoreError::InvalidArguments),
                }
            }

            let drive = drive.ok_or(CoreError::InvalidArguments)?;
            let seconds = seconds.ok_or(CoreError::InvalidArguments)?;
            Ok(Command::Record {
                drive,
                seconds,
                folders,
            })
        }
        _ => Err(CoreError::InvalidArguments),
    }
}

#[cfg(windows)]
fn execute_record(
    drive: DriveLetter,
    seconds: u64,
    folders: &[PathBuf],
) -> Result<whatgrew::SessionDocument, CoreError> {
    use whatgrew::{CancelToken, ConsoleCtrlGuard};

    let stop = StopToken::new();
    let mut sample_obs = NoopSampleObserver;
    let mut scan_obs = NoopScanStatusObserver;
    if let Some(guard) = ConsoleCtrlGuard::install() {
        record_drive_with_folders(
            drive,
            seconds,
            folders,
            guard.cancel_flag(),
            &stop,
            &mut sample_obs,
            &mut scan_obs,
        )
    } else {
        let cancel = CancelToken::new();
        record_drive_with_folders(
            drive,
            seconds,
            folders,
            &cancel,
            &stop,
            &mut sample_obs,
            &mut scan_obs,
        )
    }
}

#[cfg(not(windows))]
fn execute_record(
    drive: DriveLetter,
    seconds: u64,
    folders: &[PathBuf],
) -> Result<whatgrew::SessionDocument, CoreError> {
    let cancel = whatgrew::CancelToken::new();
    let stop = StopToken::new();
    let mut sample_obs = NoopSampleObserver;
    let mut scan_obs = NoopScanStatusObserver;
    record_drive_with_folders(
        drive,
        seconds,
        folders,
        &cancel,
        &stop,
        &mut sample_obs,
        &mut scan_obs,
    )
}

fn run() -> Result<String, CoreError> {
    let command = parse_args(env::args_os().skip(1))?;
    let json = match command {
        Command::Replay { path } => {
            let doc = replay_file_any(Path::new(&path))?;
            serialize_session_document(&doc)
        }
        Command::Record {
            drive,
            seconds,
            folders,
        } => {
            let doc = execute_record(drive, seconds, &folders)?;
            serialize_session_document(&doc)
        }
    };
    Ok(json)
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
    fn parses_repeatable_folder_flags_and_enforces_max_eight() {
        let cmd = parse_args(os_args(&[
            "record",
            "--drive",
            "C:",
            "--seconds",
            "15",
            "--folder",
            "dir one",
            "--folder",
            "dir two",
        ]))
        .unwrap();
        assert_eq!(
            cmd,
            Command::Record {
                drive: DriveLetter::parse("C:").unwrap(),
                seconds: 15,
                folders: vec![PathBuf::from("dir one"), PathBuf::from("dir two")],
            }
        );

        let mut args = vec!["record", "--drive", "C:", "--seconds", "15"];
        let names: Vec<String> = (0..9).map(|i| format!("secret_dir_{i}")).collect();
        for name in &names {
            args.push("--folder");
            args.push(name);
        }
        let err = parse_args(os_args(&args)).unwrap_err();
        assert_eq!(err, CoreError::TooManyFolders);
        assert!(!err.to_string().contains("secret_dir"));

        assert_eq!(
            parse_args(os_args(&[
                "record",
                "--drive",
                "C:",
                "--seconds",
                "15",
                "--folder",
                "",
            ])),
            Err(CoreError::FolderUnreadable)
        );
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
