#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::{
    list_fixed_drives, record_drive, record_drive_with_observer, record_drive_with_stop,
    ConsoleCtrlGuard,
};

#[cfg(any(windows, test))]
mod volume_logic;

#[cfg(not(windows))]
mod unsupported;
#[cfg(not(windows))]
pub use self::unsupported::{
    list_fixed_drives, record_drive, record_drive_with_observer, record_drive_with_stop,
};
