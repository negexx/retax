# Ledger: plan docs/plans/2026-12-09-graphics-first-draw.md
Issue: #7
Plan approved by the owner on 2026-12-09, after reading the game's device setup ("Yes, read then build").
Ruling: the implementer is Haiku, and Sonnet at effort high only for a step that changes unsafe code or after Haiku fails a step's check once; review fixes always go to Haiku. — The owner's rule, newer than the spec's risk line "a step Haiku fails twice moves to Sonnet". — If wrong: unsafe code is written by a different model than the spec says.
Ruling: the spec's source table now says disassembly may not enter the repository, not that it is no source. — That is what the owner agreed to. — If wrong: the observed list has to be dropped and the plan's assumptions restored.
Step 1: complete (commits 80859e7..e17834b, check: cargo test -p retax-gpu, clippy, fmt -> pass; review: no findings)
Step 2: implementer sonnet — unsafe code
