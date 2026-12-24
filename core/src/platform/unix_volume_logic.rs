#[cfg(any(target_os = "linux", test))]
use super::unix_folder_logic::{UnixFileType, UnixStatSnapshot};
use crate::model::VolumeId;
use crate::record::{SampleReadError, VolumeError, VolumeProvider, VolumeReading};

/// Computes user-available bytes on Linux from `statvfs` (`f_bavail * f_frsize`).
///
/// Rejects zero fragment size and checked `u64` overflow.
#[cfg(any(target_os = "linux", test))]
pub(super) fn checked_statvfs_bytes(b_avail: u64, frsize: u64) -> Option<u64> {
    if frsize == 0 {
        return None;
    }
    b_avail.checked_mul(frsize)
}

/// Computes user-available bytes on macOS from `statfs` (`f_bavail * f_bsize`).
///
/// Rejects zero block size and checked `u64` overflow.
#[cfg(any(target_os = "macos", test))]
pub(super) fn checked_statfs_bytes(bavail: u64, bsize: u64) -> Option<u64> {
    if bsize == 0 {
        return None;
    }
    bavail.checked_mul(bsize)
}

/// Builds an opaque Linux volume identity combining device major/minor and mount ID.
///
/// Including `mount_id` distinguishes bind mounts and replacements that share the same device.
#[cfg(any(target_os = "linux", test))]
pub(super) fn linux_volume_id(dev_major: u32, dev_minor: u32, mount_id: u64) -> Option<VolumeId> {
    VolumeId::new(format!("linux:{dev_major}:{dev_minor}:{mount_id}"))
}

/// Builds an opaque macOS volume identity combining `st_dev` and `statfs.f_fsid` raw bytes.
#[cfg(any(target_os = "macos", test))]
pub(super) fn macos_volume_id(dev: i32, fsid_bytes: [u8; 8]) -> Option<VolumeId> {
    let fsid_u64 = u64::from_le_bytes(fsid_bytes);
    VolumeId::new(format!("macos:{dev}:{fsid_u64}"))
}

/// Conservative allowlist of Linux local block filesystem magic numbers (`statfs.f_type`).
///
/// Excludes network (`nfs`, `cifs`, `smb`), virtual/pseudo (`proc`, `sysfs`, `devtmpfs`,
/// `tmpfs`, `cgroup*`, `autofs`, `overlay`, `squashfs`), and FUSE mounts.
#[cfg(any(target_os = "linux", test))]
pub(super) fn is_supported_linux_fs_magic(magic: u64) -> bool {
    matches!(
        magic,
        0x0000_EF53 // ext2 / ext3 / ext4
        | 0x5846_5342 // xfs
        | 0x9123_683E // btrfs
        | 0xF2F5_2010 // f2fs
        | 0x2FC1_2FC1 // zfs
        | 0xCA45_1A4E // bcachefs
    )
}

/// Conservative allowlist of Linux local block filesystem names (from `/proc/self/mountinfo`).
#[cfg(any(target_os = "linux", test))]
pub(super) fn is_supported_linux_fstype_name(fstype: &str) -> bool {
    matches!(
        fstype,
        "ext2" | "ext3" | "ext4" | "xfs" | "btrfs" | "f2fs" | "zfs" | "bcachefs"
    )
}

/// Conservative allowlist of macOS local filesystem names (`statfs.f_fstypename`).
///
/// Callers must also require `statfs.f_flags & MNT_LOCAL != 0`.
#[cfg(any(target_os = "macos", test))]
pub(super) fn is_supported_macos_fstype_name(fstype: &str) -> bool {
    matches!(fstype.to_ascii_lowercase().as_str(), "apfs" | "hfs")
}

/// Parsed entry from Linux `/proc/self/mountinfo` (used only if `statx` lacks `STATX_MNT_ID`).
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MountInfoEntry {
    pub(super) mount_id: u64,
    pub(super) dev_major: u32,
    pub(super) dev_minor: u32,
    pub(super) mount_point: String,
    pub(super) fstype: String,
}

