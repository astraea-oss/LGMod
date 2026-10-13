# M0a evidence ledger

Status values are `not run`, `pass`, `fail`, and `blocked`. A pass requires a
dated evidence note with commands, environment, and retained logs/artifacts.

Local gate rerun: `./scripts/m0a-check` passed under the project owner's user
session on 2026-09-07, including both live FUSE tests. Steam discovery then
found no configured Cyberpunk 2077 App ID `1091500` or app manifest at that
time, so the real-game column was not inferred from fixtures.

Real-game preflight on 2026-09-07 subsequently found App ID `1091500`, build
`20383525`, `StateFlags=4`, GE-Proton11-6, no update staging, and no running
game process. A 61-entry content-hashed baseline of the 84 GiB `archive/pc`
root was captured with identity
`c86053521c7b8041ad426a0af04e94d0a42235992c06114a0602022236b295f0`.
No real-game mount or launch has occurred yet.

| Requirement | Fixture | Real CP77 | Evidence |
|---|---:|---:|---|
| Non-empty direct overmount and hidden-base reads | pass | not run | 2026-09-06: gated Rust test, local fuse3 3.18.2 |
| Replacement, addition, whiteout, and missing directories | pass | not run | 2026-09-06: resolver unit + live overmount test |
| Copy-on-write and unchanged underlying tree | pass | not run | 2026-09-06: captured new file; deleted projected replacement; original returned after unmount |
| Executable and mmap behavior | pass | not run | 2026-09-06: executed projected fixture script and mmap-read replacement |
| Worker/daemon death and disconnected-mount recovery | pass | not run | 2026-09-06: separate worker killed; mount absence/disconnection reconciled; baseline clean |
| Steam Runtime/Pressure Vessel mount visibility | n/a | not run | |
| Archive/REDmod/CET/RED4ext/TweakXL/ArchiveXL loading | n/a | not run | |
| REDmod output capture | not run | not run | |
| Launch token through running Steam/intermediate launcher | pass | not run | 2026-09-06: shell submission exited while tagged child remained tracked; Steam portion not run |
| Delayed/failed launch and supervisor re-adoption | pass | not run | 2026-09-06: timeout persisted ambiguous state; fresh monitor adopted active tagged fixture process |
| Overlapping-root exclusion | pass | not run | 2026-09-06: identical, symlink-alias, and ancestor/descendant reservation tests |
| External-update recovery during setup/play | not run | not run | |
| Five-pair launch/load benchmark within budget | n/a | not run | |
| Sequential and lookup-heavy throughput within budget | not run | not run | |
