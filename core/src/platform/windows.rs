#[allow(unsafe_code)]
mod ffi {
    use std::ffi::{c_void, OsString};
    use std::mem;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    use crate::activity::{
        classify_storage_category, filetime_to_unix_ms, folder_display_label,
        normalize_relative_path, ActivityAggregator, ActivityBudget, ActivityEntryKind,
        ActivityObservation, ActivityProgress, ActivityResult, ActivityRootInfo,
        ActivityStopReason, ActivityWindow, KnownAppAnchors, ProgressThrottle, RevealCandidate,
        CATEGORY_OTHER,
    };
    use crate::error::CoreError;
    use crate::folder::{
        classify_entry, is_cloud_reparse_tag, validate_watched_folders, AllocatedBatchScanner,
        AttrSource, DirEntryMeta, DirReadError, EntryInfo, EntryKind, FileIdentity, FileProbeError,
        FolderFs, LocalFileProbe, RootProbeError, ScanBudget, ScanStatusObserver,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
        FILE_ATTRIBUTE_REPARSE_POINT, IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK,
    };
    use crate::model::{DriveLetter, RecordingTarget, SessionDocument, SessionResult, VolumeId};
    use crate::platform::volume_logic::{CheckedVolumeProvider, VolumeSyscalls};
    use crate::record::{
        record_session, record_session_with_folders_v3, record_session_with_observer,
        record_session_with_stop, Cancellation, ExpectingVolumeProvider, MonotonicClock,
        SampleObserver, StopSignal, ThreadedVolumeProvider, DEFAULT_PROBE_TIMEOUT,
    };

    const DRIVE_FIXED: u32 = 3;
    const CTRL_C_EVENT: u32 = 0;
    const CTRL_BREAK_EVENT: u32 = 1;
    const BOOL_FALSE: i32 = 0;
    const BOOL_TRUE: i32 = 1;
    const VOLUME_NAME_BUF_LEN: usize = 260;

    const INVALID_HANDLE_VALUE: *mut c_void = -1isize as *mut c_void;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_SHARE_DELETE: u32 = 0x0000_0004;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_NO_MORE_FILES: u32 = 18;
    const FILE_BASIC_INFO_CLASS: i32 = 0;
    const FILE_STANDARD_INFO_CLASS: i32 = 1;
    const FILE_ATTRIBUTE_TAG_INFO_CLASS: i32 = 9;
    const FILE_ID_INFO_CLASS: i32 = 18;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const S_OK: i32 = 0;
    const S_FALSE: i32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct Win32FindDataW {
        dw_file_attributes: u32,
        ft_creation_time: FileTime,
        ft_last_access_time: FileTime,
        ft_last_write_time: FileTime,
        n_file_size_high: u32,
        n_file_size_low: u32,
        dw_reserved0: u32,
        dw_reserved1: u32,
        c_file_name: [u16; 260],
        c_alternate_file_name: [u16; 14],
    }

    #[repr(C)]
    struct FileBasicInfo {
        creation_time: i64,
        last_access_time: i64,
        last_write_time: i64,
        change_time: i64,
        file_attributes: u32,
        _pad: u32,
    }

    #[repr(C)]
    struct FileStandardInfo {
        allocation_size: i64,
        end_of_file: i64,
        number_of_links: u32,
        delete_pending: u8,
        directory: u8,
        _pad: [u8; 2],
    }

    #[repr(C)]
    struct FileAttributeTagInfo {
        file_attributes: u32,
        reparse_tag: u32,
    }

    #[repr(C)]
    struct FileIdInfo {
        volume_serial_number: u64,
        file_id: [u8; 16],
    }