#[cfg(any(target_os = "linux", test))]
fn unescape_mountinfo_field(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 3 < bytes.len() {
            let d0 = bytes[i + 1];
            let d1 = bytes[i + 2];
            let d2 = bytes[i + 3];
            if (b'0'..=b'7').contains(&d0)
                && (b'0'..=b'7').contains(&d1)
                && (b'0'..=b'7').contains(&d2)
            {
                let val = ((d0 - b'0') << 6) | ((d1 - b'0') << 3) | (d2 - b'0');
                out.push(val);
                i += 4;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_mountinfo_line(line: &str) -> Option<MountInfoEntry> {
    let (left, right) = line.split_once(" - ")?;
    let mut left_fields = left.split(' ');
    let mount_id: u64 = left_fields.next()?.parse().ok()?;
    let _parent_id = left_fields.next()?;
    let maj_min = left_fields.next()?;
    let (maj_s, min_s) = maj_min.split_once(':')?;
    let dev_major: u32 = maj_s.parse().ok()?;
    let dev_minor: u32 = min_s.parse().ok()?;
    let _root = left_fields.next()?;
    let mount_point_raw = left_fields.next()?;
    let mount_point = unescape_mountinfo_field(mount_point_raw)?;
    if !mount_point.starts_with('/') {
        return None;
    }
    let fstype = right.split(' ').next()?.to_string();
    if fstype.is_empty() {
        return None;
    }
    Some(MountInfoEntry {
        mount_id,
        dev_major,
        dev_minor,
        mount_point,
        fstype,
    })
}

#[cfg(any(target_os = "linux", test))]
fn mount_point_matches(path: &str, mount_point: &str) -> bool {
    if mount_point == "/" {
        return path.starts_with('/');
    }
    if path == mount_point {
        return true;
    }
    path.strip_prefix(mount_point)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// Resolves the mount entry containing `abs_path` from `/proc/self/mountinfo` text only
/// (no filesystem probing). Picks the last entry at the longest matching mount point.
#[cfg(any(target_os = "linux", test))]
pub(super) fn resolve_mountinfo(abs_path: &str, mountinfo: &str) -> Option<MountInfoEntry> {
    if !abs_path.starts_with('/') {
        return None;
    }
    let mut best: Option<MountInfoEntry> = None;
    for line in mountinfo.lines() {
        let Some(entry) = parse_mountinfo_line(line) else {
            continue;
        };
        if !mount_point_matches(abs_path, &entry.mount_point) {
            continue;
        }
        let replace = match &best {
            None => true,
            Some(prev) => entry.mount_point.len() >= prev.mount_point.len(),
        };
        if replace {
            best = Some(entry);
        }
    }
    best
}

/// Parses `mnt_id:` from Linux `/proc/self/fdinfo/<fd>` text.
///
/// Rejects absent, malformed, or conflicting duplicate `mnt_id:` lines.
#[cfg(any(target_os = "linux", test))]
pub(super) fn parse_fdinfo_mount_id(fdinfo: &str) -> Option<u64> {
    let mut found: Option<u64> = None;
    for line in fdinfo.lines() {
        let Some(rest) = line.strip_prefix("mnt_id:") else {
            continue;
        };
        let parsed: u64 = rest.trim().parse().ok()?;
        match found {
            None => found = Some(parsed),
            Some(prev) if prev == parsed => {}
            Some(_) => return None,
        }
    }
    found
}

/// Extracted `statx` fields used by portable Linux mount-identity verification.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LinuxStatxSample {
    pub(super) dev_major: u32,
    pub(super) dev_minor: u32,
    pub(super) ino: u64,
    pub(super) file_type: UnixFileType,
    pub(super) nlink: Option<u64>,
    pub(super) blocks: Option<i64>,
    pub(super) mount_id: Option<u64>,
    pub(super) has_type: bool,
    pub(super) has_ino: bool,
}

/// Outcome of a single Linux `statx` syscall, preserving whether the syscall is unsupported.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LinuxStatxCall {
    Ok(LinuxStatxSample),
    /// Kernel returned `ENOSYS` because `statx` is unavailable.
    UnsupportedSyscall,
    /// Any other failure (`EACCES`, `EIO`, `ENOENT`, `ELOOP`, etc.) must fail closed.
    Failed,
}

/// Basic `stat`/`fstat`/`lstat` snapshot used in the pre-5.8 Linux fallback path.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LinuxFallbackStat {
    pub(super) dev_major: u32,
    pub(super) dev_minor: u32,
    pub(super) ino: u64,
    pub(super) file_type: UnixFileType,
    pub(super) nlink: Option<u64>,
    pub(super) blocks: Option<i64>,
}

/// Decision returned by evaluating paired pathname and descriptor `statx` probes.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum LinuxStatxDecision {
    Verified(VolumeId, UnixStatSnapshot),
    NeedsMountInfoFallback,
    Reject(UnixMountError),
}

