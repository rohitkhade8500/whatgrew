#[allow(unsafe_code)]
mod ffi {
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    use crate::error::CoreError;
    use crate::folder::{
        validate_watched_folders, FsFolderScanner, ScanBudget, ScanStatusObserver,
    };
    use crate::model::{DriveLetter, SessionDocument, SessionResult, VolumeId};
    use crate::platform::volume_logic::{CheckedVolumeProvider, VolumeSyscalls};
    use crate::record::{
        record_session, record_session_with_folders, record_session_with_observer,
        record_session_with_stop, Cancellation, MonotonicClock, SampleObserver, StopSignal,
        ThreadedVolumeProvider, DEFAULT_PROBE_TIMEOUT,
    };

    const DRIVE_FIXED: u32 = 3;
    const CTRL_C_EVENT: u32 = 0;
    const CTRL_BREAK_EVENT: u32 = 1;
    const BOOL_FALSE: i32 = 0;
    const BOOL_TRUE: i32 = 1;
    const VOLUME_NAME_BUF_LEN: usize = 260;

    static CTRL_CANCELLED: AtomicBool = AtomicBool::new(false);
    static CTRL_GUARD_ACTIVE: AtomicBool = AtomicBool::new(false);

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLogicalDrives() -> u32;
        fn GetDriveTypeW(lp_root_path_name: *const u16) -> u32;
        fn GetVolumePathNameW(
            lpsz_file_name: *const u16,
            lpsz_volume_path_name: *mut u16,
            cch_buffer_length: u32,
        ) -> i32;
        fn GetVolumeNameForVolumeMountPointW(
            lpsz_volume_mount_point: *const u16,
            lpsz_volume_name: *mut u16,
            cch_buffer_length: u32,
        ) -> i32;
        fn GetDiskFreeSpaceExW(
            lp_directory_name: *const u16,
            lp_free_bytes_available_to_caller: *mut u64,
            lp_total_number_of_bytes: *mut u64,
            lp_total_number_of_free_bytes: *mut u64,
        ) -> i32;
        fn SetConsoleCtrlHandler(
            handler_routine: Option<extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    fn handle_ctrl_event(flag: &AtomicBool, ctrl_type: u32) -> i32 {
        let already_cancelled = flag.swap(true, Ordering::SeqCst);
        if (ctrl_type == CTRL_C_EVENT || ctrl_type == CTRL_BREAK_EVENT) && !already_cancelled {
            BOOL_TRUE
        } else {
            BOOL_FALSE
        }
    }

    extern "system" fn ctrl_handler(ctrl_type: u32) -> i32 {
        handle_ctrl_event(&CTRL_CANCELLED, ctrl_type)
    }

    /// RAII guard for CLI Ctrl+C / Ctrl+Break handling using static lock-free state.
    pub struct ConsoleCtrlGuard {
        _private: (),
    }

    impl ConsoleCtrlGuard {
        /// Installs the process console control handler if not already installed.
        pub fn install() -> Option<Self> {
            if CTRL_GUARD_ACTIVE
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return None;
            }
            CTRL_CANCELLED.store(false, Ordering::SeqCst);
            // SAFETY: `ctrl_handler` is a valid `extern "system"` function that only performs
            // an atomic swap on a `'static` `AtomicBool` and never unwinds or dereferences
            // caller pointers.
            let ok = unsafe { SetConsoleCtrlHandler(Some(ctrl_handler), BOOL_TRUE) };
            if ok == BOOL_FALSE {
                CTRL_GUARD_ACTIVE.store(false, Ordering::Release);
                return None;
            }
            Some(Self { _private: () })
        }

        /// Returns the static cancellation flag signaled by the control handler.
        pub fn cancel_flag(&self) -> &'static AtomicBool {
            &CTRL_CANCELLED
        }
    }

    impl Drop for ConsoleCtrlGuard {
        fn drop(&mut self) {
            // SAFETY: Matches the exact function pointer registered in `install`.
            unsafe {
                let _ = SetConsoleCtrlHandler(Some(ctrl_handler), BOOL_FALSE);
            }
            CTRL_GUARD_ACTIVE.store(false, Ordering::Release);
        }
    }

    fn drive_root_utf16(drive: DriveLetter) -> [u16; 4] {
        [
            u16::from(drive.as_ascii_upper()),
            u16::from(b':'),
            u16::from(b'\\'),
            0,
        ]
    }

    /// Win32 FFI implementation of `VolumeSyscalls`.
    struct Win32Syscalls {
        root_w: [u16; 4],
    }

    impl Win32Syscalls {
        fn new(drive: DriveLetter) -> Self {
            Self {
                root_w: drive_root_utf16(drive),
            }
        }
    }

    impl VolumeSyscalls for Win32Syscalls {
        type VolumeHandle = [u16; VOLUME_NAME_BUF_LEN];

        fn drive_is_fixed(&mut self) -> bool {
            // SAFETY: `root_w` is a valid NUL-terminated UTF-16 drive root string (`X:\`).
            unsafe { GetDriveTypeW(self.root_w.as_ptr()) == DRIVE_FIXED }
        }

        fn volume_name(&mut self) -> Option<(VolumeId, Self::VolumeHandle)> {
            let mut buf = [0u16; VOLUME_NAME_BUF_LEN];
            let buf_len = u32::try_from(buf.len()).ok()?;
            // SAFETY: `root_w` is NUL-terminated UTF-16 and `buf` is writable for `buf_len`
            // UTF-16 code units.
            let ok = unsafe {
                GetVolumeNameForVolumeMountPointW(self.root_w.as_ptr(), buf.as_mut_ptr(), buf_len)
            };
            if ok == BOOL_FALSE {
                return None;
            }
            let nul_pos = buf.iter().position(|&unit| unit == 0)?;
            if nul_pos == 0 {
                return None;
            }
            let name = String::from_utf16(&buf[..nul_pos]).ok()?;
            if !name.starts_with(r"\\?\") || !name.ends_with('\\') {
                return None;
            }
            let id = VolumeId::new(name)?;
            Some((id, buf))
        }

        fn free_bytes_for_caller(&mut self, volume_guid_w: &Self::VolumeHandle) -> Option<u64> {
            let mut free_available: u64 = 0;
            // SAFETY: `volume_guid_w` is guaranteed NUL-terminated by `volume_name`.
            // `free_available` is valid writable storage for one `ULARGE_INTEGER` (`u64`),
            // and the remaining optional output pointers are null.
            let ok = unsafe {
                GetDiskFreeSpaceExW(
                    volume_guid_w.as_ptr(),
                    &mut free_available,
                    ptr::null_mut(),
                    ptr::null_mut(),
                )
            };
            if ok == BOOL_FALSE {
                None
            } else {
                Some(free_available)
            }
        }
    }

    /// Records caller-available bytes from a local fixed Windows drive.
    pub fn record_drive(
        drive: DriveLetter,
        duration_secs: u64,
        cancel: &dyn Cancellation,
    ) -> Result<SessionResult, CoreError> {
        let mut clock = MonotonicClock::new();
        let inner = CheckedVolumeProvider::new(Win32Syscalls::new(drive));
        let mut provider = ThreadedVolumeProvider::new(inner, DEFAULT_PROBE_TIMEOUT, cancel);
        record_session(duration_secs, &mut clock, &mut provider, cancel)
    }

    fn parse_volume_guid_buf(buf: &[u16]) -> Option<VolumeId> {
        let nul_pos = buf.iter().position(|&unit| unit == 0)?;
        if nul_pos == 0 {
            return None;
        }
        let name = String::from_utf16(&buf[..nul_pos]).ok()?;
        if !name.starts_with(r"\\?\") || !name.ends_with('\\') {
            return None;
        }
        VolumeId::new(name)
    }

    /// Resolves the stable `VolumeId` for a local fixed drive letter without exposing it.
    pub fn drive_volume_id(drive: DriveLetter) -> Option<VolumeId> {
        let mut syscalls = Win32Syscalls::new(drive);
        if !syscalls.drive_is_fixed() {
            return None;
        }
        syscalls.volume_name().map(|(id, _)| id)
    }

    /// Resolves the stable `VolumeId` containing `path` via `GetVolumePathNameW` and
    /// `GetVolumeNameForVolumeMountPointW`.
    pub fn volume_id_for_path(path: &Path) -> Option<VolumeId> {
        let mut path_w: Vec<u16> = path.as_os_str().encode_wide().collect();
        path_w.push(0);
        let buf_len = path_w.len().max(VOLUME_NAME_BUF_LEN).saturating_add(1);
        let mut mount_buf = vec![0u16; buf_len];
        let mount_len_u32 = u32::try_from(mount_buf.len()).ok()?;
        // SAFETY: `path_w` is NUL-terminated UTF-16 and `mount_buf` is writable for `mount_len_u32`
        // UTF-16 code units.
        let ok =
            unsafe { GetVolumePathNameW(path_w.as_ptr(), mount_buf.as_mut_ptr(), mount_len_u32) };
        if ok == BOOL_FALSE {
            return None;
        }
        let mut guid_buf = [0u16; VOLUME_NAME_BUF_LEN];
        let guid_len = u32::try_from(guid_buf.len()).ok()?;
        // SAFETY: `mount_buf` was populated and NUL-terminated by `GetVolumePathNameW`, and
        // `guid_buf` is writable for `guid_len` UTF-16 code units.
        let ok_guid = unsafe {
            GetVolumeNameForVolumeMountPointW(mount_buf.as_ptr(), guid_buf.as_mut_ptr(), guid_len)
        };
        if ok_guid == BOOL_FALSE {
            return None;
        }
        parse_volume_guid_buf(&guid_buf)
    }

    /// Records caller-available bytes from a local fixed Windows drive with optional watched folders.
    ///
    /// Returns v1 when `folder_paths` is empty and v2 when 1..=8 folders are provided.
    #[allow(clippy::too_many_arguments)]
    pub fn record_drive_with_folders(
        drive: DriveLetter,
        duration_secs: u64,
        folder_paths: &[PathBuf],
        cancel: &dyn Cancellation,
        stop: &dyn StopSignal,
        observer: &mut dyn SampleObserver,
        scan_status: &mut dyn ScanStatusObserver,
    ) -> Result<SessionDocument, CoreError> {
        let validated = if folder_paths.is_empty() {
            Vec::new()
        } else {
            let Some(drive_vol) = drive_volume_id(drive) else {
                return Err(CoreError::NotFixedDrive);
            };
            validate_watched_folders(folder_paths, &drive_vol, volume_id_for_path)?
        };

        let mut clock = MonotonicClock::new();
        let inner = CheckedVolumeProvider::new(Win32Syscalls::new(drive));
        let mut provider = ThreadedVolumeProvider::new(inner, DEFAULT_PROBE_TIMEOUT, cancel);
        let origin = Instant::now();
        let scan_clock = Arc::new(move || {
            u64::try_from(origin.elapsed().as_millis()).unwrap_or(crate::model::MAX_ELAPSED_MS)
        });
        record_session_with_folders(
            duration_secs,
            &mut clock,
            &mut provider,
            cancel,
            stop,
            observer,
            &validated,
            FsFolderScanner,
            ScanBudget::default(),
            scan_clock,
            scan_status,
        )
    }

    /// Records caller-available bytes from a local fixed Windows drive with early `Stop` support.
    pub fn record_drive_with_stop(
        drive: DriveLetter,
        duration_secs: u64,
        cancel: &dyn Cancellation,
        stop: &dyn StopSignal,
    ) -> Result<SessionResult, CoreError> {
        let mut clock = MonotonicClock::new();
        let inner = CheckedVolumeProvider::new(Win32Syscalls::new(drive));
        let mut provider = ThreadedVolumeProvider::new(inner, DEFAULT_PROBE_TIMEOUT, cancel);
        record_session_with_stop(duration_secs, &mut clock, &mut provider, cancel, stop)
    }

    fn collect_fixed_drives<F>(mask: u32, mut is_fixed: F) -> Vec<DriveLetter>
    where
        F: FnMut(DriveLetter) -> bool,
    {
        let mut drives = Vec::new();
        for idx in 0u8..26u8 {
            if (mask & (1u32 << idx)) == 0 {
                continue;
            }
            let raw_bytes = [b'A' + idx, b':'];
            if let Ok(raw) = std::str::from_utf8(&raw_bytes) {
                if let Ok(drive) = DriveLetter::parse(raw) {
                    if is_fixed(drive) {
                        drives.push(drive);
                    }
                }
            }
        }
        drives
    }

    /// Lists local fixed drive letters reported by Windows (`A:` through `Z:`).
    ///
    /// Never exposes volume GUIDs or device paths.
    pub fn list_fixed_drives() -> Vec<DriveLetter> {
        // SAFETY: `GetLogicalDrives` takes no arguments and returns a 26-bit drive mask.
        let mask = unsafe { GetLogicalDrives() };
        collect_fixed_drives(mask, |drive| {
            let root_w = drive_root_utf16(drive);
            // SAFETY: `root_w` is a valid NUL-terminated UTF-16 drive root (`X:\`).
            unsafe { GetDriveTypeW(root_w.as_ptr()) == DRIVE_FIXED }
        })
    }

    /// Records caller-available bytes from a local fixed Windows drive with early `Stop`
    /// and a streaming sample observer.
    pub fn record_drive_with_observer(
        drive: DriveLetter,
        duration_secs: u64,
        cancel: &dyn Cancellation,
        stop: &dyn StopSignal,
        observer: &mut dyn SampleObserver,
    ) -> Result<SessionResult, CoreError> {
        let mut clock = MonotonicClock::new();
        let inner = CheckedVolumeProvider::new(Win32Syscalls::new(drive));
        let mut provider = ThreadedVolumeProvider::new(inner, DEFAULT_PROBE_TIMEOUT, cancel);
        record_session_with_observer(
            duration_secs,
            &mut clock,
            &mut provider,
            cancel,
            stop,
            observer,
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn collect_fixed_drives_filters_mask_and_preserves_order() {
            // Bits for A (0), C (2), D (3), Z (25); only C and Z report fixed.
            let mask = (1u32 << 0) | (1u32 << 2) | (1u32 << 3) | (1u32 << 25);
            let drives = collect_fixed_drives(mask, |d| matches!(d.as_ascii_upper(), b'C' | b'Z'));
            assert_eq!(
                drives
                    .iter()
                    .map(|d| d.as_ascii_upper())
                    .collect::<Vec<_>>(),
                vec![b'C', b'Z']
            );
        }

        #[test]
        fn ctrl_handler_returns_true_once_then_false() {
            CTRL_CANCELLED.store(false, Ordering::SeqCst);
            assert_eq!(ctrl_handler(CTRL_C_EVENT), BOOL_TRUE);
            assert!(CTRL_CANCELLED.load(Ordering::SeqCst));
            assert_eq!(ctrl_handler(CTRL_C_EVENT), BOOL_FALSE);
            assert_eq!(ctrl_handler(CTRL_BREAK_EVENT), BOOL_FALSE);
            CTRL_CANCELLED.store(false, Ordering::SeqCst);

            let local = AtomicBool::new(false);
            assert_eq!(handle_ctrl_event(&local, CTRL_BREAK_EVENT), BOOL_TRUE);
            assert!(local.load(Ordering::SeqCst));
            assert_eq!(handle_ctrl_event(&local, CTRL_BREAK_EVENT), BOOL_FALSE);

            let close_flag = AtomicBool::new(false);
            assert_eq!(handle_ctrl_event(&close_flag, 2), BOOL_FALSE);
            assert!(close_flag.load(Ordering::SeqCst));
        }
    }
}

pub use self::ffi::{
    drive_volume_id, list_fixed_drives, record_drive, record_drive_with_folders,
    record_drive_with_observer, record_drive_with_stop, volume_id_for_path, ConsoleCtrlGuard,
};
