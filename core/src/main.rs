#![forbid(unsafe_code)]

use std::env;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use whatgrew::model::{parse_record_seconds, DriveLetter, RecordingTarget, MAX_FOLDERS};
use whatgrew::{
    record_target_with_folders, replay_file_any, serialize_session_document, CoreError, RawSample,
    SampleObserver, ScanStatusObserver, StopToken,
};

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Help,
    Replay {
        path: OsString,
    },
    Record {
        target: RecordingTarget,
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

fn usage_text() -> &'static str {
    if cfg!(windows) {
        "Usage:\n  whatgrew replay <session.json>\n  whatgrew record --drive <X:> --seconds <1..300> [--folder <path>]...\n"
    } else if cfg!(any(target_os = "linux", target_os = "macos")) {
        "Usage:\n  whatgrew replay <session.json>\n  whatgrew record --volume <absolute-local-path> --seconds <1..300> [--folder <path>]...\n"
    } else {
        "Usage:\n  whatgrew replay <session.json>\n"
    }
}

fn parse_args<I>(args: I) -> Result<Command, CoreError>
where
    I: IntoIterator<Item = OsString>,
{
    let is_windows = cfg!(windows);
    let is_unix_supported = cfg!(any(target_os = "linux", target_os = "macos"));
    parse_args_for_platform(args, is_windows, is_unix_supported)
}

