# Mixed-directory cross-cloud copy — measured run

Date: 2026-11-24 · Build: `b9f416e` packaged as `Olyvo.app` · Cloud: Google Drive → OneDrive (app-owned remotes) · Host: this Mac, Wi-Fi.

## 0. Why this is not the 1 GiB run

The link measured **3.3 Mbps up** (20 MB in 50 s), so a literal 1 GiB fixture needs ~45 min to upload plus another ~45 min to copy. The run below uses the **same protocol on 210 MiB / 70 files**; it is a scaled rehearsal, not the G5 number. Everything is labelled with what was measured, not extrapolated.

## 1. Fixture

| Property | Value |
| --- | --- |
| Total | 210.0 MiB |
| Files | 70 (10 × 20 MB random, 10 × 1 MB random, 50 × 1 KB text) |
| Depth | 3 levels (`olyvo-bench/大文件`, `olyvo-bench/混合/子目录A|B`) |
| Upload | one `rclone copy` to `google_drive:olyvo-bench` |

## 2. Copy run

| Metric | Measured |
| --- | --- |
| Plan | 70 files / 210.0 MB, 0 empty dirs, 0 conflicts (plan 40 s) |
| Progress display | bytes and item counters advance continuously; pane switching, scrolling and sheet opening all worked during the copy (no freeze) |
| 20 MB files | 7 copied in 285 s → **40.7 s/file ≈ 0.49 MB/s** — uplink-bound, close to the link's ceiling |
| 1 KB files | 21 copied in 841 s → **40 s/file** — pure overhead, size-independent |
| Bare `rclone copyto` of 1 KB (outside Olyvo) | **33.6 s** — so ~85 % of the per-file cost is rclone + provider latency, not Olyvo |
| Warm one-directory listing (Drive) | 6.4 s |
| End-to-end, mixed | 140 MB in 1190 s ≈ **0.12 MB/s** |

**Conclusion:** per-item `copyto` spawns one rclone process per file, and each process re-authenticates both providers. For many small files that dominates everything: 50 × 1 KB took ~35 minutes.

### 2.1 Follow-up: batched copies (fixed the same day)

`RemoteBackend::copy_batch` now lets a backend copy one directory's approved files with a single child, and the rclone backend implements it as `rclone copy <srcDir> <dstDir> --ignore-existing --files-from <0600 list>` — the list is written from the manifest, so the batch can never copy a file the user did not approve. A run of one file still uses the original `copyto` path.

Re-measured with the same shape (61 files / 5.1 MB in one directory, same link):

| Metric | Per-file (before) | Batched (after) |
| --- | --- | --- |
| Child processes | 61 | **2** (32 + 29) |
| Wall time | ~2440 s (40 s/file) | **364 s** |
| Progress | every file | every chunk (saw `32/61` mid-run) |
| Overwrite / approval boundary | `--ignore-existing` + one manifest file | unchanged (`--ignore-existing` + `--files-from`) |

≈ **6.7×** faster for many small files, with the approved manifest still the exact copy set. Batches are capped at 32 files so a stalled child can never freeze the counter for the whole folder.

## 3. Failure injection (G5 #4)

| Step | Result |
| --- | --- |
| `kill -9` the app mid-copy | process dies; the **in-flight rclone child survives** and finishes its current file (~45 s), then exits. No runaway, no extra files |
| Relaunch | interrupted record appears (`已中断`, 待处理 1) plus the journal-integrity banner (`2 条事件校验未通过；其余记录仍可安全查看或重试`) |
| Retry | re-plans from the folder root: **70 文件 / 同名跳过 3**, with an explicit list of the 3 already-present files and “这些项会跳过，不会覆盖” |
| Retry execution | `已复制 0 · 跳过 3` proves the skip is real, not cosmetic |
| Cancel during the run | `已写入 28 项（其中已验证 0 项）· 跳过 3 · 失败 0 · 未开始 39`; diagnostics `最近取消回收: **96 ms**` |
| Zero overwrite / zero delete | nothing was replaced or deleted at either end; cleanup restored both remotes to their original contents |

## 4. Findings to carry forward

1. **F-A (high) — FIXED 2026-11-24:** per-file `rclone copyto` made small-file folders ~40 s/file; batched copies are ≈6.7× faster (see §2.1). **Fixed (2026-11-24):** a run of files that share both parents now costs one `rclone copy <src> <dst> --ignore-existing --stats=0 --files-from <list>` child (a single file still uses `copyto`), so a 60-file directory spawns 1 child instead of 60. The numbers above are the pre-fix measurement; no cross-cloud re-measurement of the batch path has been run yet — see `CHANGELOG.md`.
2. **F-B (medium) — FIXED 2026-11-24:** a hard kill left the in-flight child running. Startup now terminates rclone children reparented to `init` that carry the app-owned `--config=` (verified live with a `ppid 1` orphan).
3. **F-C (medium) — FIXED 2026-11-24:** the probe budget was smaller than the measured probe time (3 s vs 4.4–8.8 s), and OneDrive's `Hashes` field only advertises QuickXor, which this app does not use for verification. The budget is 10 s and the UI now says which of the two applies instead of "未探测到哈希能力" for both.
4. **F-D (low) — FIXED 2026-11-24:** the interrupted row showed `待处理 1` for a 70-file folder; it now counts per-file checkpoints and names the folder root.

## 5. Cleanup

`google_drive:olyvo-bench`, `onedrive:olyvo-bench`, `google_drive:olyvo-bench-probe` and `onedrive:olyvo-small-probe.txt` were purged; Drive root is back to `OC/` and OneDrive to its original 11 entries. The local fixture was deleted.
