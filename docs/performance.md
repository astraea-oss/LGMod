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
same-depth paths, a 256 MiB file (four reads per sample), and 2,048 files (eight
metadata passes per sample). It warms both views, verifies byte counts, reports
raw timings and median throughput loss, and fails above budget. It never mounts
a game directory, drops machine-wide caches, or requires root. Do not run it
while compiling or launching games. This is warm-cache evidence, not a claim
about cold-cache or save-load performance.

The first diagnostic run exposed discarded page cache on every read-only open.
The worker now retains kernel pages only for frozen, non-writable lower-layer
files. Settings and other mutable paths retain ordinary invalidation. Live
copy-on-write, rename, mmap and executable tests must pass after that change.

Controlled real-game measurements and final idle-system fixture results are
pending. M2 performance acceptance is not claimed until those results exist.