fn parse_args_for_platform<I>(
    args: I,
    is_windows: bool,
    is_unix_supported: bool,
) -> Result<Command, CoreError>
where
    I: IntoIterator<Item = OsString>,
{
    let mut iter = args.into_iter();
    let Some(verb_os) = iter.next() else {
        return Err(CoreError::InvalidArguments);
    };
    let verb = verb_os.to_str().ok_or(CoreError::InvalidArguments)?;

    match verb {
        "--help" | "-h" => {
            if iter.next().is_some() {
                return Err(CoreError::InvalidArguments);
            }
            Ok(Command::Help)
        }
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
            let mut volume: Option<RecordingTarget> = None;
            let mut seconds: Option<u64> = None;
            let mut folders: Vec<PathBuf> = Vec::new();

            while let Some(flag_os) = iter.next() {
                let flag = flag_os.to_str().ok_or(CoreError::InvalidArguments)?;
                match flag {
                    "--drive" => {
                        if !is_windows || drive.is_some() || volume.is_some() {
                            return Err(CoreError::InvalidArguments);
                        }
                        let val_os = iter.next().ok_or(CoreError::InvalidArguments)?;
                        let val = val_os.to_str().ok_or(CoreError::InvalidDrive)?;
                        drive = Some(DriveLetter::parse(val)?);
                    }
                    "--volume" => {
                        if !is_unix_supported || volume.is_some() || drive.is_some() {
                            return Err(CoreError::InvalidArguments);
                        }
                        let val_os = iter.next().ok_or(CoreError::InvalidArguments)?;
                        volume = Some(RecordingTarget::parse_unix_path(&val_os)?);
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

            let target = match (drive, volume) {
                (Some(d), None) if is_windows => RecordingTarget::WindowsDrive(d),
                (None, Some(v)) if is_unix_supported => v,
                _ => return Err(CoreError::InvalidArguments),
            };
            let seconds = seconds.ok_or(CoreError::InvalidArguments)?;
            Ok(Command::Record {
                target,
                seconds,
                folders,
            })
        }
        _ => Err(CoreError::InvalidArguments),
    }
}

#[cfg(windows)]
fn execute_record(
    target: &RecordingTarget,
    seconds: u64,
    folders: &[PathBuf],
) -> Result<whatgrew::SessionDocument, CoreError> {
    use whatgrew::{CancelToken, ConsoleCtrlGuard};

    let stop = StopToken::new();
    let mut sample_obs = NoopSampleObserver;
    let mut scan_obs = NoopScanStatusObserver;
    if let Some(guard) = ConsoleCtrlGuard::install() {
        record_target_with_folders(
            target,
            seconds,
            folders,
            guard.cancel_flag(),
            &stop,
            &mut sample_obs,
            &mut scan_obs,
        )
    } else {
        let cancel = CancelToken::new();
        record_target_with_folders(
            target,
            seconds,
            folders,
            &cancel,
            &stop,
            &mut sample_obs,
            &mut scan_obs,
        )
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn execute_record(
    target: &RecordingTarget,
    seconds: u64,
    folders: &[PathBuf],
) -> Result<whatgrew::SessionDocument, CoreError> {
    use whatgrew::{CancelToken, SignalCancelGuard};

    let stop = StopToken::new();
    let mut sample_obs = NoopSampleObserver;
    let mut scan_obs = NoopScanStatusObserver;
    if let Some(guard) = SignalCancelGuard::install() {
        record_target_with_folders(
            target,
            seconds,
            folders,
            guard.cancel_flag(),
            &stop,
            &mut sample_obs,
            &mut scan_obs,
        )
    } else {
        let cancel = CancelToken::new();
        record_target_with_folders(
            target,
            seconds,
            folders,
            &cancel,
            &stop,
            &mut sample_obs,
            &mut scan_obs,
        )
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn execute_record(
    target: &RecordingTarget,
    seconds: u64,
    folders: &[PathBuf],
) -> Result<whatgrew::SessionDocument, CoreError> {
    let cancel = whatgrew::CancelToken::new();
    let stop = StopToken::new();
    let mut sample_obs = NoopSampleObserver;
    let mut scan_obs = NoopScanStatusObserver;
    record_target_with_folders(
        target,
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
        Command::Help => usage_text().to_string(),
        Command::Replay { path } => {
            let doc = replay_file_any(Path::new(&path))?;
            serialize_session_document(&doc)
        }
        Command::Record {
            target,
            seconds,
            folders,
        } => {
            let doc = execute_record(&target, seconds, &folders)?;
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
    fn parses_help_flag() {
        assert_eq!(parse_args(os_args(&["--help"])), Ok(Command::Help));
        assert_eq!(parse_args(os_args(&["-h"])), Ok(Command::Help));
        assert_eq!(
            parse_args(os_args(&["--help", "extra"])),
            Err(CoreError::InvalidArguments)
        );
    }

    #[test]
    fn parses_record_flags_on_windows_and_unix() {
        let a = parse_args_for_platform(
            os_args(&["record", "--drive", "c:", "--seconds", "15"]),
            true,
            false,
        )
        .unwrap();
        let b = parse_args_for_platform(
            os_args(&["record", "--seconds", "15", "--drive", "C:"]),
            true,
            false,
        )
        .unwrap();
        assert_eq!(a, b);

        let unix = parse_args_for_platform(
            os_args(&[
                "record",
                "--volume",
                "/mnt/work",
                "--seconds",
                "15",
                "--folder",
                "/mnt/work/build",
            ]),
            false,
            true,
        )
        .unwrap();
        assert_eq!(
            unix,
            Command::Record {
                target: RecordingTarget::UnixPath(PathBuf::from("/mnt/work")),
                seconds: 15,
                folders: vec![PathBuf::from("/mnt/work/build")],
            }
        );
    }

    #[test]
    fn rejects_wrong_platform_conflicting_and_invalid_volume_flags() {
        // Windows rejects --volume and conflicting flags.
        assert_eq!(
            parse_args_for_platform(
                os_args(&["record", "--volume", "/tmp", "--seconds", "15"]),
                true,
                false
            ),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args_for_platform(
                os_args(&[
                    "record",
                    "--drive",
                    "C:",
                    "--volume",
                    "/tmp",
                    "--seconds",
                    "15"
                ]),
                true,
                false
            ),
            Err(CoreError::InvalidArguments)
        );

        // Unix rejects --drive, conflicting flags, duplicate --volume, and relative paths.
        assert_eq!(
            parse_args_for_platform(
                os_args(&["record", "--drive", "C:", "--seconds", "15"]),
                false,
                true
            ),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args_for_platform(
                os_args(&[
                    "record",
                    "--volume",
                    "/tmp",
                    "--drive",
                    "C:",
                    "--seconds",
                    "15"
                ]),
                false,
                true
            ),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args_for_platform(
                os_args(&[
                    "record",
                    "--volume",
                    "/a",
                    "--volume",
                    "/b",
                    "--seconds",
                    "15"
                ]),
                false,
                true
            ),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args_for_platform(
                os_args(&["record", "--volume", "relative", "--seconds", "15"]),
                false,
                true
            ),
            Err(CoreError::InvalidVolumePath)
        );

        // Unsupported platform rejects both flags.
        assert_eq!(
            parse_args_for_platform(
                os_args(&["record", "--volume", "/tmp", "--seconds", "15"]),
                false,
                false
            ),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args_for_platform(
                os_args(&["record", "--drive", "C:", "--seconds", "15"]),
                false,
                false
            ),
            Err(CoreError::InvalidArguments)
        );
    }

    #[test]
    fn parses_repeatable_folder_flags_and_enforces_max_eight() {
        let cmd = parse_args_for_platform(
            os_args(&[
                "record",
                "--drive",
                "C:",
                "--seconds",
                "15",
                "--folder",
                "dir one",
                "--folder",
                "dir two",
            ]),
            true,
            false,
        )
        .unwrap();
        assert_eq!(
            cmd,
            Command::Record {
                target: RecordingTarget::WindowsDrive(DriveLetter::parse("C:").unwrap()),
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
        let err = parse_args_for_platform(os_args(&args), true, false).unwrap_err();
        assert_eq!(err, CoreError::TooManyFolders);
        assert!(!err.to_string().contains("secret_dir"));

        assert_eq!(
            parse_args_for_platform(
                os_args(&["record", "--drive", "C:", "--seconds", "15", "--folder", ""]),
                true,
                false
            ),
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
            parse_args_for_platform(os_args(&["record", "--drive", "C:"]), true, false),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args_for_platform(os_args(&["record", "--seconds", "15"]), true, false),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args_for_platform(
                os_args(&[
                    "record",
                    "--drive",
                    "C:",
                    "--drive",
                    "D:",
                    "--seconds",
                    "15"
                ]),
                true,
                false
            ),
            Err(CoreError::InvalidArguments)
        );
        assert_eq!(
            parse_args_for_platform(
                os_args(&["record", "--drive", "C:\\", "--seconds", "15"]),
                true,
                false
            ),
            Err(CoreError::InvalidDrive)
        );
        assert_eq!(
            parse_args_for_platform(
                os_args(&["record", "--drive", "C:", "--seconds", "0"]),
                true,
                false
            ),
            Err(CoreError::InvalidDuration)
        );
        assert_eq!(
            parse_args_for_platform(
                os_args(&["record", "--drive", "C:", "--seconds", "301"]),
                true,
                false
            ),
            Err(CoreError::InvalidDuration)
        );
    }
}
