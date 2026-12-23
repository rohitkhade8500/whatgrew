#[allow(unsafe_code)]
mod ffi {
    use std::ffi::{CStr, CString, OsStr};
    #[cfg(target_os = "linux")]
    use std::fs;
    use std::mem;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Component, Path, PathBuf};
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Instant;

    use crate::activity::{
        classify_storage_category, folder_display_label, normalize_relative_path,
        unix_timespec_to_ms, ActivityAggregator, ActivityBudget, ActivityEntryKind,
        ActivityObservation, ActivityProgress, ActivityResult, ActivityRootInfo,
        ActivityStopReason, ActivityWindow, KnownAppAnchors, ProgressThrottle, RevealCandidate,
    };
    use crate::error::CoreError;
    use crate::folder::{
        validate_watched_folders, BatchFolderScanner, ScanBatchOutcome, ScanBudget,
        ScanStatusObserver,
    };
    use crate::model::{
        DriveLetter, RecordingTarget, SessionDocument, SessionResult, VolumeId,
        MAX_DEDUP_IDENTITIES, MAX_ELAPSED_MS, MAX_FOLDERS, MAX_SCAN_DEPTH,
    };
    #[cfg(target_os = "macos")]
    use crate::platform::unix_folder_logic::SF_DATALESS;
    use crate::platform::unix_folder_logic::{
        scan_unix_batch_with_ops, UnixDirEntry, UnixFileType, UnixOpenError, UnixPlatformPolicy,
        UnixRootInfo, UnixScannerOps, UnixStatSnapshot,
    };
    #[cfg(target_os = "macos")]
    use crate::platform::unix_volume_logic::{
        checked_statfs_bytes, is_supported_macos_fstype_name, macos_volume_id,
    };
    #[cfg(target_os = "linux")]
    use crate::platform::unix_volume_logic::{
        checked_statvfs_bytes, evaluate_linux_statx_probe, is_supported_linux_fs_magic,
        parse_fdinfo_mount_id, resolve_mountinfo, verify_linux_fallback_identity,
        LinuxFallbackStat, LinuxStatxCall, LinuxStatxDecision, LinuxStatxSample, MountInfoEntry,
    };
    use crate::platform::unix_volume_logic::{
        CheckedUnixVolumeProvider, UnixMountError, UnixMountProbe, UnixVolumeSyscalls,
    };
    use crate::record::{
        record_session_with_folders_v3, Cancellation, ExpectingVolumeProvider, MonotonicClock,
        SampleObserver, StopSignal, ThreadedVolumeProvider, DEFAULT_PROBE_TIMEOUT,
    };

    static SIG_CANCELLED: AtomicBool = AtomicBool::new(false);
    static SIG_GUARD_ACTIVE: AtomicBool = AtomicBool::new(false);

    extern "C" fn signal_handler(sig: libc::c_int) {
        let already = SIG_CANCELLED.swap(true, Ordering::SeqCst);
        if already {
            // SAFETY: Restoring `SIG_DFL` and calling `raise(sig)` are async-signal-safe
            // under POSIX.1-2008 so a second Ctrl+C / SIGTERM terminates immediately.
            unsafe {
                let mut dfl: libc::sigaction = mem::zeroed();
                dfl.sa_sigaction = libc::SIG_DFL;
                let _ = libc::sigemptyset(&mut dfl.sa_mask);
                let _ = libc::sigaction(sig, &dfl, ptr::null_mut());
                let _ = libc::raise(sig);
            }
        }
    }

    /// RAII guard installing lock-free `SIGINT` and `SIGTERM` cancellation handlers.
    pub struct SignalCancelGuard {
        prev_int: libc::sigaction,
        prev_term: libc::sigaction,
    }

    impl SignalCancelGuard {
        pub fn install() -> Option<Self> {
            if SIG_GUARD_ACTIVE
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
            {
                return None;
            }
            SIG_CANCELLED.store(false, Ordering::SeqCst);
            // SAFETY: `signal_handler` only swaps a `'static` `AtomicBool` and restores `SIG_DFL`
            // on a repeated signal. Both prior actions are saved and restored in `Drop`.
            unsafe {
                let mut act: libc::sigaction = mem::zeroed();
                act.sa_sigaction = signal_handler as *const () as usize;
                let _ = libc::sigemptyset(&mut act.sa_mask);
                let mut prev_int: libc::sigaction = mem::zeroed();
                if libc::sigaction(libc::SIGINT, &act, &mut prev_int) != 0 {
                    SIG_GUARD_ACTIVE.store(false, Ordering::Release);
                    return None;
                }
                let mut prev_term: libc::sigaction = mem::zeroed();
                if libc::sigaction(libc::SIGTERM, &act, &mut prev_term) != 0 {
                    let _ = libc::sigaction(libc::SIGINT, &prev_int, ptr::null_mut());
                    SIG_GUARD_ACTIVE.store(false, Ordering::Release);
                    return None;
                }
                Some(Self {
                    prev_int,
                    prev_term,
                })
            }
        }

        pub fn cancel_flag(&self) -> &'static AtomicBool {
            &SIG_CANCELLED
        }
    }

    impl Drop for SignalCancelGuard {
        fn drop(&mut self) {
            // SAFETY: Restores the exact previous signal actions captured in `install`.
            unsafe {
                let _ = libc::sigaction(libc::SIGINT, &self.prev_int, ptr::null_mut());
                let _ = libc::sigaction(libc::SIGTERM, &self.prev_term, ptr::null_mut());
            }
            SIG_GUARD_ACTIVE.store(false, Ordering::Release);
        }
    }

    struct OwnedFd(libc::c_int);

    impl OwnedFd {
        fn raw(&self) -> libc::c_int {
            self.0
        }

        fn into_raw(self) -> libc::c_int {
            let fd = self.0;
            mem::forget(self);
            fd
        }
    }

    impl Drop for OwnedFd {
        fn drop(&mut self) {
            // SAFETY: `self.0` is an open file descriptor owned uniquely by this wrapper.
            unsafe {
                let _ = libc::close(self.0);
            }
        }
    }

    struct OwnedDir {
        raw_fd: libc::c_int,
        dirp: *mut libc::DIR,
    }

    impl OwnedDir {
        fn from_fd(fd: OwnedFd) -> Option<Self> {
            let raw = fd.raw();
            // SAFETY: `fdopendir` takes ownership of `raw` only when it returns non-null.
            let dirp = unsafe { libc::fdopendir(raw) };
            if dirp.is_null() {
                None
            } else {
                let _ = fd.into_raw();
                Some(Self { raw_fd: raw, dirp })
            }
        }

        fn next_name(&mut self) -> Result<Option<CString>, ()> {
            loop {
                clear_errno();
                // SAFETY: `self.dirp` is a valid directory stream returned by `fdopendir`.
                let ent = unsafe { libc::readdir(self.dirp) };
                if ent.is_null() {
                    let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                    return if err == 0 { Ok(None) } else { Err(()) };
                }
                // SAFETY: `ent` is non-null and `d_name` is NUL-terminated.
                let name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) };
                let bytes = name.to_bytes();
                if bytes == b"." || bytes == b".." {
                    continue;
                }
                return Ok(Some(name.to_owned()));
            }
        }
    }

    impl Drop for OwnedDir {
        fn drop(&mut self) {
            // SAFETY: `self.dirp` is a valid `DIR*` stream closed exactly once.
            unsafe {
                let _ = libc::closedir(self.dirp);
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn clear_errno() {
        // SAFETY: `__errno_location` returns a valid mutable pointer for the calling thread.
        unsafe {
            *libc::__errno_location() = 0;
        }
    }

    #[cfg(target_os = "macos")]
    fn clear_errno() {
        // SAFETY: `__error` returns a valid mutable pointer for the calling thread.
        unsafe {
            *libc::__error() = 0;
        }
    }

    fn path_to_cstr(path: &Path) -> Option<CString> {
        CString::new(path.as_os_str().as_bytes()).ok()
    }

    fn open_dir_no_follow(path: &Path) -> Result<OwnedFd, UnixMountError> {
        let c_path = path_to_cstr(path).ok_or(UnixMountError::InvalidPath)?;
        // SAFETY: `c_path` is NUL-terminated. `O_DIRECTORY | O_NOFOLLOW | O_NONBLOCK`
        // prevents following symlinks or blocking on FIFOs/device nodes.
        let fd = unsafe {
            libc::open(
                c_path.as_ptr(),
                libc::O_RDONLY
                    | libc::O_DIRECTORY
                    | libc::O_NOFOLLOW
                    | libc::O_CLOEXEC
                    | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            let raw = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            return if raw == libc::ENOTDIR || raw == libc::ELOOP || raw == libc::EINVAL {
                Err(UnixMountError::InvalidPath)
            } else {
                Err(UnixMountError::Unavailable)
            };
        }
        Ok(OwnedFd(fd))
    }

    fn open_dir_at_no_follow(dir_fd: libc::c_int, name: &CStr) -> Result<OwnedFd, UnixOpenError> {
        // SAFETY: `dir_fd` is an open directory fd and `name` is a NUL-terminated entry name.
        let fd = unsafe {
            libc::openat(
                dir_fd,
                name.as_ptr(),
                libc::O_RDONLY
                    | libc::O_DIRECTORY
                    | libc::O_NOFOLLOW
                    | libc::O_CLOEXEC
                    | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            let raw = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            return if raw == libc::ENOTDIR || raw == libc::ELOOP || raw == libc::EINVAL {
                Err(UnixOpenError::UnsafeOrSubstituted)
            } else {
                Err(UnixOpenError::UnreadableDir)
            };
        }
        Ok(OwnedFd(fd))
    }

    /// Walks an absolute directory path component-by-component with `openat(..., O_NOFOLLOW)`,
    /// rejecting symlinked ancestors while keeping at most two directory descriptors open.
    fn open_abs_dir_no_follow_ancestors(path: &Path) -> Result<OwnedFd, UnixOpenError> {
        let root_c =
            CStr::from_bytes_with_nul(b"/\0").map_err(|_| UnixOpenError::UnsafeOrSubstituted)?;
        // SAFETY: `root_c` is static NUL-terminated "/".
        let raw_root = unsafe {
            libc::open(
                root_c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NONBLOCK,
            )
        };
        if raw_root < 0 {
            return Err(UnixOpenError::UnreadableDir);
        }
        let mut current = OwnedFd(raw_root);
        let mut saw_root = false;
        for comp in path.components() {
            match comp {
                Component::RootDir => saw_root = true,
                Component::CurDir => {}
                Component::ParentDir | Component::Prefix(_) => {
                    return Err(UnixOpenError::UnsafeOrSubstituted);
                }
                Component::Normal(seg) => {
                    if !saw_root {
                        return Err(UnixOpenError::UnsafeOrSubstituted);
                    }
                    let c_seg = CString::new(seg.as_bytes())
                        .map_err(|_| UnixOpenError::UnsafeOrSubstituted)?;
                    #[cfg(target_os = "macos")]
                    if is_dataless_at(current.raw(), &c_seg)? {
                        return Err(UnixOpenError::UnsafeOrSubstituted);
                    }
                    // `next` opens while `current` is open, then `current` drops immediately (max 2 FDs).
                    let next = open_dir_at_no_follow(current.raw(), &c_seg)?;
                    current = next;
                }
            }
        }
        if !saw_root {
            return Err(UnixOpenError::UnsafeOrSubstituted);
        }
        Ok(current)
    }

    #[cfg(target_os = "macos")]
    fn is_dataless_at(dir_fd: libc::c_int, name: &CStr) -> Result<bool, UnixOpenError> {
        let mut st: libc::stat = unsafe { mem::zeroed() };
        // SAFETY: `dir_fd` is open, `name` is NUL-terminated, and `st` is valid writable storage.
        let rc =
            unsafe { libc::fstatat(dir_fd, name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) };
        if rc != 0 {
            return Err(UnixOpenError::UnreadableDir);
        }
        Ok((st.st_flags & SF_DATALESS) != 0)
    }

    #[cfg(target_os = "macos")]
    fn is_dataless_lstat(path: &Path) -> Result<bool, UnixOpenError> {
        let c_path = path_to_cstr(path).ok_or(UnixOpenError::UnsafeOrSubstituted)?;
        let mut st: libc::stat = unsafe { mem::zeroed() };
        // SAFETY: `c_path` is NUL-terminated and `st` is valid writable storage.
        let rc = unsafe { libc::lstat(c_path.as_ptr(), &mut st) };
        if rc != 0 {
            return Err(UnixOpenError::UnreadableDir);
        }
        Ok((st.st_flags & SF_DATALESS) != 0)
    }

    fn mode_to_file_type(mode: libc::mode_t) -> UnixFileType {
        match mode & libc::S_IFMT {
            libc::S_IFDIR => UnixFileType::Directory,
            libc::S_IFREG => UnixFileType::Regular,
            libc::S_IFLNK => UnixFileType::Symlink,
            _ => UnixFileType::Other,
        }
    }

    #[cfg(target_os = "linux")]
    fn encode_dev(major: u32, minor: u32) -> u64 {
        (u64::from(major) << 32) | u64::from(minor)
    }

    /// Queries `statx` strictly populating `nlink`, `blocks`, and `mount_id` only when the
    /// corresponding `stx_mask` bits are set by the kernel.
    #[cfg(target_os = "linux")]
    fn statx_snapshot(
        dir_fd: libc::c_int,
        name: &CStr,
        flags: libc::c_int,
    ) -> Option<UnixStatSnapshot> {
        let mut stx: libc::statx = unsafe { mem::zeroed() };
        let mask = libc::STATX_MNT_ID | libc::STATX_BASIC_STATS | libc::STATX_BTIME;
        // SAFETY: `name` is NUL-terminated and `stx` is valid writable storage.
        let rc = unsafe { libc::statx(dir_fd, name.as_ptr(), flags, mask, &mut stx) };
        if rc != 0 {
            return None;
        }
        if (stx.stx_mask & libc::STATX_TYPE) == 0 || (stx.stx_mask & libc::STATX_INO) == 0 {
            return None;
        }
        let dev = encode_dev(stx.stx_dev_major, stx.stx_dev_minor);
        let mount_id = if (stx.stx_mask & libc::STATX_MNT_ID) != 0 {
            Some(stx.stx_mnt_id)
        } else {
            None
        };
        let nlink = if (stx.stx_mask & libc::STATX_NLINK) != 0 {
            Some(u64::from(stx.stx_nlink))
        } else {
            None
        };
        let blocks = if (stx.stx_mask & libc::STATX_BLOCKS) != 0 {
            i64::try_from(stx.stx_blocks).ok()
        } else {
            None
        };
        // Never fall back to `stx_ctime`; use real `STATX_BTIME` and `STATX_MTIME` only.
        let birth_ms = if (stx.stx_mask & libc::STATX_BTIME) != 0 {
            unix_timespec_to_ms(stx.stx_btime.tv_sec, i64::from(stx.stx_btime.tv_nsec))
        } else {
            None
        };
        let modified_ms = if (stx.stx_mask & libc::STATX_MTIME) != 0 {
            unix_timespec_to_ms(stx.stx_mtime.tv_sec, i64::from(stx.stx_mtime.tv_nsec))
        } else {
            None
        };
        Some(UnixStatSnapshot {
            dev,
            ino: stx.stx_ino,
            file_type: mode_to_file_type(libc::mode_t::from(stx.stx_mode)),
            nlink,
            blocks,
            mount_id,
            bsd_flags: 0,
            birth_ms,
            modified_ms,
        })
    }

    #[cfg(target_os = "linux")]
    fn mountinfo_entry_for_path(abs_path: &Path) -> Option<MountInfoEntry> {
        let abs = abs_path.to_str()?;
        let mountinfo = fs::read_to_string("/proc/self/mountinfo").ok()?;
        resolve_mountinfo(abs, &mountinfo)
    }

    #[cfg(target_os = "linux")]
    fn fdinfo_mount_id_for_fd(fd: &OwnedFd) -> Option<u64> {
        let fdinfo = fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.raw())).ok()?;
        parse_fdinfo_mount_id(&fdinfo)
    }

    #[cfg(target_os = "linux")]
    fn statx_call_result(rc: libc::c_int, errno: Option<i32>, stx: &libc::statx) -> LinuxStatxCall {
        if rc != 0 {
            return if errno == Some(libc::ENOSYS) {
                LinuxStatxCall::UnsupportedSyscall
            } else {
                LinuxStatxCall::Failed
            };
        }
        let has_type = (stx.stx_mask & libc::STATX_TYPE) != 0;
        let has_ino = (stx.stx_mask & libc::STATX_INO) != 0;
        let nlink = ((stx.stx_mask & libc::STATX_NLINK) != 0).then(|| u64::from(stx.stx_nlink));
        let blocks = ((stx.stx_mask & libc::STATX_BLOCKS) != 0)
            .then(|| i64::try_from(stx.stx_blocks).ok())
            .flatten();
        let mount_id = ((stx.stx_mask & libc::STATX_MNT_ID) != 0).then_some(stx.stx_mnt_id);
        LinuxStatxCall::Ok(LinuxStatxSample {
            dev_major: stx.stx_dev_major,
            dev_minor: stx.stx_dev_minor,
            ino: stx.stx_ino,
            file_type: mode_to_file_type(libc::mode_t::from(stx.stx_mode)),
            nlink,
            blocks,
            mount_id,
            has_type,
            has_ino,
        })
    }

    #[cfg(target_os = "linux")]
    fn fallback_stat_from_libc(st: &libc::stat) -> LinuxFallbackStat {
        #[allow(clippy::unnecessary_cast)]
        LinuxFallbackStat {
            dev_major: libc::major(st.st_dev),
            dev_minor: libc::minor(st.st_dev),
            ino: st.st_ino as u64,
            file_type: mode_to_file_type(st.st_mode),
            nlink: Some(st.st_nlink as u64),
            blocks: Some(st.st_blocks as i64),
        }
    }

    #[cfg(target_os = "linux")]
    fn stat_entry_snapshot(dir_fd: libc::c_int, name: &CStr) -> Option<UnixStatSnapshot> {
        // Require `statx` directly so device encoding, `blocks`, `nlink`, and `mount_id`
        // come from one authoritative source and missing bits stay `None` (fail closed).
        statx_snapshot(
            dir_fd,
            name,
            libc::AT_SYMLINK_NOFOLLOW | libc::AT_NO_AUTOMOUNT,
        )
    }

    #[cfg(target_os = "macos")]
    fn stat_entry_snapshot(dir_fd: libc::c_int, name: &CStr) -> Option<UnixStatSnapshot> {
        let mut st: libc::stat = unsafe { mem::zeroed() };
        // SAFETY: `dir_fd` is valid, `name` is NUL-terminated, and `st` is valid writable storage.
        let rc =
            unsafe { libc::fstatat(dir_fd, name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) };
        if rc != 0 {
            return None;
        }
        #[allow(clippy::unnecessary_cast)]
        Some(UnixStatSnapshot {
            dev: st.st_dev as u64,
            ino: st.st_ino as u64,
            file_type: mode_to_file_type(st.st_mode),
            nlink: Some(u64::from(st.st_nlink)),
            blocks: Some(st.st_blocks as i64),
            mount_id: None,
            bsd_flags: st.st_flags,
            birth_ms: unix_timespec_to_ms(
                st.st_birthtimespec.tv_sec as i64,
                st.st_birthtimespec.tv_nsec as i64,
            ),
            modified_ms: unix_timespec_to_ms(
                st.st_mtimespec.tv_sec as i64,
                st.st_mtimespec.tv_nsec as i64,
            ),
        })
    }

    #[cfg(target_os = "linux")]
    fn probe_linux_fd_identity(
        fd: &OwnedFd,
        abs_path: &Path,
    ) -> Result<(VolumeId, UnixStatSnapshot), UnixMountError> {
        let mut sfs: libc::statfs = unsafe { mem::zeroed() };
        // SAFETY: `fd.raw()` is an open directory descriptor and `sfs` is writable storage.
        if unsafe { libc::fstatfs(fd.raw(), &mut sfs) } != 0 {
            return Err(UnixMountError::Unavailable);
        }
        #[allow(clippy::unnecessary_cast)]
        let magic = (sfs.f_type as u64) & 0xFFFF_FFFF;
        if !is_supported_linux_fs_magic(magic) {
            return Err(UnixMountError::UnsupportedFilesystem);
        }

        let empty = CStr::from_bytes_with_nul(b"\0").map_err(|_| UnixMountError::Unavailable)?;
        let c_path = path_to_cstr(abs_path).ok_or(UnixMountError::InvalidPath)?;
        let mut stx_path: libc::statx = unsafe { mem::zeroed() };
        let mut stx_fd: libc::statx = unsafe { mem::zeroed() };
        let mask = libc::STATX_MNT_ID | libc::STATX_BASIC_STATS;
        // SAFETY: `c_path` and `empty` are NUL-terminated; `stx_path` and `stx_fd` are writable.
        let path_rc = unsafe {
            libc::statx(
                libc::AT_FDCWD,
                c_path.as_ptr(),
                libc::AT_NO_AUTOMOUNT | libc::AT_SYMLINK_NOFOLLOW,
                mask,
                &mut stx_path,
            )
        };
        let path_errno = if path_rc != 0 {
            std::io::Error::last_os_error().raw_os_error()
        } else {
            None
        };
        let fd_rc = unsafe {
            libc::statx(
                fd.raw(),
                empty.as_ptr(),
                libc::AT_EMPTY_PATH | libc::AT_NO_AUTOMOUNT,
                mask,
                &mut stx_fd,
            )
        };
        let fd_errno = if fd_rc != 0 {
            std::io::Error::last_os_error().raw_os_error()
        } else {
            None
        };
        match evaluate_linux_statx_probe(
            statx_call_result(path_rc, path_errno, &stx_path),
            statx_call_result(fd_rc, fd_errno, &stx_fd),
        ) {
            LinuxStatxDecision::Verified(volume_id, snap) => return Ok((volume_id, snap)),
            LinuxStatxDecision::Reject(err) => return Err(err),
            LinuxStatxDecision::NeedsMountInfoFallback => {}
        }

        // Pre-5.8 fallback (only when `statx` returned `ENOSYS` or lacked `STATX_MNT_ID`):
        // require consistent `(dev, ino, mount_id)` across `fstat` + `/proc/self/fdinfo/<fd>`
        // and `lstat` + `/proc/self/mountinfo`, failing closed on any missing or mismatched field.
        let mountinfo_entry = mountinfo_entry_for_path(abs_path);
        let fd_mount_id = fdinfo_mount_id_for_fd(fd);
        let mut st_fd: libc::stat = unsafe { mem::zeroed() };
        // SAFETY: `fd.raw()` is open and `st_fd` is valid writable storage.
        let fd_stat = (unsafe { libc::fstat(fd.raw(), &mut st_fd) } == 0)
            .then(|| fallback_stat_from_libc(&st_fd));
        let mut st_path: libc::stat = unsafe { mem::zeroed() };
        // SAFETY: `c_path` is NUL-terminated and `st_path` is valid writable storage.
        let path_stat = (unsafe { libc::lstat(c_path.as_ptr(), &mut st_path) } == 0)
            .then(|| fallback_stat_from_libc(&st_path));
        verify_linux_fallback_identity(fd_stat, path_stat, fd_mount_id, mountinfo_entry.as_ref())
    }

    #[cfg(target_os = "macos")]
    fn probe_macos_fd_identity(
        fd: &OwnedFd,
    ) -> Result<(VolumeId, UnixStatSnapshot), UnixMountError> {
        const _: () = assert!(mem::size_of::<libc::fsid_t>() == 8);
        let mut sfs: libc::statfs = unsafe { mem::zeroed() };
        // SAFETY: `fd.raw()` is an open directory descriptor and `sfs` is writable storage.
        if unsafe { libc::fstatfs(fd.raw(), &mut sfs) } != 0 {
            return Err(UnixMountError::Unavailable);
        }
        if (sfs.f_flags & (libc::MNT_LOCAL as u32)) == 0 {
            return Err(UnixMountError::UnsupportedFilesystem);
        }
        let nul = sfs
            .f_fstypename
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(sfs.f_fstypename.len());
        let fstype_bytes: Vec<u8> = sfs.f_fstypename[..nul].iter().map(|&c| c as u8).collect();
        let fstype = std::str::from_utf8(&fstype_bytes)
            .map_err(|_| UnixMountError::UnsupportedFilesystem)?;
        if !is_supported_macos_fstype_name(fstype) {
            return Err(UnixMountError::UnsupportedFilesystem);
        }
        let mut st: libc::stat = unsafe { mem::zeroed() };
        // SAFETY: `fd.raw()` is open and `st` is valid writable storage.
        if unsafe { libc::fstat(fd.raw(), &mut st) } != 0 {
            return Err(UnixMountError::Unavailable);
        }
        let mut fsid_bytes = [0u8; 8];
        // SAFETY: Compile-time assert guarantees `fsid_t` is exactly 8 bytes.
        unsafe {
            ptr::copy_nonoverlapping(
                (&sfs.f_fsid as *const libc::fsid_t).cast::<u8>(),
                fsid_bytes.as_mut_ptr(),
                8,
            );
        }
        let volume_id =
            macos_volume_id(st.st_dev, fsid_bytes).ok_or(UnixMountError::Unavailable)?;
        #[allow(clippy::unnecessary_cast)]
        let snap = UnixStatSnapshot {
            dev: st.st_dev as u64,
            ino: st.st_ino as u64,
            file_type: mode_to_file_type(st.st_mode),
            nlink: Some(u64::from(st.st_nlink)),
            blocks: Some(st.st_blocks as i64),
            mount_id: None,
            bsd_flags: st.st_flags,
            birth_ms: unix_timespec_to_ms(
                st.st_birthtimespec.tv_sec as i64,
                st.st_birthtimespec.tv_nsec as i64,
            ),
            modified_ms: unix_timespec_to_ms(
                st.st_mtimespec.tv_sec as i64,
                st.st_mtimespec.tv_nsec as i64,
            ),
        };
        Ok((volume_id, snap))
    }

    fn probe_fd_identity(
        fd: &OwnedFd,
        abs_path: &Path,
    ) -> Result<(VolumeId, UnixStatSnapshot), UnixMountError> {
        #[cfg(target_os = "linux")]
        {
            probe_linux_fd_identity(fd, abs_path)
        }
        #[cfg(target_os = "macos")]
        {
            let _ = abs_path;
            probe_macos_fd_identity(fd)
        }
    }

    fn probe_native_mount(path: &Path) -> Result<UnixMountProbe<OwnedFd>, UnixMountError> {
        let fd = open_dir_no_follow(path)?;
        let (volume_id, _snap) = probe_fd_identity(&fd, path)?;
        Ok(UnixMountProbe {
            volume_id,
            handle: fd,
        })
    }

    fn available_bytes_for_fd(fd: &OwnedFd) -> Option<u64> {
        #[cfg(target_os = "linux")]
        {
            let mut vfs: libc::statvfs = unsafe { mem::zeroed() };
            // SAFETY: `fd.raw()` is open and `vfs` is valid writable storage.
            if unsafe { libc::fstatvfs(fd.raw(), &mut vfs) } != 0 {
                return None;
            }
            #[allow(clippy::unnecessary_cast)]
            checked_statvfs_bytes(vfs.f_bavail as u64, vfs.f_frsize as u64)
        }
        #[cfg(target_os = "macos")]
        {
            let mut sfs: libc::statfs = unsafe { mem::zeroed() };
            // SAFETY: `fd.raw()` is open and `sfs` is valid writable storage.
            if unsafe { libc::fstatfs(fd.raw(), &mut sfs) } != 0 {
                return None;
            }
            checked_statfs_bytes(sfs.f_bavail, u64::from(sfs.f_bsize))
        }
    }

    struct NativeUnixSyscalls {
        target_path: PathBuf,
    }

    impl UnixVolumeSyscalls for NativeUnixSyscalls {
        type Handle = OwnedFd;

        fn probe_mount(&mut self) -> Result<UnixMountProbe<Self::Handle>, UnixMountError> {
            probe_native_mount(&self.target_path)
        }

        fn available_bytes(&mut self, handle: &Self::Handle) -> Option<u64> {
            available_bytes_for_fd(handle)
        }
    }

    struct NativeUnixScannerOps {
        target_path: PathBuf,
        expected_volume_id: VolumeId,
    }

    impl UnixScannerOps for NativeUnixScannerOps {
        type DirHandle = OwnedDir;

        fn policy(&self) -> UnixPlatformPolicy {
            if cfg!(target_os = "linux") {
                UnixPlatformPolicy::Linux
            } else {
                UnixPlatformPolicy::MacOs
            }
        }

        fn verify_target_mount(&mut self) -> Result<(), UnixOpenError> {
            match probe_native_mount(&self.target_path) {
                Ok(probe) if probe.volume_id == self.expected_volume_id => Ok(()),
                _ => Err(UnixOpenError::TargetLost),
            }
        }

        fn open_verified_root(
            &mut self,
            root: &Path,
        ) -> Result<(Self::DirHandle, UnixRootInfo), UnixOpenError> {
            // Check macOS SF_DATALESS via lstat before opening the root descriptor.
            #[cfg(target_os = "macos")]
            if is_dataless_lstat(root)? {
                return Err(UnixOpenError::UnsafeOrSubstituted);
            }
            let fd = open_abs_dir_no_follow_ancestors(root)?;
            let (vol_id, snap) = match probe_fd_identity(&fd, root) {
                Ok(res) => res,
                Err(_) => {
                    self.verify_target_mount()?;
                    return Err(UnixOpenError::UnsafeOrSubstituted);
                }
            };
            // Reject any root that does not resolve to the exact expected recording volume
            // (including same-device Linux bind mounts and swapped mounts).
            if vol_id != self.expected_volume_id {
                self.verify_target_mount()?;
                return Err(UnixOpenError::UnsafeOrSubstituted);
            }
            #[cfg(target_os = "macos")]
            if (snap.bsd_flags & SF_DATALESS) != 0 {
                return Err(UnixOpenError::UnsafeOrSubstituted);
            }
            let dir_stream = OwnedDir::from_fd(fd).ok_or(UnixOpenError::UnreadableDir)?;
            Ok((
                dir_stream,
                UnixRootInfo {
                    volume_id: vol_id,
                    stat: snap,
                },
            ))
        }

        fn open_verified_subdir(
            &mut self,
            root: &Path,
            rel_path: &Path,
            expected_root: &UnixRootInfo,
        ) -> Result<Self::DirHandle, UnixOpenError> {
            // Re-open root without following symlink ancestors, verify mount matches,
            // then step through `rel_path` keeping at most 2 FDs open simultaneously.
            let mut current = open_abs_dir_no_follow_ancestors(root)?;
            let (root_vol, root_snap) = probe_fd_identity(&current, root)
                .map_err(|_| UnixOpenError::UnsafeOrSubstituted)?;
            if root_vol != expected_root.volume_id || root_snap.ino != expected_root.stat.ino {
                return Err(UnixOpenError::UnsafeOrSubstituted);
            }
            let mut cur_path = root.to_path_buf();
            for comp in rel_path.components() {
                let Component::Normal(seg) = comp else {
                    return Err(UnixOpenError::UnsafeOrSubstituted);
                };
                let c_seg =
                    CString::new(seg.as_bytes()).map_err(|_| UnixOpenError::UnsafeOrSubstituted)?;
                #[cfg(target_os = "macos")]
                if is_dataless_at(current.raw(), &c_seg)? {
                    return Err(UnixOpenError::UnsafeOrSubstituted);
                }
                let next = open_dir_at_no_follow(current.raw(), &c_seg)?;
                cur_path.push(seg);
                let (sub_vol, sub_snap) = probe_fd_identity(&next, &cur_path)
                    .map_err(|_| UnixOpenError::UnsafeOrSubstituted)?;
                if sub_vol != expected_root.volume_id || sub_snap.dev != expected_root.stat.dev {
                    return Err(UnixOpenError::CrossMount);
                }
                #[cfg(target_os = "macos")]
                if (sub_snap.bsd_flags & SF_DATALESS) != 0 {
                    return Err(UnixOpenError::UnsafeOrSubstituted);
                }
                current = next;
            }
            OwnedDir::from_fd(current).ok_or(UnixOpenError::UnreadableDir)
        }

        fn next_entry(&mut self, dir: &mut Self::DirHandle) -> Result<Option<UnixDirEntry>, ()> {
            let Some(name_c) = dir.next_name()? else {
                return Ok(None);
            };
            let stat = stat_entry_snapshot(dir.raw_fd, &name_c);
            let name = PathBuf::from(OsStr::from_bytes(name_c.as_bytes()));
            Ok(Some(UnixDirEntry { name, stat }))
        }

        fn close_dir(&mut self, dir: Self::DirHandle) {
            drop(dir);
        }

        fn verify_root_unchanged(
            &mut self,
            root: &Path,
            expected_root: &UnixRootInfo,
        ) -> Result<(), UnixOpenError> {
            #[cfg(target_os = "macos")]
            if is_dataless_lstat(root)? {
                return Err(UnixOpenError::UnsafeOrSubstituted);
            }
            let fd = open_abs_dir_no_follow_ancestors(root)?;
            let (vol_id, snap) = match probe_fd_identity(&fd, root) {
                Ok(res) => res,
                Err(_) => {
                    self.verify_target_mount()?;
                    return Err(UnixOpenError::UnsafeOrSubstituted);
                }
            };
            if vol_id != expected_root.volume_id || snap.ino != expected_root.stat.ino {
                self.verify_target_mount()?;
                return Err(UnixOpenError::UnsafeOrSubstituted);
            }
            Ok(())
        }
    }

    struct UnixBatchScanner {
        ops: NativeUnixScannerOps,
        max_identities: usize,
    }

    impl UnixBatchScanner {
        fn new(target_path: PathBuf, expected_volume_id: VolumeId) -> Self {
            Self {
                ops: NativeUnixScannerOps {
                    target_path,
                    expected_volume_id,
                },
                max_identities: MAX_DEDUP_IDENTITIES,
            }
        }
    }

    impl BatchFolderScanner for UnixBatchScanner {
        fn scan_batch(
            &mut self,
            paths: &[PathBuf],
            budget: ScanBudget,
            cancel: &dyn Cancellation,
            clock_ms: &dyn Fn() -> u64,
        ) -> Result<ScanBatchOutcome, CoreError> {
            scan_unix_batch_with_ops(
                &mut self.ops,
                paths,
                budget,
                self.max_identities,
                MAX_SCAN_DEPTH,
                cancel,
                clock_ms,
            )
        }
    }

    pub fn list_fixed_drives() -> Vec<DriveLetter> {
        Vec::new()
    }

    pub fn drive_volume_id(_drive: DriveLetter) -> Option<VolumeId> {
        None
    }

    pub fn volume_id_for_path(path: &Path) -> Option<VolumeId> {
        probe_native_mount(path).ok().map(|p| p.volume_id)
    }

    pub fn probe_volume_target(target: &RecordingTarget) -> Result<VolumeId, CoreError> {
        match target {
            RecordingTarget::WindowsDrive(_) => Err(CoreError::UnsupportedPlatform),
            RecordingTarget::UnixPath(path) => match probe_native_mount(path) {
                Ok(probe) => Ok(probe.volume_id),
                Err(UnixMountError::InvalidPath) => Err(CoreError::InvalidVolumePath),
                Err(UnixMountError::UnsupportedFilesystem) => Err(CoreError::UnsupportedFilesystem),
                Err(UnixMountError::Unavailable) => Err(CoreError::BaselineUnavailable),
            },
        }
    }

    pub fn target_volume_id(target: &RecordingTarget) -> Option<VolumeId> {
        probe_volume_target(target).ok()
    }

    pub fn validate_folders_for_target_with_id(
        target: &RecordingTarget,
        expected_volume_id: &VolumeId,
        raw_paths: &[PathBuf],
    ) -> Result<Vec<crate::folder::ValidatedFolder>, CoreError> {
        if raw_paths.len() > MAX_FOLDERS {
            return Err(CoreError::TooManyFolders);
        }
        let current_vol = probe_volume_target(target)?;
        if current_vol != *expected_volume_id {
            return Err(CoreError::VolumeChanged);
        }
        if raw_paths.is_empty() {
            return Ok(Vec::new());
        }
        // Reject macOS SF_DATALESS root directories via `lstat` before opening or watching.
        #[cfg(target_os = "macos")]
        for raw in raw_paths {
            if is_dataless_lstat(raw).map_err(|_| CoreError::FolderUnreadable)? {
                return Err(CoreError::FolderUnreadable);
            }
        }
        validate_watched_folders(raw_paths, expected_volume_id, volume_id_for_path)
    }

    pub fn validate_folders_for_target(
        target: &RecordingTarget,
        raw_paths: &[PathBuf],
    ) -> Result<Vec<crate::folder::ValidatedFolder>, CoreError> {
        if raw_paths.len() > MAX_FOLDERS {
            return Err(CoreError::TooManyFolders);
        }
        if raw_paths.is_empty() {
            return Ok(Vec::new());
        }
        let vol_id = probe_volume_target(target)?;
        validate_folders_for_target_with_id(target, &vol_id, raw_paths)
    }

    pub fn record_drive(
        _drive: DriveLetter,
        _duration_secs: u64,
        _cancel: &dyn Cancellation,
    ) -> Result<SessionResult, CoreError> {
        Err(CoreError::UnsupportedPlatform)
    }

    pub fn record_drive_with_stop(
        _drive: DriveLetter,
        _duration_secs: u64,
        _cancel: &dyn Cancellation,
        _stop: &dyn StopSignal,
    ) -> Result<SessionResult, CoreError> {
        Err(CoreError::UnsupportedPlatform)
    }

    pub fn record_drive_with_observer(
        _drive: DriveLetter,
        _duration_secs: u64,
        _cancel: &dyn Cancellation,
        _stop: &dyn StopSignal,
        _observer: &mut dyn SampleObserver,
    ) -> Result<SessionResult, CoreError> {
        Err(CoreError::UnsupportedPlatform)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_drive_with_folders(
        _drive: DriveLetter,
        _duration_secs: u64,
        _folder_paths: &[PathBuf],
        _cancel: &dyn Cancellation,
        _stop: &dyn StopSignal,
        _observer: &mut dyn SampleObserver,
        _scan_status: &mut dyn ScanStatusObserver,
    ) -> Result<SessionDocument, CoreError> {
        Err(CoreError::UnsupportedPlatform)
    }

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
        let expected_vol = probe_volume_target(target)?;
        record_target_with_folders_expecting(
            target,
            &expected_vol,
            duration_secs,
            folder_paths,
            cancel,
            stop,
            observer,
            scan_status,
        )
    }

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
        let Some(target_path) = target.as_unix_path() else {
            return Err(CoreError::UnsupportedPlatform);
        };
        let validated =
            validate_folders_for_target_with_id(target, expected_volume_id, folder_paths)?;

        let mut clock = MonotonicClock::new();
        let inner = ExpectingVolumeProvider::new(
            CheckedUnixVolumeProvider::new(NativeUnixSyscalls {
                target_path: target_path.to_path_buf(),
            }),
            expected_volume_id.clone(),
        );
        let mut provider = ThreadedVolumeProvider::new(inner, DEFAULT_PROBE_TIMEOUT, cancel);
        let origin = Instant::now();
        let scan_clock =
            Arc::new(move || u64::try_from(origin.elapsed().as_millis()).unwrap_or(MAX_ELAPSED_MS));
        record_session_with_folders_v3(
            duration_secs,
            &mut clock,
            &mut provider,
            cancel,
            stop,
            observer,
            &validated,
            UnixBatchScanner::new(target_path.to_path_buf(), expected_volume_id.clone()),
            ScanBudget::default(),
            scan_clock,
            scan_status,
        )
    }

    pub fn probe_activity_root(path: &Path) -> Result<ActivityRootInfo, CoreError> {
        let target = RecordingTarget::parse_unix_path(path.as_os_str())?;
        let expected_vol = probe_volume_target(&target)?;
        #[cfg(target_os = "macos")]
        if is_dataless_lstat(path).map_err(|_| CoreError::FolderUnreadable)? {
            return Err(CoreError::FolderUnreadable);
        }
        let fd = open_abs_dir_no_follow_ancestors(path).map_err(|_| CoreError::FolderUnreadable)?;
        let (vol_id, snap) =
            probe_fd_identity(&fd, path).map_err(|_| CoreError::UnsupportedFilesystem)?;
        if vol_id != expected_vol {
            return Err(CoreError::VolumeChanged);
        }
        #[cfg(target_os = "macos")]
        if (snap.bsd_flags & SF_DATALESS) != 0 {
            return Err(CoreError::FolderUnreadable);
        }
        Ok(ActivityRootInfo {
            label: folder_display_label(path),
            scope_description: "Local volume folder",
            path: path.to_path_buf(),
            volume_id: vol_id,
            root_identity: crate::folder::FileIdentity::new(snap.dev, snap.ino as u128),
        })
    }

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
        let mut ops = NativeUnixScannerOps {
            target_path: root.path.clone(),
            expected_volume_id: root.volume_id.clone(),
        };
        crate::platform::unix_folder_logic::investigate_unix_with_ops(
            &mut ops,
            root,
            window,
            limit,
            budget,
            anchors,
            scan_id,
            cancel,
            on_progress,
        )
    }

    fn is_safe_single_basename_unix(name: &OsStr) -> bool {
        let bytes = name.as_bytes();
        !bytes.is_empty()
            && bytes != b"."
            && bytes != b".."
            && !bytes.contains(&b'/')
            && !bytes.contains(&0)
    }

    pub fn reveal_verified_path(
        root: &ActivityRootInfo,
        candidate: &RevealCandidate,
    ) -> Result<(), CoreError> {
        if !cfg!(target_os = "macos") {
            return Err(CoreError::RevealUnavailable);
        }
        if !is_safe_single_basename_unix(&candidate.file_name) {
            return Err(CoreError::RevealTargetChanged);
        }
        let mut current = open_abs_dir_no_follow_ancestors(&root.path)
            .map_err(|_| CoreError::RevealTargetChanged)?;
        let (root_vol, root_snap) =
            probe_fd_identity(&current, &root.path).map_err(|_| CoreError::RevealTargetChanged)?;
        if root_vol != root.volume_id
            || crate::folder::FileIdentity::new(root_snap.dev, root_snap.ino as u128)
                != root.root_identity
        {
            return Err(CoreError::RevealTargetChanged);
        }

        let mut cur_path = root.path.clone();
        let mut idx = 0usize;
        for comp in candidate.rel_parent.components() {
            let Component::Normal(seg) = comp else {
                return Err(CoreError::RevealTargetChanged);
            };
            if !is_safe_single_basename_unix(seg) {
                return Err(CoreError::RevealTargetChanged);
            }
            let c_seg = CString::new(seg.as_bytes()).map_err(|_| CoreError::RevealTargetChanged)?;
            #[cfg(target_os = "macos")]
            if is_dataless_at(current.raw(), &c_seg).map_err(|_| CoreError::RevealTargetChanged)? {
                return Err(CoreError::RevealTargetChanged);
            }
            let next = open_dir_at_no_follow(current.raw(), &c_seg)
                .map_err(|_| CoreError::RevealTargetChanged)?;
            cur_path.push(seg);
            let (sub_vol, sub_snap) =
                probe_fd_identity(&next, &cur_path).map_err(|_| CoreError::RevealTargetChanged)?;
            let Some(&expected_dir_id) = candidate.parent_chain.get(idx) else {
                return Err(CoreError::RevealTargetChanged);
            };
            if sub_vol != root.volume_id
                || sub_snap.dev != root_snap.dev
                || crate::folder::FileIdentity::new(sub_snap.dev, sub_snap.ino as u128)
                    != expected_dir_id
            {
                return Err(CoreError::RevealTargetChanged);
            }
            current = next;
            idx += 1;
        }
        if idx != candidate.parent_chain.len() {
            return Err(CoreError::RevealTargetChanged);
        }

        let c_file = CString::new(candidate.file_name.as_bytes())
            .map_err(|_| CoreError::RevealTargetChanged)?;
        let Some(snap) = stat_entry_snapshot(current.raw(), &c_file) else {
            return Err(CoreError::RevealTargetChanged);
        };
        if snap.file_type != UnixFileType::Regular
            || snap.dev != root_snap.dev
            || crate::folder::FileIdentity::new(snap.dev, snap.ino as u128)
                != candidate.file_identity
        {
            return Err(CoreError::RevealTargetChanged);
        }
        #[cfg(target_os = "macos")]
        if (snap.bsd_flags & SF_DATALESS) != 0 {
            return Err(CoreError::RevealTargetChanged);
        }
        #[cfg(target_os = "macos")]
        {
            let full_target = cur_path.join(&candidate.file_name);
            if !full_target.starts_with(&root.path) {
                return Err(CoreError::RevealTargetChanged);
            }
            let status = std::process::Command::new("/usr/bin/open")
                .arg("-R")
                .arg(&full_target)
                .status()
                .map_err(|_| CoreError::RevealUnavailable)?;
            if status.success() {
                Ok(())
            } else {
                Err(CoreError::RevealUnavailable)
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(CoreError::RevealUnavailable)
        }
    }

    pub fn probe_volume_space(
        root: &ActivityRootInfo,
    ) -> Option<crate::snapshot::VolumeSpaceReading> {
        let fd = open_dir_no_follow(&root.path).ok()?;
        let (vol_id, _snap) = probe_fd_identity(&fd, &root.path).ok()?;
        if vol_id != root.volume_id {
            return None;
        }
        #[cfg(target_os = "linux")]
        {
            let mut vfs: libc::statvfs = unsafe { mem::zeroed() };
            // SAFETY: `fd.raw()` is open and `vfs` is valid writable storage.
            if unsafe { libc::fstatvfs(fd.raw(), &mut vfs) } != 0 {
                return None;
            }
            #[allow(clippy::unnecessary_cast)]
            let avail = checked_statvfs_bytes(vfs.f_bavail as u64, vfs.f_frsize as u64)?;
            #[allow(clippy::unnecessary_cast)]
            let total = checked_statvfs_bytes(vfs.f_blocks as u64, vfs.f_frsize as u64)?;
            if avail > total {
                return None;
            }
            Some(crate::snapshot::VolumeSpaceReading {
                available_bytes: avail,
                total_bytes: total,
            })
        }
        #[cfg(target_os = "macos")]
        {
            let mut sfs: libc::statfs = unsafe { mem::zeroed() };
            // SAFETY: `fd.raw()` is open and `sfs` is valid writable storage.
            if unsafe { libc::fstatfs(fd.raw(), &mut sfs) } != 0 {
                return None;
            }
            let avail = checked_statfs_bytes(sfs.f_bavail, u64::from(sfs.f_bsize))?;
            let total = checked_statfs_bytes(sfs.f_blocks, u64::from(sfs.f_bsize))?;
            if avail > total {
                return None;
            }
            Some(crate::snapshot::VolumeSpaceReading {
                available_bytes: avail,
                total_bytes: total,
            })
        }
    }

    pub fn measure_folder_snapshot(
        root: &ActivityRootInfo,
        budget: ScanBudget,
        cancel: &dyn Cancellation,
        on_progress: &mut dyn FnMut(crate::snapshot::SnapshotProgress),
    ) -> Result<crate::snapshot::SnapshotMeasurement, CoreError> {
        let mut ops = NativeUnixScannerOps {
            target_path: root.path.clone(),
            expected_volume_id: root.volume_id.clone(),
        };
        let clock_ms = || {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .and_then(|d| i64::try_from(d.as_millis()).ok())
                .unwrap_or(0)
        };
        let mut measurement = crate::platform::unix_folder_logic::scan_unix_snapshot_with_ops(
            &mut ops,
            root,
            budget,
            MAX_DEDUP_IDENTITIES,
            MAX_SCAN_DEPTH,
            cancel,
            &clock_ms,
            on_progress,
        )?;
        measurement.volume_space = probe_volume_space(root);
        Ok(measurement)
    }

    #[cfg(test)]
    mod tests {
        #[cfg(not(target_os = "linux"))]
        use std::fs;
        use std::os::unix::fs::MetadataExt;
        use std::time::{SystemTime, UNIX_EPOCH};

        use super::*;
        use crate::platform::unix_folder_logic::unix_allocated_bytes;
        use crate::record::{CancelToken, VolumeProvider};

        fn temp_dir(tag: &str) -> PathBuf {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "whatgrew_unix_test_{}_{}_{tag}",
                std::process::id(),
                nanos
            ));
            fs::create_dir_all(&dir).unwrap();
            fs::canonicalize(&dir).unwrap()
        }

        #[test]
        fn native_provider_and_verified_scanner_work_on_local_temp_volume() {
            let base = temp_dir("provider");
            let ra = base.join("root-a");
            let rb = base.join("root-b");
            fs::create_dir_all(&ra).unwrap();
            fs::create_dir_all(&rb).unwrap();

            let target = RecordingTarget::parse_unix_path(base.as_os_str()).unwrap();
            let vol_id = probe_volume_target(&target).expect(
                "local temp directory must sit on a supported filesystem for positive native verification",
            );

            // Exercise production CheckedUnixVolumeProvider + available-space read.
            let mut provider = CheckedUnixVolumeProvider::new(NativeUnixSyscalls {
                target_path: base.clone(),
            });
            let baseline = provider.read_baseline().unwrap();
            assert_eq!(baseline.volume_id, vol_id);
            let sample = provider.read_sample(&vol_id).unwrap();
            let _ = sample; // read-only query succeeded

            // Regular non-ASCII file with duplicate link in root-a and cross-root link in root-b.
            let src = ra.join("café-テスト.bin");
            fs::write(&src, vec![0xABu8; 8_192]).unwrap();
            fs::hard_link(&src, ra.join("dup-a.bin")).unwrap();
            fs::hard_link(&src, rb.join("shared-b.bin")).unwrap();
            let src_alloc =
                unix_allocated_bytes(fs::symlink_metadata(&src).unwrap().blocks() as i64).unwrap();

            // Sparse file compared directly against OS st_blocks * 512.
            let sparse = ra.join("sparse.bin");
            {
                let f = fs::File::create(&sparse).unwrap();
                f.set_len(1_048_576).unwrap();
            }
            let sparse_alloc =
                unix_allocated_bytes(fs::symlink_metadata(&sparse).unwrap().blocks() as i64)
                    .unwrap();

            // Symlinks must succeed in fixture creation and never be followed.
            std::os::unix::fs::symlink(&rb, ra.join("link-dir")).unwrap();
            std::os::unix::fs::symlink(&src, ra.join("link-file")).unwrap();

            // FIFO special file must never be opened or block.
            let fifo_path = ra.join("pipe");
            let fifo_c = CString::new(fifo_path.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);

            let validated =
                validate_folders_for_target_with_id(&target, &vol_id, &[ra.clone(), rb.clone()])
                    .unwrap();
            let paths: Vec<PathBuf> = validated.iter().map(|f| f.path().to_path_buf()).collect();

            let mut scanner = UnixBatchScanner::new(base.clone(), vol_id.clone());
            let cancel = CancelToken::new();
            let ab = scanner
                .scan_batch(&paths, ScanBudget::default(), &cancel, &|| 10)
                .unwrap();
            assert!(ab.observations[0].complete);
            assert!(ab.observations[1].complete);
            assert_eq!(ab.observations[0].files, 2);
            assert_eq!(ab.observations[1].files, 1);
            assert_eq!(ab.observations[0].bytes, Some(src_alloc + sparse_alloc));
            assert_eq!(ab.observations[1].bytes, Some(src_alloc));
            assert_eq!(ab.union_bytes, Some(src_alloc + sparse_alloc));

            let ba = scanner
                .scan_batch(
                    &[paths[1].clone(), paths[0].clone()],
                    ScanBudget::default(),
                    &cancel,
                    &|| 20,
                )
                .unwrap();
            assert_eq!(ba.union_bytes, ab.union_bytes);

            // Unlink both names in root-a; root-b retains allocation.
            fs::remove_file(&src).unwrap();
            fs::remove_file(ra.join("dup-a.bin")).unwrap();
            let after = scanner
                .scan_batch(&paths, ScanBudget::default(), &cancel, &|| 30)
                .unwrap();
            assert_eq!(after.observations[0].bytes, Some(sparse_alloc));
            assert_eq!(after.observations[1].bytes, Some(src_alloc));
            assert_eq!(after.union_bytes, Some(src_alloc + sparse_alloc));

            let _ = fs::remove_dir_all(&base);
        }

        #[cfg(target_os = "linux")]
        #[test]
        fn linux_rejects_proc_and_pseudo_mounts() {
            let target = RecordingTarget::parse_unix_path(OsStr::new("/proc")).unwrap();
            assert_eq!(
                probe_volume_target(&target),
                Err(CoreError::UnsupportedFilesystem)
            );
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn macos_rejects_devfs_mount() {
            let target = RecordingTarget::parse_unix_path(OsStr::new("/dev")).unwrap();
            assert_eq!(
                probe_volume_target(&target),
                Err(CoreError::UnsupportedFilesystem)
            );
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use self::ffi::{
    drive_volume_id, investigate_folder, list_fixed_drives, measure_folder_snapshot,
    probe_activity_root, probe_volume_space, probe_volume_target, record_drive,
    record_drive_with_folders, record_drive_with_observer, record_drive_with_stop,
    record_target_with_folders, record_target_with_folders_expecting, reveal_verified_path,
    target_volume_id, validate_folders_for_target, validate_folders_for_target_with_id,
    volume_id_for_path, SignalCancelGuard,
};