#[cfg(any(target_os = "linux", test))]
fn encode_linux_dev(major: u32, minor: u32) -> u64 {
    (u64::from(major) << 32) | u64::from(minor)
}

/// Evaluates paired pathname and descriptor `statx` probes on Linux.
///
/// Only falls back to `/proc/self/mountinfo` + `/proc/self/fdinfo/<fd>` when `statx`
/// is unavailable (`ENOSYS` on both probes) or when both probes succeed without
/// `STATX_MNT_ID`. Arbitrary `statx` errors, asymmetric capabilities, or mismatched
/// `(dev, ino, mount_id)` fail closed.
#[cfg(any(target_os = "linux", test))]
pub(super) fn evaluate_linux_statx_probe(
    path_call: LinuxStatxCall,
    fd_call: LinuxStatxCall,
) -> LinuxStatxDecision {
    match (path_call, fd_call) {
        (LinuxStatxCall::UnsupportedSyscall, LinuxStatxCall::UnsupportedSyscall) => {
            LinuxStatxDecision::NeedsMountInfoFallback
        }
        (LinuxStatxCall::Ok(p), LinuxStatxCall::Ok(f)) => {
            if p.mount_id.is_none() && f.mount_id.is_none() {
                return LinuxStatxDecision::NeedsMountInfoFallback;
            }
            let (Some(p_mnt), Some(f_mnt)) = (p.mount_id, f.mount_id) else {
                return LinuxStatxDecision::Reject(UnixMountError::Unavailable);
            };
            if !p.has_type || !p.has_ino || !f.has_type || !f.has_ino {
                return LinuxStatxDecision::Reject(UnixMountError::Unavailable);
            }
            if p.file_type != UnixFileType::Directory || f.file_type != UnixFileType::Directory {
                return LinuxStatxDecision::Reject(UnixMountError::Unavailable);
            }
            if p.dev_major != f.dev_major
                || p.dev_minor != f.dev_minor
                || p.ino != f.ino
                || p_mnt != f_mnt
            {
                return LinuxStatxDecision::Reject(UnixMountError::Unavailable);
            }
            let Some(volume_id) = linux_volume_id(f.dev_major, f.dev_minor, f_mnt) else {
                return LinuxStatxDecision::Reject(UnixMountError::Unavailable);
            };
            let snap = UnixStatSnapshot {
                dev: encode_linux_dev(f.dev_major, f.dev_minor),
                ino: f.ino,
                file_type: f.file_type,
                nlink: f.nlink,
                blocks: f.blocks,
                mount_id: Some(f_mnt),
                bsd_flags: 0,
                birth_ms: None,
                modified_ms: None,
            };
            LinuxStatxDecision::Verified(volume_id, snap)
        }
        _ => LinuxStatxDecision::Reject(UnixMountError::Unavailable),
    }
}

/// Verifies mount identity on older Linux kernels lacking `STATX_MNT_ID` by requiring
/// consistent `(dev, ino, mount_id)` across the open descriptor (`fstat` + `fdinfo`)
/// and the pathname (`lstat` + `mountinfo`). Missing or mismatched evidence fails closed.
#[cfg(any(target_os = "linux", test))]
pub(super) fn verify_linux_fallback_identity(
    fd_stat: Option<LinuxFallbackStat>,
    path_stat: Option<LinuxFallbackStat>,
    fd_mount_id: Option<u64>,
    mountinfo_entry: Option<&MountInfoEntry>,
) -> Result<(VolumeId, UnixStatSnapshot), UnixMountError> {
    let entry = mountinfo_entry.ok_or(UnixMountError::Unavailable)?;
    if !is_supported_linux_fstype_name(&entry.fstype) {
        return Err(UnixMountError::UnsupportedFilesystem);
    }
    let fs = fd_stat.ok_or(UnixMountError::Unavailable)?;
    let ps = path_stat.ok_or(UnixMountError::Unavailable)?;
    let fd_mnt = fd_mount_id.ok_or(UnixMountError::Unavailable)?;
    if fs.file_type != UnixFileType::Directory || ps.file_type != UnixFileType::Directory {
        return Err(UnixMountError::Unavailable);
    }
    if ps.dev_major != fs.dev_major
        || ps.dev_minor != fs.dev_minor
        || ps.ino != fs.ino
        || entry.dev_major != fs.dev_major
        || entry.dev_minor != fs.dev_minor
        || entry.mount_id != fd_mnt
    {
        return Err(UnixMountError::Unavailable);
    }
    let volume_id =
        linux_volume_id(fs.dev_major, fs.dev_minor, fd_mnt).ok_or(UnixMountError::Unavailable)?;
    let snap = UnixStatSnapshot {
        dev: encode_linux_dev(fs.dev_major, fs.dev_minor),
        ino: fs.ino,
        file_type: fs.file_type,
        nlink: fs.nlink,
        blocks: fs.blocks,
        mount_id: Some(fd_mnt),
        bsd_flags: 0,
        birth_ms: None,
        modified_ms: None,
    };
    Ok((volume_id, snap))
}

