# Performance acceptance

The plan requires five paired native/projected Cyberpunk launch-to-main-menu
measurements under the same shader/cache conditions, at most 10% median
regression, and at most 15% throughput loss in large sequential and lookup-heavy
fixture workloads. Passing a build, seeing a game window, or successfully
deploying REDmod does not satisfy these gates.

Run the disposable warm-cache filesystem fixture with:

```sh
cargo run --locked --release -p lgmfs --example performance
```

It measures five alternating-order pairs over identical backing inodes with
same-depth paths, a 256 MiB file (four reads per sample), and 2,048 files (64
metadata passes per sample). It warms both views, verifies byte counts, reports
raw timings and median throughput loss, and fails above budget. It never mounts
a game directory, drops machine-wide caches, or requires root. Do not run it
while compiling or launching games. This is warm-cache evidence, not a claim
about cold-cache or save-load performance.

The first diagnostic run exposed discarded page cache on every read-only open.
The worker now retains kernel pages only for frozen, non-writable lower-layer
files. Settings and other mutable paths retain ordinary invalidation. Live
copy-on-write, rename, mmap and executable tests must pass after that change.

## 2026-10-14 checkpoint

The final no-build/no-game fixture run measured **15.63% lookup throughput loss**
and **-5.12% sequential throughput loss** (a sequential speedup). Lookup exceeds
the 15% budget by 0.63 percentage points, so the gate is **not passed**. Earlier
diagnostic runs varied from roughly 15–19% after correcting repeated page-cache
invalidation; the borderline result must not be rounded down or silently waived.
Raw five-pair timings are retained in `performance-fixture-2026-10-14.json`.

Real-game calibration launches confirmed startup; the last projected session
reported all seven detected frameworks initialized and normal unmount. It also
identified shader-cache staging and diagnostic text writes at the game root,
not only `bin/x64`. Gameplay policy 5 captures those narrowly named disposable
files at either location; live fixtures verify the original tree stays unchanged.
Those rule corrections have not been retested in a real game in this checkpoint.

Repeated launches were stopped after the user confirmed the game starts normally,
before five paired menu measurements were recorded. Startup confirmation is
not a timing result. **The five-pair launch benchmark remains incomplete.**
No save was loaded, no enabled mods were changed, and no full real-game baseline
rescan was requested for this work. M2 performance acceptance remains blocked;
broader product progression requires optimization/redesign or an explicitly
documented budget decision, not just successful packaging.

A local benchmark recorder exists at `scripts/benchmark-launch.mjs`, requiring
explicit `--warmup native`, `--warmup projected`, then `--run-five-pairs` opt-ins.
It is calibrated for this 3440×1440 Hyprland desktop, requires visually confirmed
intro/title/main-menu templates, alternates launch order, saves polling intervals
and checks the conservative median bound. It never clicks menu items or loads
a save; timeout leaves the game open for inspection rather than force-killing it.
The complete ten-launch automation is **not yet validated**. Do not run it by
default, in CI, or without a fresh decision to perform game benchmarks.
