use crate::model::VolumeId;
use crate::record::{SampleReadError, VolumeError, VolumeProvider, VolumeReading};

/// Low-level volume probe primitives used by `CheckedVolumeProvider`.
///
/// The Windows adapter implements this trait over Win32 FFI; tests on every OS
/// implement it with scripted fakes.
pub(super) trait VolumeSyscalls {
    type VolumeHandle;

    fn drive_is_fixed(&mut self) -> bool;
    fn volume_name(&mut self) -> Option<(VolumeId, Self::VolumeHandle)>;
    fn free_bytes_for_caller(&mut self, handle: &Self::VolumeHandle) -> Option<u64>;
}

/// Portable volume identity and failure classification logic shared across tests and Windows.
pub(super) struct CheckedVolumeProvider<S> {
    syscalls: S,
}

impl<S: VolumeSyscalls> CheckedVolumeProvider<S> {
    pub(super) fn new(syscalls: S) -> Self {
        Self { syscalls }
    }

    fn recheck_identity(&mut self, expected_id: &VolumeId) -> Result<(), SampleReadError> {
        if !self.syscalls.drive_is_fixed() {
            return Err(SampleReadError::DriveLost);
        }
        let Some((id_after, _)) = self.syscalls.volume_name() else {
            return Err(SampleReadError::DriveLost);
        };
        if id_after != *expected_id {
            return Err(SampleReadError::IdentityChanged);
        }
        Ok(())
    }
}

impl<S: VolumeSyscalls> VolumeProvider for CheckedVolumeProvider<S> {
    fn read_baseline(&mut self) -> Result<VolumeReading, VolumeError> {
        if !self.syscalls.drive_is_fixed() {
            return Err(VolumeError::NotFixedDrive);
        }
        let Some((id_before, handle)) = self.syscalls.volume_name() else {
            return Err(VolumeError::BaselineUnavailable);
        };
        let Some(available_bytes) = self.syscalls.free_bytes_for_caller(&handle) else {
            return Err(VolumeError::BaselineUnavailable);
        };
        if !self.syscalls.drive_is_fixed() {
            return Err(VolumeError::BaselineUnavailable);
        }
        let Some((id_after, _)) = self.syscalls.volume_name() else {
            return Err(VolumeError::BaselineUnavailable);
        };
        if id_after != id_before {
            return Err(VolumeError::BaselineUnavailable);
        }
        Ok(VolumeReading {
            volume_id: id_before,
            available_bytes,
        })
    }