/// Error returned when inspecting a Unix mount before/after reading free space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UnixMountError {
    InvalidPath,
    UnsupportedFilesystem,
    Unavailable,
}

/// Successful mount identity probe holding an open descriptor/handle for space queries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct UnixMountProbe<H> {
    pub(super) volume_id: VolumeId,
    pub(super) handle: H,
}

/// Low-level Unix mount probe primitives isolated from decision logic for cross-OS testing.
pub(super) trait UnixVolumeSyscalls {
    type Handle;

    fn probe_mount(&mut self) -> Result<UnixMountProbe<Self::Handle>, UnixMountError>;
    fn available_bytes(&mut self, handle: &Self::Handle) -> Option<u64>;
}

/// Portable Unix volume identity and failure classification logic shared by Linux, macOS, and tests.
pub(super) struct CheckedUnixVolumeProvider<S> {
    syscalls: S,
}

impl<S: UnixVolumeSyscalls> CheckedUnixVolumeProvider<S> {
    pub(super) fn new(syscalls: S) -> Self {
        Self { syscalls }
    }

    fn recheck_mount(&mut self, expected_id: &VolumeId) -> Result<(), SampleReadError> {
        let after = self
            .syscalls
            .probe_mount()
            .map_err(|_| SampleReadError::DriveLost)?;
        if after.volume_id != *expected_id {
            return Err(SampleReadError::IdentityChanged);
        }
        Ok(())
    }
}

impl<S: UnixVolumeSyscalls> VolumeProvider for CheckedUnixVolumeProvider<S> {
    fn read_baseline(&mut self) -> Result<VolumeReading, VolumeError> {
        let before = match self.syscalls.probe_mount() {
            Ok(probe) => probe,
            Err(UnixMountError::InvalidPath) => return Err(VolumeError::InvalidVolumePath),
            Err(UnixMountError::UnsupportedFilesystem) => {
                return Err(VolumeError::UnsupportedFilesystem);
            }
            Err(UnixMountError::Unavailable) => return Err(VolumeError::BaselineUnavailable),
        };
        let Some(available_bytes) = self.syscalls.available_bytes(&before.handle) else {
            return Err(VolumeError::BaselineUnavailable);
        };
        let after = self
            .syscalls
            .probe_mount()
            .map_err(|_| VolumeError::BaselineUnavailable)?;
        if after.volume_id != before.volume_id {
            return Err(VolumeError::BaselineUnavailable);
        }
        Ok(VolumeReading {
            volume_id: before.volume_id,
            available_bytes,
        })
    }

