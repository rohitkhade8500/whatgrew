#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::{
    drive_volume_id, list_fixed_drives, record_drive, record_drive_with_folders,
    record_drive_with_observer, record_drive_with_stop, volume_id_for_path, ConsoleCtrlGuard,
};

#[cfg(any(windows, test))]
mod volume_logic;

#[cfg(not(windows))]
mod unsupported;
#[cfg(not(windows))]
pub use self::unsupported::{
    drive_volume_id, list_fixed_drives, record_drive, record_drive_with_folders,
    record_drive_with_observer, record_drive_with_stop, volume_id_for_path,
};