    fn read_sample(&mut self, expected_id: &VolumeId) -> Result<u64, SampleReadError> {
        if !self.syscalls.drive_is_fixed() {
            return Err(SampleReadError::DriveLost);
        }
        let Some((id_before, handle)) = self.syscalls.volume_name() else {
            return Err(SampleReadError::DriveLost);
        };
        if id_before != *expected_id {
            return Err(SampleReadError::IdentityChanged);
        }

        // Query by the resolved volume handle to avoid drive-letter swap TOCTOU,
        // then confirm the mount point still resolves to the same fixed volume.
        match self.syscalls.free_bytes_for_caller(&handle) {
            Some(available_bytes) => {
                self.recheck_identity(expected_id)?;
                Ok(available_bytes)
            }
            None => {
                self.recheck_identity(expected_id)?;
                Err(SampleReadError::TransientFailure)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use super::*;

    const GUID_A: &str = r"\\?\Volume{00000000-0000-0000-0000-00000000000a}\";
    const GUID_B: &str = r"\\?\Volume{00000000-0000-0000-0000-00000000000b}\";

    struct ScriptedSyscalls {
        fixed_results: VecDeque<bool>,
        name_results: VecDeque<Option<&'static str>>,
        bytes_results: VecDeque<Option<u64>>,
        queried_handles: Vec<String>,
    }

    impl ScriptedSyscalls {
        fn new(fixed: &[bool], names: &[Option<&'static str>], bytes: &[Option<u64>]) -> Self {
            Self {
                fixed_results: fixed.iter().copied().collect(),
                name_results: names.iter().copied().collect(),
                bytes_results: bytes.iter().copied().collect(),
                queried_handles: Vec::new(),
            }
        }

        fn assert_drained(&self) {
            assert!(self.fixed_results.is_empty(), "unconsumed fixed results");
            assert!(self.name_results.is_empty(), "unconsumed name results");
            assert!(self.bytes_results.is_empty(), "unconsumed bytes results");
        }
    }

    impl VolumeSyscalls for ScriptedSyscalls {
        type VolumeHandle = String;

        fn drive_is_fixed(&mut self) -> bool {
            self.fixed_results
                .pop_front()
                .expect("unexpected drive_is_fixed call")
        }

        fn volume_name(&mut self) -> Option<(VolumeId, Self::VolumeHandle)> {
            let raw = self
                .name_results
                .pop_front()
                .expect("unexpected volume_name call")?;
            let id = VolumeId::new(raw)?;
            Some((id, raw.to_string()))
        }

        fn free_bytes_for_caller(&mut self, handle: &Self::VolumeHandle) -> Option<u64> {
            self.queried_handles.push(handle.clone());
            self.bytes_results
                .pop_front()
                .expect("unexpected free_bytes_for_caller call")
        }
    }

    struct SampleCase {
        label: &'static str,
        fixed: &'static [bool],
        names: &'static [Option<&'static str>],
        bytes: &'static [Option<u64>],
        expected: Result<u64, SampleReadError>,
    }

    struct BaselineCase {
        label: &'static str,
        fixed: &'static [bool],
        names: &'static [Option<&'static str>],
        bytes: &'static [Option<u64>],
        expected: Result<VolumeReading, VolumeError>,
    }

    #[test]
    fn sample_decision_table_covers_every_branch() {
        let expected_a = VolumeId::new(GUID_A).unwrap();
        let cases = [
            SampleCase {
                label: "fixed -> GUID A -> bytes -> fixed -> GUID A => Ok",
                fixed: &[true, true],
                names: &[Some(GUID_A), Some(GUID_A)],
                bytes: &[Some(12_345)],
                expected: Ok(12_345),
            },
            SampleCase {
                label: "fixed -> GUID B before read => IdentityChanged",
                fixed: &[true],
                names: &[Some(GUID_B)],
                bytes: &[],
                expected: Err(SampleReadError::IdentityChanged),
            },
            SampleCase {
                label: "bytes fail, still fixed and GUID A => TransientFailure",
                fixed: &[true, true],
                names: &[Some(GUID_A), Some(GUID_A)],
                bytes: &[None],
                expected: Err(SampleReadError::TransientFailure),
            },
            SampleCase {
                label: "bytes fail, drive no longer fixed => DriveLost",
                fixed: &[true, false],
                names: &[Some(GUID_A)],
                bytes: &[None],
                expected: Err(SampleReadError::DriveLost),
            },
            SampleCase {
                label: "bytes fail, volume name disappears => DriveLost",
                fixed: &[true, true],
                names: &[Some(GUID_A), None],
                bytes: &[None],
                expected: Err(SampleReadError::DriveLost),
            },
            SampleCase {
                label: "bytes fail, GUID B after => IdentityChanged",
                fixed: &[true, true],
                names: &[Some(GUID_A), Some(GUID_B)],
                bytes: &[None],
                expected: Err(SampleReadError::IdentityChanged),
            },
            SampleCase {
                label: "bytes succeed, GUID B after => IdentityChanged",
                fixed: &[true, true],
                names: &[Some(GUID_A), Some(GUID_B)],
                bytes: &[Some(99)],
                expected: Err(SampleReadError::IdentityChanged),
            },
            SampleCase {
                label: "bytes succeed, drive no longer fixed after => DriveLost",
                fixed: &[true, false],
                names: &[Some(GUID_A)],
                bytes: &[Some(99)],
                expected: Err(SampleReadError::DriveLost),
            },
            SampleCase {
                label: "bytes succeed, volume name disappears after => DriveLost",
                fixed: &[true, true],
                names: &[Some(GUID_A), None],
                bytes: &[Some(99)],
                expected: Err(SampleReadError::DriveLost),
            },
            SampleCase {
                label: "drive not fixed before read => DriveLost",
                fixed: &[false],
                names: &[],
                bytes: &[],
                expected: Err(SampleReadError::DriveLost),
            },
            SampleCase {
                label: "volume name missing before read => DriveLost",
                fixed: &[true],
                names: &[None],
                bytes: &[],
                expected: Err(SampleReadError::DriveLost),
            },
        ];

        for case in cases {
            let mut provider = CheckedVolumeProvider::new(ScriptedSyscalls::new(
                case.fixed, case.names, case.bytes,
            ));
            let actual = provider.read_sample(&expected_a);
            assert_eq!(actual, case.expected, "{}", case.label);
            if !case.bytes.is_empty() {
                assert_eq!(
                    provider.syscalls.queried_handles,
                    vec![GUID_A.to_string()],
                    "{}: must query using the resolved volume GUID handle",
                    case.label
                );
            }
            provider.syscalls.assert_drained();
        }
    }

    #[test]
    fn baseline_decision_table_covers_every_branch() {
        let id_a = VolumeId::new(GUID_A).unwrap();
        let cases = [
            BaselineCase {
                label: "fixed -> GUID A -> bytes -> fixed -> GUID A => Ok",
                fixed: &[true, true],
                names: &[Some(GUID_A), Some(GUID_A)],
                bytes: &[Some(50_000)],
                expected: Ok(VolumeReading {
                    volume_id: id_a,
                    available_bytes: 50_000,
                }),
            },
            BaselineCase {
                label: "not fixed initially => NotFixedDrive",
                fixed: &[false],
                names: &[],
                bytes: &[],
                expected: Err(VolumeError::NotFixedDrive),
            },
            BaselineCase {
                label: "fixed -> missing volume name => BaselineUnavailable",
                fixed: &[true],
                names: &[None],
                bytes: &[],
                expected: Err(VolumeError::BaselineUnavailable),
            },
            BaselineCase {
                label: "fixed -> GUID A -> bytes fail => BaselineUnavailable",
                fixed: &[true],
                names: &[Some(GUID_A)],
                bytes: &[None],
                expected: Err(VolumeError::BaselineUnavailable),
            },
            BaselineCase {
                label: "fixed -> GUID A -> bytes -> not fixed after => BaselineUnavailable",
                fixed: &[true, false],
                names: &[Some(GUID_A)],
                bytes: &[Some(50_000)],
                expected: Err(VolumeError::BaselineUnavailable),
            },
            BaselineCase {
                label: "fixed -> GUID A -> bytes -> volume name disappears => BaselineUnavailable",
                fixed: &[true, true],
                names: &[Some(GUID_A), None],
                bytes: &[Some(50_000)],
                expected: Err(VolumeError::BaselineUnavailable),
            },
            BaselineCase {
                label: "fixed -> GUID A -> bytes -> GUID B after => BaselineUnavailable",
                fixed: &[true, true],
                names: &[Some(GUID_A), Some(GUID_B)],
                bytes: &[Some(50_000)],
                expected: Err(VolumeError::BaselineUnavailable),
            },
        ];

        for case in cases {
            let mut provider = CheckedVolumeProvider::new(ScriptedSyscalls::new(
                case.fixed, case.names, case.bytes,
            ));
            let actual = provider.read_baseline();
            assert_eq!(actual, case.expected, "{}", case.label);
            provider.syscalls.assert_drained();
        }
    }
}
