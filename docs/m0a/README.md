# M0a FUSE feasibility spike

This is deliberately disposable code for the first hard gate in `PLAN.md`.
It does not establish that M0a has passed. It supplies a reproducible fixture
worker for the filesystem portion of that gate; the Steam/Proton/CP77 and
performance rows still require manual evidence on the target installation.

## Properties currently exercised

- Direct unprivileged overmount of a non-empty root.
- Base access through a directory descriptor opened before mounting.
- Merged base files, mod replacements/additions, synthetic missing directories,
  and whiteouts.
- Copy-on-write into a session output root for explicitly writable paths.
- Rejection of unsafe manifest paths, selected symlinks, special files, and
  overlapping base/store/output roots.
- Executable metadata and ordinary offset reads suitable for kernel-backed mmap.
- Exact mount identity based on mount point, FUSE type, session ID, and token.
- Launch-token inheritance, `/proc` process identity including start time, and
  lifetime tracking after an intermediate submission process exits.
- Atomic mode-`0600` launch registrations in an owner-only runtime directory,
  allowing a restarted monitor to re-adopt a tagged process.

The spike never writes through to the hidden base. It rejects stacking a mount
and only permits direct overmount of the declared base root. Symlinks are not
supported by this early worker; support should only be added with descriptor-
relative containment tests.

## Run a fixture

For the automated fixture, build and run every non-destructive local gate with:

```sh
./scripts/m0a-check
```

This checks formatting and Clippy, runs unit tests, mounts a generated non-empty
fixture, executes and mmap-reads projected files, kills a separate worker,
performs identity-checked recovery, and verifies complete baseline integrity.
It never mounts over a real game installation.

For manual inspection of the worker, create three directories outside the
repository: a non-empty game tree, an immutable mod-store tree, and an empty
output tree. Copy `spikes/m0a-fuse/fixtures/manifest.example.json`, replace
every path and token, then run:

```sh
cargo run -p lgm-m0a-fuse -- validate /path/to/manifest.json
cargo run -p lgm-m0a-fuse -- inspect /path/to/manifest.json
mkdir -m 700 /tmp/lgmod-reservations-$UID
cargo run -p lgm-m0a-fuse -- mount /path/to/manifest.json \
  /path/to/fixture/game --reservation-dir /tmp/lgmod-reservations-$UID
```

Keep the mount command in the foreground. From another terminal, exercise the
view and verify its identity:

```sh
cargo run -p lgm-m0a-fuse -- verify-mount /path/to/manifest.json /path/to/fixture/game
fusermount3 -u /path/to/fixture/game
```

Normal worker shutdown releases the reservation. If the controlling terminal
or supervisor dies and leaves a FUSE mount behind, inspect and recover it only
through the recorded identity:

```sh
cargo run -p lgm-m0a-fuse -- list-reservations /tmp/lgmod-reservations-$UID
cargo run -p lgm-m0a-fuse -- recover-unmount \
  /path/to/manifest.json /path/to/fixture/game \
  --reservation-dir /tmp/lgmod-reservations-$UID
```

Recovery uses a regular unmount. An identity mismatch or busy mount fails
closed and retains the durable reservation.

After unmounting, compare the game tree to a hash manifest captured before the
test. Session writes must appear only in the output directory.

The worker can capture and compare that observed inventory directly. This says
whether bytes and metadata changed; it intentionally does not label the initial
contents as pristine Steam files.

```sh
cargo run -p lgm-m0a-fuse -- capture-baseline \
  /path/to/fixture/game /path/to/baseline.json
# Mount, exercise, and unmount the projection.
cargo run -p lgm-m0a-fuse -- verify-baseline /path/to/baseline.json
```

## Exercise launch monitoring

The proposed M0a mechanism injects `LGM_SESSION_TOKEN` into the actual launch
environment. The monitor searches only same-user processes, requires both that
exact token and the expected executable name, and records PID plus Linux start
ticks so PID reuse cannot satisfy the registration. The wrapper can be tested
without Steam like this (the registration directory must be mode `0700`):

```sh
mkdir -m 700 /tmp/lgmod-runtime-$UID
cargo run -p lgm-m0a-fuse -- monitor-launch \
  /tmp/lgmod-runtime-$UID/launch.json \
  --session fixture --token replace-with-random-token \
  --expected-executable sleep --timeout-seconds 5 \
  -- /bin/sh -c 'sleep 1 &'
```

For the real-game proof, the same environment variable must be inserted into
Steam's game launch options without replacing the user's existing arguments or
Proton selection. Whether Steam and Pressure Vessel preserve it all the way to
the target executable is deliberately still an evidence-led M0a question.

## Real Cyberpunk archive visibility probe

This is the first real-game test. It projects one inert `.txt` file through the
smallest approved existing ancestor, `archive/pc`; it does not create
`archive/pc/mod` underneath and does not install executable mod content.

Generate a unique session after confirming Steam is not updating the game and
Cyberpunk is stopped:

```sh
cargo build --release -p lgm-m0a-fuse
target/release/lgm-m0a-fuse cp77-preflight ~/.local/share/Steam
target/release/lgm-m0a-fuse prepare-cp77-archive-probe \
  ~/.local/share/Steam .m0a-state
```

The final command prints three shell commands plus an exact Steam Launch
Options value. Run the baseline command first (it hashes roughly 84 GiB and can
take a while). Put the printed Launch Options value into Cyberpunk's Steam
properties temporarily. Run the printed mount command in a dedicated terminal,
then launch Cyberpunk normally from the already-running Steam client. Reach the
main menu and exit normally. From a second terminal, use `recover-unmount` with
the printed manifest, root, and reservation paths; despite its recovery-oriented
name, this is also the identity-safe normal deactivation command. Wait for the
mount terminal to return, then run the printed baseline verification command.

The launch registration passes only if the tagged `Cyberpunk2077.exe` process
can see the projected probe through its own `/proc/<pid>/root`, directly testing
Steam Runtime/Pressure Vessel namespace visibility. Remove the temporary Steam
Launch Options immediately after this test.

## Gate evidence

Record each run in `docs/m0a/evidence.md`. Do not mark a real-game row passed
without recording the tested Steam/Proton version, filesystem, launch path,
and artifact/log location. Use at least five paired benchmark runs under the
same cache and shader conditions, as required by the project plan.
