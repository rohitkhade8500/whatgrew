#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use self::windows::{
    drive_volume_id, investigate_folder, list_fixed_drives, measure_folder_snapshot,
    probe_activity_root, probe_volume_space, probe_volume_target, record_drive,
    record_drive_with_folders, record_drive_with_observer, record_drive_with_stop,
    record_target_with_folders, record_target_with_folders_expecting, reveal_verified_path,
    target_volume_id, validate_folders_for_target, validate_folders_for_target_with_id,
    volume_id_for_path, ConsoleCtrlGuard, Win32FolderFs,
};

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use self::unix::{
    drive_volume_id, investigate_folder, list_fixed_drives, measure_folder_snapshot,
    probe_activity_root, probe_volume_space, probe_volume_target, record_drive,
    record_drive_with_folders, record_drive_with_observer, record_drive_with_stop,
    record_target_with_folders, record_target_with_folders_expecting, reveal_verified_path,
    target_volume_id, validate_folders_for_target, validate_folders_for_target_with_id,
    volume_id_for_path, SignalCancelGuard,
};

#[cfg(any(windows, test))]
mod volume_logic;

#[cfg(any(target_os = "linux", target_os = "macos", test))]
mod unix_volume_logic;

#[cfg(any(target_os = "linux", target_os = "macos", test))]
mod unix_folder_logic;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod unsupported;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub use self::unsupported::{
    drive_volume_id, investigate_folder, list_fixed_drives, measure_folder_snapshot,
    probe_activity_root, probe_volume_space, probe_volume_target, record_drive,
    record_drive_with_folders, record_drive_with_observer, record_drive_with_stop,
    record_target_with_folders, record_target_with_folders_expecting, reveal_verified_path,
    target_volume_id, validate_folders_for_target, validate_folders_for_target_with_id,
    volume_id_for_path,
};