    fn read_sample(&mut self, expected_id: &VolumeId) -> Result<u64, SampleReadError> {
        let before = self
            .syscalls
            .probe_mount()
            .map_err(|_| SampleReadError::DriveLost)?;
        if before.volume_id != *expected_id {
            return Err(SampleReadError::IdentityChanged);
        }
        match self.syscalls.available_bytes(&before.handle) {
            Some(available_bytes) => {
                self.recheck_mount(expected_id)?;
                Ok(available_bytes)
            }
            None => {
                self.recheck_mount(expected_id)?;
                Err(SampleReadError::TransientFailure)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    struct ScriptedUnixSyscalls {
        probes: VecDeque<Result<UnixMountProbe<String>, UnixMountError>>,
        spaces: VecDeque<Option<u64>>,
    }

    impl ScriptedUnixSyscalls {
        fn new(
            probes: Vec<Result<UnixMountProbe<String>, UnixMountError>>,
            spaces: Vec<Option<u64>>,
        ) -> Self {
            Self {
                probes: probes.into(),
                spaces: spaces.into(),
            }
        }

        fn assert_drained(&self) {
            assert!(self.probes.is_empty(), "unconsumed probes");
            assert!(self.spaces.is_empty(), "unconsumed spaces");
        }
    }

    impl UnixVolumeSyscalls for ScriptedUnixSyscalls {
        type Handle = String;

        fn probe_mount(&mut self) -> Result<UnixMountProbe<Self::Handle>, UnixMountError> {
            self.probes.pop_front().expect("unexpected probe_mount")
        }

        fn available_bytes(&mut self, _handle: &Self::Handle) -> Option<u64> {
            self.spaces.pop_front().expect("unexpected available_bytes")
        }
    }

    #[test]
    fn checked_space_math_rejects_zero_units_and_overflow() {
        assert_eq!(checked_statvfs_bytes(10, 4096), Some(40_960));
        assert_eq!(checked_statvfs_bytes(0, 4096), Some(0));
        assert_eq!(checked_statvfs_bytes(10, 0), None);
        assert_eq!(checked_statvfs_bytes(u64::MAX, 2), None);

        assert_eq!(checked_statfs_bytes(5, 4096), Some(20_480));
        assert_eq!(checked_statfs_bytes(5, 0), None);
        assert_eq!(checked_statfs_bytes(u64::MAX / 2 + 1, 2), None);
    }

    #[test]
    fn volume_ids_distinguish_bind_mounts_and_redact_debug() {
        let a = linux_volume_id(8, 1, 100).unwrap();
        let bind_same_dev = linux_volume_id(8, 1, 200).unwrap();
        let same = linux_volume_id(8, 1, 100).unwrap();
        assert_eq!(a, same);
        assert_ne!(a, bind_same_dev);
        assert!(!format!("{a:?}").contains("linux"));
        assert!(!format!("{a:?}").contains("100"));

        let ma = macos_volume_id(16777220, [1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        let mb = macos_volume_id(16777220, [9, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        assert_ne!(ma, mb);
        assert!(!format!("{ma:?}").contains("16777220"));
    }

    #[test]
    fn filesystem_allowlists_reject_network_pseudo_and_fuse_mounts() {
        for magic in [
            0xEF53,
            0x5846_5342,
            0x9123_683E,
            0xF2F5_2010,
            0x2FC1_2FC1,
            0xCA45_1A4E,
        ] {
            assert!(is_supported_linux_fs_magic(magic));
        }
        for rejected in [
            0x0102_1994,
            0x9FA0,
            0x6265_6572,
            0x6969,
            0x6573_5546,
            0x794C_7630,
        ] {
            assert!(!is_supported_linux_fs_magic(rejected));
        }
        assert!(is_supported_linux_fstype_name("ext4"));
        assert!(is_supported_linux_fstype_name("btrfs"));
        assert!(!is_supported_linux_fstype_name("nfs4"));
        assert!(!is_supported_linux_fstype_name("cifs"));
        assert!(!is_supported_linux_fstype_name("fuse.sshfs"));
        assert!(!is_supported_linux_fstype_name("tmpfs"));
        assert!(!is_supported_linux_fstype_name("proc"));
        assert!(!is_supported_linux_fstype_name("overlay"));

        assert!(is_supported_macos_fstype_name("apfs"));
        assert!(is_supported_macos_fstype_name("HFS"));
        assert!(!is_supported_macos_fstype_name("smbfs"));
        assert!(!is_supported_macos_fstype_name("nfs"));
        assert!(!is_supported_macos_fstype_name("osxfuse"));
        assert!(!is_supported_macos_fstype_name("devfs"));
        assert!(!is_supported_macos_fstype_name("tmpfs"));
    }

    #[test]
    fn mountinfo_parser_handles_escapes_and_nested_bind_mounts() {
        let sample = "\
22 1 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n\
31 22 8:1 /data /mnt/bind\\040dir rw,relatime - ext4 /dev/sda1 rw\n\
45 22 0:25 / /mnt/bind\\040dir/nested rw - tmpfs tmpfs rw\n";

        let root = resolve_mountinfo("/home/test", sample).unwrap();
        assert_eq!(root.mount_id, 22);
        assert_eq!((root.dev_major, root.dev_minor), (8, 1));
        assert_eq!(root.fstype, "ext4");

        let bind = resolve_mountinfo("/mnt/bind dir/sub", sample).unwrap();
        assert_eq!(bind.mount_id, 31);
        assert_eq!(bind.fstype, "ext4");

        let nested = resolve_mountinfo("/mnt/bind dir/nested/file", sample).unwrap();
        assert_eq!(nested.mount_id, 45);
        assert_eq!(nested.fstype, "tmpfs");

        // Prefix collision ("/mnt/bind dir2") must NOT match "/mnt/bind dir".
        let sibling = resolve_mountinfo("/mnt/bind dir2", sample).unwrap();
        assert_eq!(sibling.mount_id, 22);

        assert!(resolve_mountinfo("relative/path", sample).is_none());
    }

    #[test]
    fn unix_volume_provider_covers_baseline_swap_bind_loss_and_transient() {
        let id_a = linux_volume_id(8, 1, 10).unwrap();
        let id_bind = linux_volume_id(8, 1, 11).unwrap();
        let probe = |id: &VolumeId| {
            Ok(UnixMountProbe {
                volume_id: id.clone(),
                handle: "fd".to_string(),
            })
        };

        // Baseline ok
        let mut p = CheckedUnixVolumeProvider::new(ScriptedUnixSyscalls::new(
            vec![probe(&id_a), probe(&id_a)],
            vec![Some(5_000)],
        ));
        assert_eq!(
            p.read_baseline(),
            Ok(VolumeReading {
                volume_id: id_a.clone(),
                available_bytes: 5_000,
            })
        );
        p.syscalls.assert_drained();

        // Unsupported filesystem on baseline
        let mut p = CheckedUnixVolumeProvider::new(ScriptedUnixSyscalls::new(
            vec![Err(UnixMountError::UnsupportedFilesystem)],
            vec![],
        ));
        assert_eq!(p.read_baseline(), Err(VolumeError::UnsupportedFilesystem));

        // Invalid path on baseline
        let mut p = CheckedUnixVolumeProvider::new(ScriptedUnixSyscalls::new(
            vec![Err(UnixMountError::InvalidPath)],
            vec![],
        ));
        assert_eq!(p.read_baseline(), Err(VolumeError::InvalidVolumePath));

        // Bind-mount swap before read => IdentityChanged
        let mut p = CheckedUnixVolumeProvider::new(ScriptedUnixSyscalls::new(
            vec![probe(&id_bind)],
            vec![],
        ));
        assert_eq!(p.read_sample(&id_a), Err(SampleReadError::IdentityChanged));

        // Swap after read => IdentityChanged
        let mut p = CheckedUnixVolumeProvider::new(ScriptedUnixSyscalls::new(
            vec![probe(&id_a), probe(&id_bind)],
            vec![Some(4_000)],
        ));
        assert_eq!(p.read_sample(&id_a), Err(SampleReadError::IdentityChanged));

        // Space read fails while mount unchanged => TransientFailure
        let mut p = CheckedUnixVolumeProvider::new(ScriptedUnixSyscalls::new(
            vec![probe(&id_a), probe(&id_a)],
            vec![None],
        ));
        assert_eq!(p.read_sample(&id_a), Err(SampleReadError::TransientFailure));

        // Mount disappears after read => DriveLost
        let mut p = CheckedUnixVolumeProvider::new(ScriptedUnixSyscalls::new(
            vec![probe(&id_a), Err(UnixMountError::Unavailable)],
            vec![Some(4_000)],
        ));
        assert_eq!(p.read_sample(&id_a), Err(SampleReadError::DriveLost));
    }

    #[test]
    fn fdinfo_mount_id_parser_validates_format_and_conflicts() {
        let text = "pos:\t0\nflags:\t02100000\nmnt_id:\t42\nino:\t128\n";
        assert_eq!(parse_fdinfo_mount_id(text), Some(42));
        assert_eq!(parse_fdinfo_mount_id("mnt_id: 99\n"), Some(99));
        assert_eq!(
            parse_fdinfo_mount_id("mnt_id:\t12\nmnt_id:\t12\n"),
            Some(12)
        );
        assert_eq!(parse_fdinfo_mount_id("mnt_id:\t12\nmnt_id:\t13\n"), None);
        assert_eq!(parse_fdinfo_mount_id("pos:\t0\n"), None);
        assert_eq!(parse_fdinfo_mount_id("mnt_id:\tabc\n"), None);
    }

    #[test]
    fn linux_statx_and_fallback_require_matching_dev_ino_and_mount_id() {
        let ok_sample = |dev_major, dev_minor, ino, mount_id| LinuxStatxSample {
            dev_major,
            dev_minor,
            ino,
            file_type: UnixFileType::Directory,
            nlink: Some(2),
            blocks: Some(8),
            mount_id,
            has_type: true,
            has_ino: true,
        };

        // Normal path: full match succeeds.
        match evaluate_linux_statx_probe(
            LinuxStatxCall::Ok(ok_sample(8, 1, 100, Some(50))),
            LinuxStatxCall::Ok(ok_sample(8, 1, 100, Some(50))),
        ) {
            LinuxStatxDecision::Verified(vol, snap) => {
                assert_eq!(vol, linux_volume_id(8, 1, 50).unwrap());
                assert_eq!(snap.ino, 100);
                assert_eq!(snap.mount_id, Some(50));
            }
            other => panic!("expected Verified, got {other:?}"),
        }

        // Normal path: inode mismatch must reject even when device and mount_id match.
        assert_eq!(
            evaluate_linux_statx_probe(
                LinuxStatxCall::Ok(ok_sample(8, 1, 101, Some(50))),
                LinuxStatxCall::Ok(ok_sample(8, 1, 100, Some(50))),
            ),
            LinuxStatxDecision::Reject(UnixMountError::Unavailable)
        );

        // Normal path: swapped same-device bind mount (mount_id differs) rejects.
        assert_eq!(
            evaluate_linux_statx_probe(
                LinuxStatxCall::Ok(ok_sample(8, 1, 100, Some(51))),
                LinuxStatxCall::Ok(ok_sample(8, 1, 100, Some(50))),
            ),
            LinuxStatxDecision::Reject(UnixMountError::Unavailable)
        );

        // Normal path: missing inode bit on path probe rejects without fallback.
        let mut missing_ino = ok_sample(8, 1, 100, Some(50));
        missing_ino.has_ino = false;
        assert_eq!(
            evaluate_linux_statx_probe(
                LinuxStatxCall::Ok(missing_ino),
                LinuxStatxCall::Ok(ok_sample(8, 1, 100, Some(50))),
            ),
            LinuxStatxDecision::Reject(UnixMountError::Unavailable)
        );

        // Asymmetric STATX_MNT_ID rejects instead of falling back.
        assert_eq!(
            evaluate_linux_statx_probe(
                LinuxStatxCall::Ok(ok_sample(8, 1, 100, Some(50))),
                LinuxStatxCall::Ok(ok_sample(8, 1, 100, None)),
            ),
            LinuxStatxDecision::Reject(UnixMountError::Unavailable)
        );

        // Arbitrary statx failure must NEVER trigger fallback.
        assert_eq!(
            evaluate_linux_statx_probe(
                LinuxStatxCall::Failed,
                LinuxStatxCall::Ok(ok_sample(8, 1, 100, None)),
            ),
            LinuxStatxDecision::Reject(UnixMountError::Unavailable)
        );
        assert_eq!(
            evaluate_linux_statx_probe(
                LinuxStatxCall::Ok(ok_sample(8, 1, 100, None)),
                LinuxStatxCall::Failed,
            ),
            LinuxStatxDecision::Reject(UnixMountError::Unavailable)
        );
        assert_eq!(
            evaluate_linux_statx_probe(LinuxStatxCall::UnsupportedSyscall, LinuxStatxCall::Failed,),
            LinuxStatxDecision::Reject(UnixMountError::Unavailable)
        );

        // Supported missing-feature conditions trigger fallback.
        assert_eq!(
            evaluate_linux_statx_probe(
                LinuxStatxCall::Ok(ok_sample(8, 1, 100, None)),
                LinuxStatxCall::Ok(ok_sample(8, 1, 100, None)),
            ),
            LinuxStatxDecision::NeedsMountInfoFallback
        );
        assert_eq!(
            evaluate_linux_statx_probe(
                LinuxStatxCall::UnsupportedSyscall,
                LinuxStatxCall::UnsupportedSyscall,
            ),
            LinuxStatxDecision::NeedsMountInfoFallback
        );

        // Fallback verification tests.
        let entry = MountInfoEntry {
            mount_id: 50,
            dev_major: 8,
            dev_minor: 1,
            mount_point: "/mnt/data".to_string(),
            fstype: "ext4".to_string(),
        };
        let stat = |dev_major, dev_minor, ino, file_type| LinuxFallbackStat {
            dev_major,
            dev_minor,
            ino,
            file_type,
            nlink: Some(2),
            blocks: Some(8),
        };

        // Valid match succeeds and preserves encoded device, inode, and mount_id.
        let (vol, snap) = verify_linux_fallback_identity(
            Some(stat(8, 1, 100, UnixFileType::Directory)),
            Some(stat(8, 1, 100, UnixFileType::Directory)),
            Some(50),
            Some(&entry),
        )
        .unwrap();
        assert_eq!(vol, linux_volume_id(8, 1, 50).unwrap());
        assert_eq!(snap.dev, encode_linux_dev(8, 1));
        assert_eq!(snap.ino, 100);
        assert_eq!(snap.mount_id, Some(50));

        // Stale path (different inode) rejected.
        assert_eq!(
            verify_linux_fallback_identity(
                Some(stat(8, 1, 100, UnixFileType::Directory)),
                Some(stat(8, 1, 101, UnixFileType::Directory)),
                Some(50),
                Some(&entry),
            ),
            Err(UnixMountError::Unavailable)
        );

        // Swapped same-device bind mount (mountinfo mount_id != fdinfo mount_id) rejected.
        assert_eq!(
            verify_linux_fallback_identity(
                Some(stat(8, 1, 100, UnixFileType::Directory)),
                Some(stat(8, 1, 100, UnixFileType::Directory)),
                Some(49),
                Some(&entry),
            ),
            Err(UnixMountError::Unavailable)
        );

        // Device mismatch rejected.
        assert_eq!(
            verify_linux_fallback_identity(
                Some(stat(8, 2, 100, UnixFileType::Directory)),
                Some(stat(8, 1, 100, UnixFileType::Directory)),
                Some(50),
                Some(&entry),
            ),
            Err(UnixMountError::Unavailable)
        );

        // Missing evidence (missing fdinfo mnt_id, missing lstat, missing mountinfo) rejected.
        assert_eq!(
            verify_linux_fallback_identity(
                Some(stat(8, 1, 100, UnixFileType::Directory)),
                Some(stat(8, 1, 100, UnixFileType::Directory)),
                None,
                Some(&entry),
            ),
            Err(UnixMountError::Unavailable)
        );
        assert_eq!(
            verify_linux_fallback_identity(
                Some(stat(8, 1, 100, UnixFileType::Directory)),
                None,
                Some(50),
                Some(&entry),
            ),
            Err(UnixMountError::Unavailable)
        );
        assert_eq!(
            verify_linux_fallback_identity(
                Some(stat(8, 1, 100, UnixFileType::Directory)),
                Some(stat(8, 1, 100, UnixFileType::Directory)),
                Some(50),
                None,
            ),
            Err(UnixMountError::Unavailable)
        );

        // Symlink path rejected.
        assert_eq!(
            verify_linux_fallback_identity(
                Some(stat(8, 1, 100, UnixFileType::Directory)),
                Some(stat(8, 1, 100, UnixFileType::Symlink)),
                Some(50),
                Some(&entry),
            ),
            Err(UnixMountError::Unavailable)
        );

        // Unsupported filesystem rejected.
        let tmpfs_entry = MountInfoEntry {
            fstype: "tmpfs".to_string(),
            ..entry
        };
        assert_eq!(
            verify_linux_fallback_identity(
                Some(stat(8, 1, 100, UnixFileType::Directory)),
                Some(stat(8, 1, 100, UnixFileType::Directory)),
                Some(50),
                Some(&tmpfs_entry),
            ),
            Err(UnixMountError::UnsupportedFilesystem)
        );
    }
}
