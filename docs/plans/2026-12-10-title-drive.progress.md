# Ledger: plan docs/plans/2026-12-10-title-drive.md
Issue: #18

Branch: `claude/slice9-game-drive`, in a linked worktree. Slice 8 is merged, so the branch holds `origin/main`.
Step 1: implementer sonnet — unsafe code
Ruling: the `G:` prefix also covers `\\.\` and `\??\`, and either separator, not only `\\?\` — a write through those spellings would reach a real `G:` drive — a path of those forms that a title meant for the device now reads the program's folder.
Ruling: device names other than `NUL` are not refused (review of step 1 asked for it) — probed on Windows build 26300: they are ordinary files in the folder, and only `NUL` is a device, which the rule refuses — on a Windows where more names are devices, `GetFullPathNameW` turns them into `\\.\` forms, which the rule refuses too.
Minor, left: the test of the six-unit bound cannot see an over-read; `G:a` follows the current folder of a real `G:` drive.
ctx7, step 1: `GetFullPathNameW` looked up; no signature found, so it was read in the `windows-sys` 0.101.0 source.
Step 1: complete (commits 92c8186..b090331, check: cargo test -p retax-files -> pass)
Step 2: implementer sonnet at effort high — unsafe code
Ruling: an answered `CreateFileW` on `G:` also asks for `FILE_READ_DATA` — without it `ReOpenFile` turned a handle with no data right into a writing one — an open for metadata only now fails if the file cannot be opened for reading.
Ruling: `ReOpenFile` gets no stand-in — no run needs it, and a stand-in would need the handles tracked — a program that used it could change a title file's attributes, times or permissions (spec, Risks).
Minor, left from the review of step 2: the narrow tests use ASCII only; the restore of the last error is not observable; a failed refusal test leaks its handle.
ctx7, step 2: `ReOpenFile` looked up; no signatures for `MultiByteToWideChar` or `AreFileApisANSI`, read in the `windows-sys` 0.101.0 source.
Step 2: complete (commits 71f0203..8839d46, check: cargo test -p retax-files -> pass)
Step 3: implementer sonnet at effort high — unsafe code
ctx7, step 3: `MoveFileExW` looked up; the other four signatures read in the `windows-sys` 0.101.0 source. Red before the code: the five names were unresolved.
Minor, left from the review of step 3: the security argument of `CreateDirectoryW` is not observed; no off-drive delayed move is compared; the writers are not tested before `install`; the crate header does not mention refusals.
Ruling: the check of a path and the Windows call read the caller's buffer twice — no copy, as the plan says — a program that changed the path from another thread could reach a real `G:` drive, never the folder.
Step 3: complete (commits 14241aa, check: cargo test -p retax-files -> pass)
Step 4: implementer sonnet at effort high — unsafe code
ctx7, step 4: the modes of `_wfopen` looked up and checked in the ucrt source of SDK 10.0.26100.0. The other C runtime signatures (`_wfsopen`, `_get_osfhandle` and so on) were not looked up. Red before the code: 12 of 12 tests failed on stubs.
Step 4 also changed `src/kernel.rs` (shared path helpers).
Minor, left from the review of step 4: a refusal by a C runtime stand-in sets `errno` only; narrow names are tested in ASCII only (added in the fix pass).
Step 4: complete (commits d13bdcb, check: cargo test -p retax-files -> pass)
Step 5: implementer default (Haiku).
Major, review of step 5: the table test compared the table with its own source — fixed (787c331), checked by swapping two rows.
Step 5: complete (commits 77cb932..787c331, check: cargo test --workspace -> pass)
Step 6: implementer sonnet at effort high — unsafe code
ctx7, step 6: `ReadFile` and `FindNextFileW` not fetched; signatures checked in the `windows-sys` 0.101.0 source.
Minor, left from the review of step 6: the `kernel32.dll` rows are not run end to end; `disk_space_reads` cannot fail on a PC with its own `G:`; `rD` and delete on close are not in the program (added in the fix pass).
Step 6: complete (commits 34428d3, check: cargo test -p retax --test title_drive -> pass)
Step 7: complete (commits 410265b, check: the four commands of the project table -> pass)
Branch review (gpt-6.2-sol): 1 blocker, 1 major, 2 minors. The blocker was confirmed on a scratch file.
Ruling, by the owner: `ReOpenFile` gets a stand-in after all, which replaces the ruling of step 2 — two reopens turned a `G:` read handle into a writing one — a write reopen of a title file opened by its real path is now refused too.
Fixes: 05e6f67 (major and minors) and d2ec5a3 (blocker), check: cargo test --workspace -> pass. Not testable on code page 1252: a failed narrow conversion.
ctx7, fixes: `GetFinalPathNameByHandleW` looked up; `CompareStringOrdinal` not found, read in the `windows-sys` 0.101.0 source.
Review of the fixes: 1 blocker, 2 majors, 6 minors.
Ruling: the blocker (the `ReOpenFile` check goes by name, so it is passed by first moving, linking or renaming files by their real paths) is documented, not fixed — such a program can already write those files directly — a program that did this by accident could write one title file.
Ruling: a disk file whose name cannot be read stays refused for a writing reopen — failing open could write the folder — such a reopen of a file outside the folder would be refused too; the spec now says so. The major about missing tests belongs to the blocker.
Minor, left: no test of a write reopen of a pipe; a failed `CompareStringOrdinal` would count as outside; a folder that is a drive root and a failed folder open are not tested; the non-ASCII narrow tests need an ANSI code page with that letter; a `G:` read follows a junction in the folder.