    const _: () = assert!(mem::size_of::<Win32FindDataW>() == 592);
    const _: () = assert!(mem::size_of::<FileBasicInfo>() == 40);
    const _: () = assert!(mem::size_of::<FileStandardInfo>() == 24);
    const _: () = assert!(mem::size_of::<FileAttributeTagInfo>() == 8);
    const _: () = assert!(mem::size_of::<FileIdInfo>() == 24);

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
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *mut c_void,
        ) -> *mut c_void;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn GetFileInformationByHandleEx(
            h_file: *mut c_void,
            file_information_class: i32,
            lp_file_information: *mut c_void,
            dw_buffer_size: u32,
        ) -> i32;
        fn FindFirstFileW(
            lp_file_name: *const u16,
            lp_find_file_data: *mut Win32FindDataW,
        ) -> *mut c_void;
        fn FindNextFileW(h_find_file: *mut c_void, lp_find_file_data: *mut Win32FindDataW) -> i32;
        fn FindClose(h_find_file: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
    }

    #[link(name = "shell32")]
    extern "system" {
        fn ILCreateFromPathW(psz_path: *const u16) -> *mut c_void;
        fn ILFree(pidl: *mut c_void);
        fn SHOpenFolderAndSelectItems(
            pidl_folder: *const c_void,
            cidl: u32,
            apidl: *const *const c_void,
            dw_flags: u32,
        ) -> i32;
    }

    struct OwnedHandle(*mut c_void);

    impl OwnedHandle {
        fn open_metadata_no_follow(path: &Path) -> Option<Self> {
            let mut path_w: Vec<u16> = path.as_os_str().encode_wide().collect();
            path_w.push(0);
            // SAFETY: `path_w` is NUL-terminated UTF-16. `desired_access = 0` opens a
            // metadata-only handle with full sharing and `FILE_FLAG_OPEN_REPARSE_POINT`
            // so redirects are never followed and file contents are never read.
            let handle = unsafe {
                CreateFileW(
                    path_w.as_ptr(),
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
                    ptr::null_mut(),
                )
            };
            if handle.is_null() || handle == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self(handle))
            }
        }

        fn attribute_tag_info(&self) -> Option<FileAttributeTagInfo> {
            let mut info = FileAttributeTagInfo {
                file_attributes: 0,
                reparse_tag: 0,
            };
            let size = u32::try_from(mem::size_of::<FileAttributeTagInfo>()).ok()?;
            // SAFETY: `self.0` is an open handle and `info` is valid writable storage of `size`.
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    self.0,
                    FILE_ATTRIBUTE_TAG_INFO_CLASS,
                    (&mut info as *mut FileAttributeTagInfo).cast(),
                    size,
                )
            };
            if ok == BOOL_FALSE {
                None
            } else {
                Some(info)
            }
        }

        fn basic_info(&self) -> Option<FileBasicInfo> {
            let mut info = FileBasicInfo {
                creation_time: 0,
                last_access_time: 0,
                last_write_time: 0,
                change_time: 0,
                file_attributes: 0,
                _pad: 0,
            };
            let size = u32::try_from(mem::size_of::<FileBasicInfo>()).ok()?;
            // SAFETY: `self.0` is an open handle and `info` is valid writable storage of `size`.
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    self.0,
                    FILE_BASIC_INFO_CLASS,
                    (&mut info as *mut FileBasicInfo).cast(),
                    size,
                )
            };
            if ok == BOOL_FALSE {
                None
            } else {
                Some(info)
            }
        }

        fn standard_info(&self) -> Option<FileStandardInfo> {
            let mut info = FileStandardInfo {
                allocation_size: 0,
                end_of_file: 0,
                number_of_links: 0,
                delete_pending: 0,
                directory: 0,
                _pad: [0; 2],
            };
            let size = u32::try_from(mem::size_of::<FileStandardInfo>()).ok()?;
            // SAFETY: `self.0` is an open handle and `info` is valid writable storage of `size`.
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    self.0,
                    FILE_STANDARD_INFO_CLASS,
                    (&mut info as *mut FileStandardInfo).cast(),
                    size,
                )
            };
            if ok == BOOL_FALSE {
                None
            } else {
                Some(info)
            }
        }

        fn file_id_info(&self) -> Option<FileIdInfo> {
            let mut info = FileIdInfo {
                volume_serial_number: 0,
                file_id: [0; 16],
            };
            let size = u32::try_from(mem::size_of::<FileIdInfo>()).ok()?;
            // SAFETY: `self.0` is an open handle and `info` is valid writable storage of `size`.
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    self.0,
                    FILE_ID_INFO_CLASS,
                    (&mut info as *mut FileIdInfo).cast(),
                    size,
                )
            };
            if ok == BOOL_FALSE {
                None
            } else {
                Some(info)
            }
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid handle returned by `CreateFileW` and closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    struct FindHandle(*mut c_void);

    impl Drop for FindHandle {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid search handle returned by `FindFirstFileW`.
            unsafe {
                let _ = FindClose(self.0);
            }
        }
    }

    fn find_entry_name(data: &Win32FindDataW) -> OsString {
        let len = data
            .c_file_name
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(data.c_file_name.len());
        OsString::from_wide(&data.c_file_name[..len])
    }

    fn is_dot_or_dotdot(name: &OsString) -> bool {
        name == "." || name == ".."
    }

    struct Win32DirIter {
        dir: PathBuf,
        handle: FindHandle,
        pending: Option<Win32FindDataW>,
        done: bool,
    }

    impl Win32DirIter {
        fn data_to_meta(&self, data: &Win32FindDataW) -> Option<DirEntryMeta> {
            let name = find_entry_name(data);
            if is_dot_or_dotdot(&name) {
                return None;
            }
            let attrs = data.dw_file_attributes;
            let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
            let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
            let reparse_tag = if is_reparse {
                Some(data.dw_reserved0)
            } else {
                None
            };
            Some(DirEntryMeta {
                path: self.dir.join(name),
                info: EntryInfo {
                    attrs,
                    attr_source: AttrSource::DirectoryEntry,
                    reparse_tag,
                    is_dir,
                    is_file: !is_dir,
                    is_symlink: false,
                },
            })
        }
    }

    impl Iterator for Win32DirIter {
        type Item = Result<DirEntryMeta, DirReadError>;

        fn next(&mut self) -> Option<Self::Item> {
            loop {
                if self.done {
                    return None;
                }
                if let Some(first) = self.pending.take() {
                    if let Some(meta) = self.data_to_meta(&first) {
                        return Some(Ok(meta));
                    }
                    continue;
                }
                let mut data: Win32FindDataW = unsafe { mem::zeroed() };
                // SAFETY: `self.handle.0` is valid and `data` is valid writable storage.
                let ok = unsafe { FindNextFileW(self.handle.0, &mut data) };
                if ok == BOOL_FALSE {
                    self.done = true;
                    // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
                    let err = unsafe { GetLastError() };
                    if err == ERROR_NO_MORE_FILES {
                        return None;
                    }
                    return Some(Err(DirReadError::Failed));
                }
                if let Some(meta) = self.data_to_meta(&data) {
                    return Some(Ok(meta));
                }
            }
        }
    }

    /// Windows metadata-only filesystem adapter backed by `FindFirstFileW`, `CreateFileW`,
    /// `FileStandardInfo`, `FileAttributeTagInfo`, and `FileIdInfo`.
    pub struct Win32FolderFs;

    impl FolderFs for Win32FolderFs {
        fn probe_root(&mut self, root: &Path) -> Result<EntryKind, RootProbeError> {
            let Some(handle) = OwnedHandle::open_metadata_no_follow(root) else {
                return Err(RootProbeError::UnreadableDir);
            };
            let Some(attr_tag) = handle.attribute_tag_info() else {
                return Err(RootProbeError::InvalidOrSkipped);
            };
            let Some(std_info) = handle.standard_info() else {
                return Err(RootProbeError::InvalidOrSkipped);
            };
            let is_dir = std_info.directory != 0;
            let reparse_tag = if (attr_tag.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                Some(attr_tag.reparse_tag)
            } else {
                None
            };
            Ok(classify_entry(&EntryInfo {
                attrs: attr_tag.file_attributes,
                attr_source: AttrSource::FileBasicInfo,
                reparse_tag,
                is_dir,
                is_file: !is_dir,
                is_symlink: false,
            }))
        }

        fn list_dir(
            &mut self,
            dir: &Path,
        ) -> Result<Box<dyn Iterator<Item = Result<DirEntryMeta, DirReadError>>>, DirReadError>
        {
            let mut pattern_w: Vec<u16> = dir.as_os_str().encode_wide().collect();
            if pattern_w.is_empty() {
                return Err(DirReadError::Failed);
            }
            if pattern_w.last().copied() != Some(u16::from(b'\\')) {
                pattern_w.push(u16::from(b'\\'));
            }
            pattern_w.push(u16::from(b'*'));
            pattern_w.push(0);

            let mut data: Win32FindDataW = unsafe { mem::zeroed() };
            // SAFETY: `pattern_w` is NUL-terminated UTF-16 and `data` is valid writable storage.
            let raw_handle = unsafe { FindFirstFileW(pattern_w.as_ptr(), &mut data) };
            if raw_handle.is_null() || raw_handle == INVALID_HANDLE_VALUE {
                // SAFETY: `GetLastError` reads the calling thread's last Win32 error code.
                let err = unsafe { GetLastError() };
                if err == ERROR_FILE_NOT_FOUND {
                    return Ok(Box::new(std::iter::empty()));
                }
                return Err(DirReadError::Failed);
            }

            Ok(Box::new(Win32DirIter {
                dir: dir.to_path_buf(),
                handle: FindHandle(raw_handle),
                pending: Some(data),
                done: false,
            }))
        }

        fn probe_local_file(&mut self, path: &Path) -> Result<LocalFileProbe, FileProbeError> {
            let Some(handle) = OwnedHandle::open_metadata_no_follow(path) else {
                return Err(FileProbeError::Failed);
            };
            let Some(attr_tag) = handle.attribute_tag_info() else {
                return Err(FileProbeError::Failed);
            };
            if (attr_tag.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                if !is_cloud_reparse_tag(attr_tag.reparse_tag) {
                    return Ok(LocalFileProbe::Redirect);
                }
                if (attr_tag.file_attributes
                    & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_OFFLINE))
                    != 0
                {
                    return Ok(LocalFileProbe::CloudOnly);
                }
            } else if (attr_tag.file_attributes
                & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_OFFLINE))
                != 0
            {
                return Ok(LocalFileProbe::CloudOnly);
            }

            let Some(std_info) = handle.standard_info() else {
                return Err(FileProbeError::Failed);
            };
            if std_info.directory != 0
                || std_info.allocation_size < 0
                || std_info.number_of_links == 0
            {
                return Err(FileProbeError::Failed);
            }
            let allocation_bytes =
                u64::try_from(std_info.allocation_size).map_err(|_| FileProbeError::Failed)?;

            if std_info.number_of_links == 1 {
                return Ok(LocalFileProbe::Measured {
                    allocation_bytes,
                    number_of_links: 1,
                    file_id: None,
                });
            }

            let Some(id_info) = handle.file_id_info() else {
                return Err(FileProbeError::Failed);
            };
            let file_id_128 = u128::from_le_bytes(id_info.file_id);
            Ok(LocalFileProbe::Measured {
                allocation_bytes,
                number_of_links: std_info.number_of_links,
                file_id: Some(FileIdentity::new(id_info.volume_serial_number, file_id_128)),
            })
        }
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
    /// Returns v1 when `folder_paths` is empty and v3 (`allocated_unique`) when 1..=8 folders are provided.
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
        record_session_with_folders_v3(
            duration_secs,
            &mut clock,
            &mut provider,
            cancel,
            stop,
            observer,
            &validated,
            AllocatedBatchScanner::new(Win32FolderFs),
            ScanBudget::default(),
            scan_clock,
            scan_status,
        )
    }

    /// Resolves the stable `VolumeId` for a typed recording target on Windows.
    pub fn probe_volume_target(target: &RecordingTarget) -> Result<VolumeId, CoreError> {
        let RecordingTarget::WindowsDrive(drive) = target else {
            return Err(CoreError::UnsupportedPlatform);
        };
        let mut syscalls = Win32Syscalls::new(*drive);
        if !syscalls.drive_is_fixed() {
            return Err(CoreError::NotFixedDrive);
        }
        syscalls
            .volume_name()
            .map(|(id, _)| id)
            .ok_or(CoreError::BaselineUnavailable)
    }

    /// Returns the opaque `VolumeId` for a supported Windows recording target.
    pub fn target_volume_id(target: &RecordingTarget) -> Option<VolumeId> {
        probe_volume_target(target).ok()
    }

    /// Validates watched folders against a typed Windows recording target.
    pub fn validate_folders_for_target(
        target: &RecordingTarget,
        raw_paths: &[PathBuf],
    ) -> Result<Vec<crate::folder::ValidatedFolder>, CoreError> {
        let RecordingTarget::WindowsDrive(drive) = target else {
            return Err(CoreError::UnsupportedPlatform);
        };
        crate::folder::validate_folders_for_drive(*drive, raw_paths)
    }

    /// Validates watched folders against a typed Windows recording target and expected `VolumeId`.
    pub fn validate_folders_for_target_with_id(
        target: &RecordingTarget,
        expected_volume_id: &VolumeId,
        raw_paths: &[PathBuf],
    ) -> Result<Vec<crate::folder::ValidatedFolder>, CoreError> {
        let RecordingTarget::WindowsDrive(drive) = target else {
            return Err(CoreError::UnsupportedPlatform);
        };
        if raw_paths.len() > crate::model::MAX_FOLDERS {
            return Err(CoreError::TooManyFolders);
        }
        let current = probe_volume_target(&RecordingTarget::WindowsDrive(*drive))?;
        if current != *expected_volume_id {
            return Err(CoreError::VolumeChanged);
        }
        if raw_paths.is_empty() {
            return Ok(Vec::new());
        }
        validate_watched_folders(raw_paths, expected_volume_id, volume_id_for_path)
    }

    /// Records from a typed Windows recording target expecting a specific `VolumeId` on baseline.
    #[allow(clippy::too_many_arguments)]
    pub fn record_target_with_folders_expecting(
        target: &RecordingTarget,
        expected_volume_id: &VolumeId,
        duration_secs: u64,
        folder_paths: &[PathBuf],
        cancel: &dyn Cancellation,
        stop: &dyn StopSignal,
        observer: &mut dyn SampleObserver,
        scan_status: &mut dyn ScanStatusObserver,
    ) -> Result<SessionDocument, CoreError> {
        let RecordingTarget::WindowsDrive(drive) = target else {
            return Err(CoreError::UnsupportedPlatform);
        };
        let validated =
            validate_folders_for_target_with_id(target, expected_volume_id, folder_paths)?;

        let mut clock = MonotonicClock::new();
        let inner = ExpectingVolumeProvider::new(
            CheckedVolumeProvider::new(Win32Syscalls::new(*drive)),
            expected_volume_id.clone(),
        );
        let mut provider = ThreadedVolumeProvider::new(inner, DEFAULT_PROBE_TIMEOUT, cancel);
        let origin = Instant::now();
        let scan_clock = Arc::new(move || {
            u64::try_from(origin.elapsed().as_millis()).unwrap_or(crate::model::MAX_ELAPSED_MS)
        });
        record_session_with_folders_v3(
            duration_secs,
            &mut clock,
            &mut provider,
            cancel,
            stop,
            observer,
            &validated,
            AllocatedBatchScanner::new(Win32FolderFs),
            ScanBudget::default(),
            scan_clock,
            scan_status,
        )
    }

    /// Records from a typed Windows recording target with optional watched folders.
    #[allow(clippy::too_many_arguments)]
    pub fn record_target_with_folders(
        target: &RecordingTarget,
        duration_secs: u64,
        folder_paths: &[PathBuf],
        cancel: &dyn Cancellation,
        stop: &dyn StopSignal,
        observer: &mut dyn SampleObserver,
        scan_status: &mut dyn ScanStatusObserver,
    ) -> Result<SessionDocument, CoreError> {
        let RecordingTarget::WindowsDrive(drive) = target else {
            return Err(CoreError::UnsupportedPlatform);
        };
        record_drive_with_folders(
            *drive,
            duration_secs,
            folder_paths,
            cancel,
            stop,
            observer,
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

    fn volume_is_fixed_for_path(path: &Path) -> Option<VolumeId> {
        let mut path_w: Vec<u16> = path.as_os_str().encode_wide().collect();
        path_w.push(0);
        let buf_len = path_w.len().max(VOLUME_NAME_BUF_LEN).saturating_add(1);
        let mut mount_buf = vec![0u16; buf_len];
        let mount_len_u32 = u32::try_from(mount_buf.len()).ok()?;
        // SAFETY: `path_w` is NUL-terminated UTF-16 and `mount_buf` is writable.
        let ok =
            unsafe { GetVolumePathNameW(path_w.as_ptr(), mount_buf.as_mut_ptr(), mount_len_u32) };
        if ok == BOOL_FALSE {
            return None;
        }
        // SAFETY: `mount_buf` is NUL-terminated by `GetVolumePathNameW`.
        if unsafe { GetDriveTypeW(mount_buf.as_ptr()) } != DRIVE_FIXED {
            return None;
        }
        let mut guid_buf = [0u16; VOLUME_NAME_BUF_LEN];
        let guid_len = u32::try_from(guid_buf.len()).ok()?;
        // SAFETY: `mount_buf` is NUL-terminated and `guid_buf` is writable.
        let ok_guid = unsafe {
            GetVolumeNameForVolumeMountPointW(mount_buf.as_ptr(), guid_buf.as_mut_ptr(), guid_len)
        };
        if ok_guid == BOOL_FALSE {
            return None;
        }
        parse_volume_guid_buf(&guid_buf)
    }

    fn classify_redirect_tag(tag: Option<u32>, is_symlink: bool) -> ActivityEntryKind {
        if is_symlink {
            return ActivityEntryKind::Symlink;
        }
        match tag {
            Some(IO_REPARSE_TAG_SYMLINK) => ActivityEntryKind::Symlink,
            Some(IO_REPARSE_TAG_MOUNT_POINT) => ActivityEntryKind::Junction,
            _ => ActivityEntryKind::Redirect,
        }
    }

    fn probe_dir_handle_identity(
        path: &Path,
        expected_volume: &VolumeId,
    ) -> Result<FileIdentity, ActivityEntryKind> {
        let Some(handle) = OwnedHandle::open_metadata_no_follow(path) else {
            return Err(ActivityEntryKind::Unreadable);
        };
        let Some(attr_tag) = handle.attribute_tag_info() else {
            return Err(ActivityEntryKind::Unreadable);
        };
        let Some(std_info) = handle.standard_info() else {
            return Err(ActivityEntryKind::Unreadable);
        };
        let is_dir = std_info.directory != 0;
        let is_reparse = (attr_tag.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
        let reparse_tag = if is_reparse {
            Some(attr_tag.reparse_tag)
        } else {
            None
        };
        match classify_entry(&EntryInfo {
            attrs: attr_tag.file_attributes,
            attr_source: AttrSource::FileBasicInfo,
            reparse_tag,
            is_dir,
            is_file: !is_dir,
            is_symlink: false,
        }) {
            EntryKind::Directory => {}
            EntryKind::UnsafeDirectory | EntryKind::CloudOnlyFile => {
                return Err(ActivityEntryKind::Placeholder);
            }
            EntryKind::SkipRedirect => {
                return Err(classify_redirect_tag(reparse_tag, false));
            }
            EntryKind::LocalFile | EntryKind::SkipOther => {
                return Err(ActivityEntryKind::Special);
            }
        }
        let Some(cur_vol) = volume_is_fixed_for_path(path) else {
            return Err(ActivityEntryKind::Mount);
        };
        if cur_vol != *expected_volume {
            return Err(ActivityEntryKind::Mount);
        }
        let Some(id_info) = handle.file_id_info() else {
            return Err(ActivityEntryKind::Unreadable);
        };
        Ok(FileIdentity::new(
            id_info.volume_serial_number,
            u128::from_le_bytes(id_info.file_id),
        ))
    }

    fn is_unc_or_relative(path: &Path) -> bool {
        let raw = path.as_os_str().to_string_lossy();
        !path.is_absolute() || raw.starts_with(r"\\") || raw.contains('\0')
    }

    /// Validates an explicit local Windows directory before recent-activity traversal.
    pub fn probe_activity_root(path: &Path) -> Result<ActivityRootInfo, CoreError> {
        if is_unc_or_relative(path) {
            return Err(CoreError::InvalidVolumePath);
        }
        let Some(volume_id) = volume_is_fixed_for_path(path) else {
            return Err(CoreError::NotFixedDrive);
        };
        let root_identity =
            probe_dir_handle_identity(path, &volume_id).map_err(|kind| match kind {
                ActivityEntryKind::Unreadable => CoreError::FolderUnreadable,
                ActivityEntryKind::Mount => CoreError::NotFixedDrive,
                _ => CoreError::FolderUnreadable,
            })?;
        Ok(ActivityRootInfo {
            label: folder_display_label(path),
            scope_description: "Local fixed folder",
            path: path.to_path_buf(),
            volume_id,
            root_identity,
        })
    }

    enum Win32ActivityFileProbe {
        Skip(ActivityEntryKind),
        Measured {
            allocated_bytes: u64,
            logical_bytes: Option<u64>,
            birth_ms: Option<i64>,
            modified_ms: Option<i64>,
            links: u64,
            file_id: Option<FileIdentity>,
        },
    }

    fn probe_activity_file(path: &Path) -> Win32ActivityFileProbe {
        let Some(handle) = OwnedHandle::open_metadata_no_follow(path) else {
            return Win32ActivityFileProbe::Skip(ActivityEntryKind::Unreadable);
        };
        let Some(attr_tag) = handle.attribute_tag_info() else {
            return Win32ActivityFileProbe::Skip(ActivityEntryKind::Unreadable);
        };
        let is_reparse = (attr_tag.file_attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
        let reparse_tag = if is_reparse {
            Some(attr_tag.reparse_tag)
        } else {
            None
        };
        if is_reparse && !is_cloud_reparse_tag(attr_tag.reparse_tag) {
            return Win32ActivityFileProbe::Skip(classify_redirect_tag(reparse_tag, false));
        }
        if (attr_tag.file_attributes
            & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_OFFLINE))
            != 0
        {
            return Win32ActivityFileProbe::Skip(ActivityEntryKind::Placeholder);
        }
        let Some(std_info) = handle.standard_info() else {
            return Win32ActivityFileProbe::Skip(ActivityEntryKind::Unreadable);
        };
        if std_info.directory != 0 {
            return Win32ActivityFileProbe::Skip(ActivityEntryKind::Special);
        }
        if std_info.allocation_size < 0 {
            return Win32ActivityFileProbe::Skip(ActivityEntryKind::Unreadable);
        }
        let Ok(allocated_bytes) = u64::try_from(std_info.allocation_size) else {
            return Win32ActivityFileProbe::Skip(ActivityEntryKind::Unreadable);
        };
        let logical_bytes = u64::try_from(std_info.end_of_file).ok();
        let Some(basic) = handle.basic_info() else {
            return Win32ActivityFileProbe::Skip(ActivityEntryKind::Unreadable);
        };
        let birth_ms = filetime_to_unix_ms(basic.creation_time);
        let modified_ms = filetime_to_unix_ms(basic.last_write_time);
        let file_id = handle.file_id_info().map(|id_info| {
            FileIdentity::new(
                id_info.volume_serial_number,
                u128::from_le_bytes(id_info.file_id),
            )
        });
        Win32ActivityFileProbe::Measured {
            allocated_bytes,
            logical_bytes,
            birth_ms,
            modified_ms,
            links: u64::from(std_info.number_of_links),
            file_id,
        }
    }

    /// Runs a guarded, metadata-only recent-activity investigation on Windows reusing
    /// `OwnedHandle`, `FindFirstFileW`, `FileBasicInfo`, `FileStandardInfo`, and `FileIdInfo`.
    #[allow(clippy::too_many_arguments)]
    pub fn investigate_folder(
        root: &ActivityRootInfo,
        window: ActivityWindow,
        limit: usize,
        budget: ActivityBudget,
        anchors: &KnownAppAnchors,
        scan_id: u64,
        cancel: &dyn Cancellation,
        on_progress: &mut dyn FnMut(ActivityProgress),
    ) -> Result<ActivityResult, CoreError> {
        let mut agg = ActivityAggregator::new(window, limit, budget.max_identities);
        let mut throttle = ProgressThrottle::new(std::time::Duration::from_millis(250));
        let start = Instant::now();
        let check_every = budget.cancel_check_interval.max(1);
        let mut entries_seen: u64 = 0;

        if cancel.is_cancelled() {
            return Ok(agg.finalize(Some(ActivityStopReason::Cancel), scan_id));
        }
        let Ok(cur_root_id) = probe_dir_handle_identity(&root.path, &root.volume_id) else {
            return Err(CoreError::VolumeChanged);
        };
        if cur_root_id != root.root_identity {
            return Err(CoreError::VolumeChanged);
        }

        let mut stack: Vec<(PathBuf, PathBuf, Vec<FileIdentity>, usize)> =
            vec![(root.path.clone(), PathBuf::new(), Vec::new(), 0)];
        let mut fs_adapter = Win32FolderFs;
        let mut stopped: Option<ActivityStopReason> = None;

        'walk: while let Some((abs_dir, rel_dir, parent_chain, depth)) = stack.pop() {
            if cancel.is_cancelled() {
                stopped = Some(ActivityStopReason::Cancel);
                break;
            }
            if start.elapsed() >= budget.max_duration {
                stopped = Some(ActivityStopReason::Budget);
                break;
            }
            let dir_chain = if depth == 0 {
                parent_chain
            } else {
                match probe_dir_handle_identity(&abs_dir, &root.volume_id) {
                    Ok(dir_id) => {
                        let mut next = parent_chain;
                        next.push(dir_id);
                        next
                    }
                    Err(ActivityEntryKind::Unreadable) => {
                        agg.record_skip(ActivityEntryKind::Unreadable);
                        continue;
                    }
                    Err(kind) => {
                        agg.record_skip(kind);
                        continue;
                    }
                }
            };

            let Ok(iter) = fs_adapter.list_dir(&abs_dir) else {
                agg.record_unreadable_dir();
                continue;
            };
            for entry_res in iter {
                entries_seen = entries_seen.saturating_add(1);
                if entries_seen % check_every == 0 {
                    if cancel.is_cancelled() {
                        stopped = Some(ActivityStopReason::Cancel);
                        break 'walk;
                    }
                    if start.elapsed() >= budget.max_duration {
                        stopped = Some(ActivityStopReason::Budget);
                        break 'walk;
                    }
                    throttle.maybe_emit(entries_seen, on_progress);
                }
                if entries_seen > budget.max_entries {
                    stopped = Some(ActivityStopReason::Budget);
                    break 'walk;
                }
                let entry = match entry_res {
                    Ok(item) => item,
                    Err(DirReadError::Failed) => {
                        agg.record_unreadable_dir();
                        continue;
                    }
                };
                match classify_entry(&entry.info) {
                    EntryKind::Directory => {
                        if depth >= budget.max_depth {
                            agg.record_depth_limit();
                        } else if let Some(name) = entry.path.file_name() {
                            let child_rel = rel_dir.join(name);
                            stack.push((entry.path, child_rel, dir_chain.clone(), depth + 1));
                        }
                    }
                    EntryKind::UnsafeDirectory | EntryKind::CloudOnlyFile => {
                        agg.record_skip(ActivityEntryKind::Placeholder);
                    }
                    EntryKind::SkipRedirect => {
                        agg.record_skip(classify_redirect_tag(
                            entry.info.reparse_tag,
                            entry.info.is_symlink,
                        ));
                    }
                    EntryKind::SkipOther => {
                        agg.record_skip(ActivityEntryKind::Special);
                    }
                    EntryKind::LocalFile => match probe_activity_file(&entry.path) {
                        Win32ActivityFileProbe::Skip(kind) => {
                            agg.record_skip(kind);
                        }
                        Win32ActivityFileProbe::Measured {
                            allocated_bytes,
                            logical_bytes,
                            birth_ms,
                            modified_ms,
                            links,
                            file_id,
                        } => {
                            let Some(name_os) = entry.path.file_name() else {
                                agg.record_skip(ActivityEntryKind::Special);
                                continue;
                            };
                            let display_name = name_os.to_string_lossy().into_owned();
                            let rel_parent_str = normalize_relative_path(&rel_dir);
                            let rel_path_str = if rel_parent_str.is_empty() {
                                display_name.clone()
                            } else {
                                format!("{rel_parent_str}/{display_name}")
                            };
                            let category = classify_storage_category(&entry.path, anchors, true);
                            let reveal = file_id.map(|fid| RevealCandidate {
                                rel_parent: rel_dir.clone(),
                                parent_chain: dir_chain.clone(),
                                file_name: name_os.to_os_string(),
                                file_identity: fid,
                            });
                            // Keep single-link files on the zero-map fast path; pass identity
                            // into dedup only when links > 1.
                            let dedup_id = if links > 1 { file_id } else { None };
                            agg.record_observation(ActivityObservation {
                                id: rel_path_str.clone(),
                                display_name,
                                rel_parent: rel_parent_str,
                                sort_label: rel_path_str.to_ascii_lowercase(),
                                stable_key: rel_path_str,
                                kind: ActivityEntryKind::Regular,
                                allocated_bytes,
                                logical_bytes,
                                birth_ms,
                                modified_ms,
                                links,
                                identity: dedup_id,
                                category: if category.id.is_empty() {
                                    CATEGORY_OTHER
                                } else {
                                    category
                                },
                                reveal,
                            });
                        }
                    },
                }
            }
        }

        if stopped.is_none() {
            match probe_dir_handle_identity(&root.path, &root.volume_id) {
                Ok(after_id) if after_id == root.root_identity => {}
                _ => return Err(CoreError::VolumeChanged),
            }
        }
        on_progress(ActivityProgress {
            entries_examined: entries_seen,
            elapsed_ms: throttle.elapsed_ms(),
        });
        Ok(agg.finalize(stopped, scan_id))
    }

    fn is_safe_single_basename(name: &std::ffi::OsStr) -> bool {
        let s = name.to_string_lossy();
        if s.is_empty() || s == "." || s == ".." {
            return false;
        }
        !s.chars().any(|c| matches!(c, '/' | '\\' | ':' | '\0'))
    }

    /// Revalidates containment, root/parent identities, mounts, redirects, and placeholders
    /// immediately before invoking the file manager.
    fn revalidate_reveal_target(
        root: &ActivityRootInfo,
        candidate: &RevealCandidate,
    ) -> Result<PathBuf, CoreError> {
        if is_unc_or_relative(&root.path) || !is_safe_single_basename(&candidate.file_name) {
            return Err(CoreError::RevealTargetChanged);
        }
        let cur_root_id = probe_dir_handle_identity(&root.path, &root.volume_id)
            .map_err(|_| CoreError::RevealTargetChanged)?;
        if cur_root_id != root.root_identity {
            return Err(CoreError::RevealTargetChanged);
        }

        let mut cur = root.path.clone();
        let mut idx = 0usize;
        for comp in candidate.rel_parent.components() {
            let std::path::Component::Normal(seg) = comp else {
                return Err(CoreError::RevealTargetChanged);
            };
            if !is_safe_single_basename(seg) {
                return Err(CoreError::RevealTargetChanged);
            }
            cur.push(seg);
            let dir_id = probe_dir_handle_identity(&cur, &root.volume_id)
                .map_err(|_| CoreError::RevealTargetChanged)?;
            let Some(&expected_dir_id) = candidate.parent_chain.get(idx) else {
                return Err(CoreError::RevealTargetChanged);
            };
            if dir_id != expected_dir_id {
                return Err(CoreError::RevealTargetChanged);
            }
            idx += 1;
        }
        if idx != candidate.parent_chain.len() {
            return Err(CoreError::RevealTargetChanged);
        }

        let target = cur.join(&candidate.file_name);
        if !target.starts_with(&root.path) {
            return Err(CoreError::RevealTargetChanged);
        }
        let Some(cur_vol) = volume_is_fixed_for_path(&target) else {
            return Err(CoreError::RevealTargetChanged);
        };
        if cur_vol != root.volume_id {
            return Err(CoreError::RevealTargetChanged);
        }
        match probe_activity_file(&target) {
            Win32ActivityFileProbe::Measured {
                file_id: Some(fid), ..
            } if fid == candidate.file_identity => Ok(target),
            _ => Err(CoreError::RevealTargetChanged),
        }
    }

    /// Reveals a verified local file in Windows Explorer via `SHOpenFolderAndSelectItems`
    /// with a literal UTF-16 path (never a shell string or file launch).
    pub fn reveal_verified_path(
        root: &ActivityRootInfo,
        candidate: &RevealCandidate,
    ) -> Result<(), CoreError> {
        let verified = revalidate_reveal_target(root, candidate)?;
        let mut wide: Vec<u16> = verified.as_os_str().encode_wide().collect();
        wide.push(0);

        // SAFETY: Apartment-threaded COM init is scoped to this blocking call, and
        // `CoUninitialize` is called only if `CoInitializeEx` returned `S_OK` or `S_FALSE`.
        let hr_init = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED) };
        let need_uninit = hr_init == S_OK || hr_init == S_FALSE;
        // SAFETY: `wide` is NUL-terminated UTF-16. `ILCreateFromPathW` returns an owned PIDL
        // freed via `ILFree` below. No command line or shell execution occurs.
        let pidl = unsafe { ILCreateFromPathW(wide.as_ptr()) };
        let hr = if pidl.is_null() {
            -1
        } else {
            let res = unsafe { SHOpenFolderAndSelectItems(pidl, 0, ptr::null(), 0) };
            unsafe { ILFree(pidl) };
            res
        };
        if need_uninit {
            unsafe { CoUninitialize() };
        }
        if hr == S_OK {
            Ok(())
        } else {
            Err(CoreError::RevealUnavailable)
        }
    }

    fn volume_guid_w_for_fixed_path(path: &Path) -> Option<(VolumeId, [u16; VOLUME_NAME_BUF_LEN])> {
        let mut path_w: Vec<u16> = path.as_os_str().encode_wide().collect();
        path_w.push(0);
        let buf_len = path_w.len().max(VOLUME_NAME_BUF_LEN).saturating_add(1);
        let mut mount_buf = vec![0u16; buf_len];
        let mount_len_u32 = u32::try_from(mount_buf.len()).ok()?;
        // SAFETY: `path_w` is NUL-terminated UTF-16 and `mount_buf` is writable.
        let ok =
            unsafe { GetVolumePathNameW(path_w.as_ptr(), mount_buf.as_mut_ptr(), mount_len_u32) };
        if ok == BOOL_FALSE {
            return None;
        }
        // SAFETY: `mount_buf` is NUL-terminated by `GetVolumePathNameW`.
        if unsafe { GetDriveTypeW(mount_buf.as_ptr()) } != DRIVE_FIXED {
            return None;
        }
        let mut guid_buf = [0u16; VOLUME_NAME_BUF_LEN];
        let guid_len = u32::try_from(guid_buf.len()).ok()?;
        // SAFETY: `mount_buf` is NUL-terminated and `guid_buf` is writable.
        let ok_guid = unsafe {
            GetVolumeNameForVolumeMountPointW(mount_buf.as_ptr(), guid_buf.as_mut_ptr(), guid_len)
        };
        if ok_guid == BOOL_FALSE {
            return None;
        }
        let id = parse_volume_guid_buf(&guid_buf)?;
        Some((id, guid_buf))
    }

    /// Reads `(caller_available_bytes, total_bytes)` for the verified fixed volume containing `root`.
    pub fn probe_volume_space(
        root: &ActivityRootInfo,
    ) -> Option<crate::snapshot::VolumeSpaceReading> {
        let (current_vol, guid_w) = volume_guid_w_for_fixed_path(&root.path)?;
        if current_vol != root.volume_id {
            return None;
        }
        let mut free_available: u64 = 0;
        let mut total_bytes: u64 = 0;
        // SAFETY: `guid_w` is NUL-terminated UTF-16 volume GUID path (`\\?\Volume{...}\`);
        // `free_available` and `total_bytes` are valid writable `u64` pointers.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                guid_w.as_ptr(),
                &mut free_available,
                &mut total_bytes,
                ptr::null_mut(),
            )
        };
        if ok == BOOL_FALSE || free_available > total_bytes {
            return None;
        }
        Some(crate::snapshot::VolumeSpaceReading {
            available_bytes: free_available,
            total_bytes,
        })
    }

    struct SnapshotWin32Fs {
        inner: Win32FolderFs,
        expected_volume: VolumeId,
        skipped_mounts: u64,
    }

    impl FolderFs for SnapshotWin32Fs {
        fn probe_root(&mut self, root: &Path) -> Result<EntryKind, RootProbeError> {
            match probe_dir_handle_identity(root, &self.expected_volume) {
                Ok(_) => Ok(EntryKind::Directory),
                Err(ActivityEntryKind::Mount) => {
                    self.skipped_mounts = self.skipped_mounts.saturating_add(1);
                    Ok(EntryKind::SkipRedirect)
                }
                Err(ActivityEntryKind::Placeholder) => Ok(EntryKind::UnsafeDirectory),
                Err(ActivityEntryKind::Unreadable) => Err(RootProbeError::UnreadableDir),
                Err(_) => Err(RootProbeError::InvalidOrSkipped),
            }
        }

        fn probe_dir(&mut self, dir: &Path) -> Result<EntryKind, RootProbeError> {
            self.probe_root(dir)
        }

        fn list_dir(
            &mut self,
            dir: &Path,
        ) -> Result<Box<dyn Iterator<Item = Result<DirEntryMeta, DirReadError>>>, DirReadError>
        {
            self.inner.list_dir(dir)
        }

        fn probe_local_file(&mut self, path: &Path) -> Result<LocalFileProbe, FileProbeError> {
            self.inner.probe_local_file(path)
        }
    }

    /// Captures a complete all-files `allocated_unique_v1` snapshot of `root` on Windows.
    pub fn measure_folder_snapshot(
        root: &ActivityRootInfo,
        budget: ScanBudget,
        cancel: &dyn Cancellation,
        on_progress: &mut dyn FnMut(crate::snapshot::SnapshotProgress),
    ) -> Result<crate::snapshot::SnapshotMeasurement, CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled);
        }
        let before_id = probe_dir_handle_identity(&root.path, &root.volume_id)
            .map_err(|_| CoreError::VolumeChanged)?;
        if before_id != root.root_identity {
            return Err(CoreError::VolumeChanged);
        }
        let mut fs = SnapshotWin32Fs {
            inner: Win32FolderFs,
            expected_volume: root.volume_id.clone(),
            skipped_mounts: 0,
        };
        let clock_ms = || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .and_then(|d| i64::try_from(d.as_millis()).ok())
                .unwrap_or(0)
        };
        let mut measurement = crate::snapshot::scan_snapshot_with_fs(
            &mut fs,
            &root.path,
            budget,
            crate::model::MAX_DEDUP_IDENTITIES,
            cancel,
            &clock_ms,
            on_progress,
        )?;
        let skipped_mounts = fs.skipped_mounts;
        measurement.skips_redirect = measurement.skips_redirect.saturating_sub(skipped_mounts);
        measurement.skips_mount = skipped_mounts;

        match probe_dir_handle_identity(&root.path, &root.volume_id) {
            Ok(after_id) if after_id == root.root_identity => {
                measurement.root_verified_after = true;
            }
            _ => {
                return Err(CoreError::VolumeChanged);
            }
        }
        measurement.volume_space = probe_volume_space(root);
        Ok(measurement)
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

        #[test]
        fn windows_activity_scan_handles_sandbox_and_rejects_forged_or_replaced_reveals() {
            use std::fs;
            use std::time::{Duration, SystemTime, UNIX_EPOCH};

            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let base = std::env::temp_dir().join(format!(
                "whatgrew_m23_win_{}_{}",
                std::process::id(),
                nanos
            ));
            let sub = base.join("sub");
            fs::create_dir_all(&sub).unwrap();

            let ordinary = sub.join("report-café-テスト.txt");
            let original_bytes = b"do-not-read-me-payload".to_vec();
            fs::write(&ordinary, &original_bytes).unwrap();
            let dash_file = base.join("-leading-dash.zip");
            fs::write(&dash_file, b"zip-bytes").unwrap();
            let empty_file = base.join("empty.bin");
            fs::write(&empty_file, b"").unwrap();
            let linked_a = base.join("link-a.bin");
            let linked_b = sub.join("link-b.bin");
            fs::write(&linked_a, vec![0x42u8; 8192]).unwrap();
            fs::hard_link(&linked_a, &linked_b).unwrap();
            let long_name = format!("{}.log", "a".repeat(120));
            fs::write(base.join(&long_name), b"long").unwrap();

            let before_mtime = fs::metadata(&ordinary).unwrap().modified().unwrap();
            let root = probe_activity_root(&base).unwrap();
            let now_ms = i64::try_from(
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .unwrap()
                    .as_millis(),
            )
            .unwrap();
            let window = ActivityWindow {
                from_ms: now_ms - 60_000,
                until_ms: now_ms + 60_000,
            };
            let mut progress_count = 0usize;
            let res = investigate_folder(
                &root,
                window,
                50,
                ActivityBudget::default(),
                &KnownAppAnchors::default(),
                1,
                &crate::record::CancelToken::new(),
                &mut |_p| progress_count += 1,
            )
            .unwrap();
            assert_eq!(res.status, crate::activity::ActivityStatus::Complete);
            // ordinary + dash + empty + deduplicated linked pair + long = 5 unique files.
            assert_eq!(res.created_count + res.modified_count, 5);
            assert!(progress_count >= 1);

            // Original fixture contents and modified timestamp remain untouched.
            assert_eq!(fs::read(&ordinary).unwrap(), original_bytes);
            assert_eq!(
                fs::metadata(&ordinary).unwrap().modified().unwrap(),
                before_mtime
            );

            // Valid reveal target passes read-only revalidation.
            let (_, ordinary_cand) = res
                .reveal_targets
                .iter()
                .find(|(_, c)| c.file_name == "report-café-テスト.txt")
                .expect("ordinary reveal target present");
            assert!(revalidate_reveal_target(&root, ordinary_cand).is_ok());

            // Forged traversal parent is rejected.
            let mut forged = ordinary_cand.clone();
            forged.rel_parent = PathBuf::from(r"..\outside");
            assert_eq!(
                revalidate_reveal_target(&root, &forged),
                Err(CoreError::RevealTargetChanged)
            );

            // Replaced file identity is rejected.
            fs::remove_file(&ordinary).unwrap();
            fs::write(&ordinary, b"replacement").unwrap();
            assert_eq!(
                revalidate_reveal_target(&root, ordinary_cand),
                Err(CoreError::RevealTargetChanged)
            );

            // Replaced parent directory is rejected.
            let (_, dash_cand) = res
                .reveal_targets
                .iter()
                .find(|(_, c)| c.file_name == "-leading-dash.zip")
                .expect("dash reveal target present");
            assert!(revalidate_reveal_target(&root, dash_cand).is_ok());
            let mut bad_chain = ordinary_cand.clone();
            bad_chain.parent_chain = vec![FileIdentity::new(999, 999)];
            assert_eq!(
                revalidate_reveal_target(&root, &bad_chain),
                Err(CoreError::RevealTargetChanged)
            );

            // Immediate cancellation returns Cancelled with zero rows.
            let cancelled = crate::record::CancelToken::new();
            cancelled.cancel();
            let cres = investigate_folder(
                &root,
                window,
                50,
                ActivityBudget::default(),
                &KnownAppAnchors::default(),
                2,
                &cancelled,
                &mut |_| {},
            )
            .unwrap();
            assert_eq!(cres.status, crate::activity::ActivityStatus::Cancelled);
            assert!(cres.all_rows.is_empty());

            // Budget hit returns Partial.
            let small_budget = ActivityBudget {
                max_entries: 1,
                max_duration: Duration::from_secs(10),
                ..Default::default()
            };
            let bres = investigate_folder(
                &root,
                window,
                50,
                small_budget,
                &KnownAppAnchors::default(),
                3,
                &crate::record::CancelToken::new(),
                &mut |_| {},
            )
            .unwrap();
            assert_eq!(bres.status, crate::activity::ActivityStatus::Partial);

            // Relative paths and UNC paths rejected before traversal.
            assert!(probe_activity_root(Path::new("relative")).is_err());
            assert!(probe_activity_root(Path::new(r"\\server\share")).is_err());

            let _ = fs::remove_dir_all(&base);
        }

        #[test]
        fn windows_measure_folder_snapshot_deduplicates_hard_links_and_reads_volume() {
            use std::fs;
            use std::time::{SystemTime, UNIX_EPOCH};

            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let base = std::env::temp_dir().join(format!(
                "whatgrew_m24_snap_{}_{}",
                std::process::id(),
                nanos
            ));
            let sub_a = base.join("a");
            let sub_b = base.join("b");
            fs::create_dir_all(&sub_a).unwrap();
            fs::create_dir_all(&sub_b).unwrap();

            let f1 = sub_a.join("shared.bin");
            let f2 = sub_b.join("shared-link.bin");
            fs::write(&f1, vec![0x5Au8; 16_384]).unwrap();
            fs::hard_link(&f1, &f2).unwrap();

            let root = probe_activity_root(&base).unwrap();
            let s1 = measure_folder_snapshot(
                &root,
                ScanBudget::default(),
                &crate::record::CancelToken::new(),
                &mut |_| {},
            )
            .unwrap();
            assert!(s1.complete);
            assert!(s1.root_verified_after);
            assert_eq!(s1.file_count, 1);
            let bytes1 = s1.allocated_bytes.expect("complete bytes");
            assert!(bytes1 > 0);
            if let Some(vs) = s1.volume_space {
                assert!(vs.total_bytes >= vs.available_bytes);
            }

            // Move hard link to another subfolder inside the same scope -> union delta 0.
            let sub_c = base.join("c");
            fs::create_dir_all(&sub_c).unwrap();
            fs::rename(&f2, sub_c.join("moved-link.bin")).unwrap();
            let s2 = measure_folder_snapshot(
                &root,
                ScanBudget::default(),
                &crate::record::CancelToken::new(),
                &mut |_| {},
            )
            .unwrap();
            assert!(s2.complete);
            assert_eq!(s2.allocated_bytes, Some(bytes1));
            assert_eq!(s2.file_count, 1);

            let _ = fs::remove_dir_all(&base);
        }
    }
}

pub use self::ffi::{
    drive_volume_id, investigate_folder, list_fixed_drives, measure_folder_snapshot,
    probe_activity_root, probe_volume_space, probe_volume_target, record_drive,
    record_drive_with_folders, record_drive_with_observer, record_drive_with_stop,
    record_target_with_folders, record_target_with_folders_expecting, reveal_verified_path,
    target_volume_id, validate_folders_for_target, validate_folders_for_target_with_id,
    volume_id_for_path, ConsoleCtrlGuard, Win32FolderFs,
};
