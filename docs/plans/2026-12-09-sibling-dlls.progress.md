# Ledger: plan docs/plans/2026-12-09-sibling-dlls.md
Issue: #5
Ruling: steps run one at a time on this worktree (they share tests/common and the loader crate, so no parallel worktrees) — the plan allows parallel steps only without shared files — a little slower.
Plan approved by the owner on 2026-12-09 after the spec; plan status line updated in the same commit as this ledger.
Step 1: complete (check: ledger lines below). Source: Microsoft Learn pages "DllMain callback function", "Dynamic-Link Library Entry-Point Function", PE format (.tls), read by the web-fetch agent.
Step 1 Q1: stated. lpvReserved at process attach is non-NULL for a DLL that a program imports and NULL for LoadLibrary; at process detach it is non-NULL when the process is terminating and NULL for FreeLibrary or a failed load. TLS callbacks get (handle, reason, reserved) with reserved "set to zero"; the page does not say what the handle holds.
Step 1 Q2: not stated (TLS callbacks against DllMain, at attach and detach and for threads); step 4 probes it.
Step 1 Q3: not stated (order across DLLs and the program for thread events and for process detach); step 4 probes it.
Step 1 Q5: not stated (dependencies initialised first); the plan keeps dependency order, step 4 probes it.
Step 1 Q6: not stated (TLS callback before DllMain); step 4 probes it.
Step 1 Q4: stated for LoadLibrary: a DLL whose attach returns FALSE gets DLL_PROCESS_DETACH (reserved NULL) and is unloaded; for a static load Windows ends the process. Not stated: whether the DLLs that already attached get a detach.
Ruling: on a failed DLL start, retax calls the end routines of the DLLs that already started (reverse order, non-null reserved) and does NOT call the failing DLL's — the plan's default, against the documented LoadLibrary behaviour — the documentation also says a static-load failure ends the process, so retax's behaviour is its own; a detach on a DLL whose start failed half way could fault on state it never built — a DLL that holds resources leaks them in a child that is about to exit. ADR 0004 records it.
Step 2: complete (commits abbf65b..488f147, check: cargo test -p retax-loader --test helper_load -> pass, re-run by the orchestrator; whole gate reported pass by the implementer). Two helpers in one process have different slots and keep their own data on the loading thread and on a later thread. Review skipped — a test only, no loader logic. Note: the implementer signed the commit as Haiku 5.5, which wrote it.
Plan check requested by the owner (via the session that started this one): Opus reviewer dispatched after step 1; steps 3 onward are held until it reports.
