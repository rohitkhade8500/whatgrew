# WhatGrew · Session measurements

**Measurement rules for v1** · The first recorder uses the [v1 session format](../contracts/README.md). The existing browser preview remains a simulation. Folder observations and comparison are planned after volume recording.

## Definitions

Use integer bytes internally. Display decimal GB where 1 GB equals 1,000,000,000 bytes. Keep elapsed time monotonic. The fixture clock shows minutes and seconds. UI playback speed has no effect on sample timestamps.

Let A be the initial available bytes for the current user on one volume, L the lowest valid available sample including A, and Z the valid final available sample.

| Display | Calculation | Meaning |
| --- | --- | --- |
| Change at a selected moment | A − current available | Signed difference from the initial observation |
| Peak usage | A − L | Largest **observed** drop, using the earliest timestamp if tied |
| Still used | A − Z | A negative result means space was gained. Display the magnitude with “More free at finish” and keep the signed value in the data. |
| Returned | Z − L | Recovery from the lowest point. It can exceed the peak if free space increased beyond the start. |
| Comparison | Repeat minus original | Compare like measures. Higher minimum free space is beneficial. |

With a valid final sample, peak usage equals returned plus signed final use. Never substitute an intermediate sample for a missing final. Mark incomplete sessions, missing baselines, sleep, pauses, disconnections, and failed samples explicitly. Do not join a line across a gap. If the volume identity changes, end the interval. Report when a shorter spike could have occurred between samples.

## Shared examples

These are fictional sessions. The static [preview examples](../preview/dist/desktop/data.js) store 25 evenly spaced signed changes in GB per run. A repeat uses the same initial free space in each pair. The future engine consumes independent, timestamped free-space samples.

| Task | Start free | Original peak | Time of peak | Finish free | Still used | Returned | Repeat peak | Repeat still used |
| --- | ---: | ---: | --- | ---: | ---: | ---: | ---: | ---: |
| Video export | 40 | 24 | 09:00 | 37 | 3 | 21 | 12.8 | 3 |
| Project build | 26 | 14.2 | 05:00 | 18.8 | 7.2 | 7 | 9.1 | 4.1 |
| Runaway logs | 22 | 18.2 | 05:45 | 4.2 | 17.8 | 0.4 | 0.9 | 0.8 |

At 09:00 in the original export the three sample folders measure +16.8 GB, +4.8 GB and +2.4 GB. At 12:00 they measure 0, +0.3 GB and +2.7 GB. The second run uses 11.2 GB less at its peak and leaves the same final amount. Changing the preview platform only changes the sample drive label and illustrative paths.

### Additional acceptance cases for the native engine

- Free space of 40 → 16 → 16 → 42 GB gives a 24 GB peak at the first 16, 26 GB returned, and −2 GB final use.
- Free space of 40 → missing → 28 → missing GB gives a 12 GB observed peak, incomplete coverage and unknown final use and recovery.
- An unreadable directory has unknown change. An overlapping parent and child must never be summed twice. A move within a drive may change two directories without changing free space.

## Collection and privacy

Start only on an explicit action. Store a local volume identity, available-byte samples, relative time, observation status, and separate watched-folder observations. Each folder measurement needs its own time, baseline and coverage. Respect cancellation and bound work. A provisional one-second active volume sampling interval needs profiling. Stop on exit. Keep real files untouched.

The fixture folders balance exactly for illustration. Real volume and folder measurements can diverge. Preserve unexplained changes. Never infer which process caused the change, what can be deleted, or which bytes are recoverable. Warn on differences in scope, volume, metric or coverage before comparing. Each run's peak may occur at a different time.

### Folder measurement limits (v2)

- Sizes are logical file sizes, not allocated clusters.
- Hard links (for example, `pnpm` stores) may be counted more than once.
- Folder scans take time, so folder numbers describe the scan interval (`started_ms` through `finished_ms`), not one instant.
- Cloud-only or offline placeholder files are counted in `cloud_only_files` and excluded from both `files` and logical `bytes` (`files` counts measured local files only). Unreadable directories mark the observation incomplete (`bytes: null`), and replay rejects `complete: true` when `unreadable_dirs > 0`.
- The scanner never reads file contents or writes; it opens metadata-only handles to get current sizes so NTFS does not report stale directory-entry sizes for actively growing files.

### Folder measurement rules and limits (v3)

New Windows recordings with watched folders emit [session format v3](../contracts/README.md#session-format-v3) (`folder_metric: "allocated_unique"`). Existing v2 recordings keep their logical-size semantics and are never migrated or treated as allocated sizes.

- Each folder row reports Windows-reported file allocation (`FileStandardInfo.AllocationSize`), counting each local file identity (volume serial + 128-bit file ID from `FileIdInfo`) once inside that folder.
- When multiple watched folders share hard links, those links may contribute to each affected folder row, while `watched_allocated_bytes` counts each identity once across all watched roots in that batch.
- `watched_final_change_bytes` is `watched_allocated_bytes[last] - watched_allocated_bytes[0]`. In v3, `unexplained_final_bytes` is `net_bytes - watched_final_change_bytes`.
- Allocation is an estimate of storage assigned to observed files at scan time. Sparse files, compressed files, filesystem metadata, hard links reaching outside watched roots, and scan interval timing can all cause differences from whole-volume free-space changes.
- On Linux and macOS (M7), v3 uses checked `st_blocks * 512` deduplicated by `(device, inode)` per batch. Filesystem quotas, snapshots, APFS shared container capacity, copy-on-write clones, compression, and sparse files can all cause legitimate differences from whole-volume free-space changes.
- Path-based directory revalidation (Windows) narrows but cannot completely eliminate TOCTOU races between metadata checks and opening directories for enumeration. Unix traversal uses descriptor-based `openat` / `fstatat` / `fdopendir` with `O_NOFOLLOW` and `AT_SYMLINK_NOFOLLOW`, closes sibling descriptors to stay within a bounded descriptor budget (re-resolving queued relative paths component-by-component with `O_NOFOLLOW`, which still leaves a small path-race window between metadata checks and reopen), fails closed if Linux `statx` omits `STATX_MNT_ID`, `STATX_BLOCKS`, or `STATX_NLINK`, and avoids opening files, FIFOs, sockets, or devices.
- Supported local filesystems are Windows local fixed volumes (`DRIVE_FIXED`), Linux `ext2`/`ext3`/`ext4`/`xfs`/`btrfs`/`f2fs`/`zfs`/`bcachefs`, and macOS local `apfs`/`hfs` (`MNT_LOCAL`). Network, virtual/pseudo, and FUSE mounts are rejected conservatively.
- WhatGrew never identifies which process wrote a file or which bytes are guaranteed recoverable.
- Folder base names saved in v2/v3 session files may themselves contain personal information (such as a user name); review session files before sharing.

Shared reports use fixed categories, relative times, sizes and coverage. Omit raw paths, filenames, usernames, command lines, custom names, notes, volume identifiers and file contents. Require a preview and an explicit local copy or export action. Do not transmit reports automatically.
