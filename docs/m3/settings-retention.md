# Cyberpunk settings retention

Policy 7 generates settings contracts from the frozen mod ownership map. A
uniquely owned RED4ext plugin, CET sandbox, or redscript folder receives support
for JSON, INI, TOML, YAML, XML, CFG and CONF files, plus SQLite databases and their
journal/WAL/SHM family. Atomic config temporary/backup files and logs are captured
separately as disposable output. Folder names and individual settings filenames
are not hard-coded. Shared folders receive no automatic contract. Script and
executable payloads remain immutable; all writes go to the session overlay.

Settings compatibility includes the folder contract and frozen payload hashes.
Changing a mod's payload invalidates its contract. Other mods' changes do not.
The 4–6 to 7 transition preserves already-published settings only under unchanged
contracts and identical frozen owner/version inputs; it never turns previously
disposable or quarantined files into settings automatically during replay.

Input Loader receives its expected empty `r6/input` directory. Imported XML
inputs remain immutable and merged XML remains in the disposable `r6/cache`
contract. Mod Settings' `user.ini` uses its generated plugin-folder contract.

Compiler and main framework logs are collected before optional mod logs, within
a bounded 64-file budget. Plugin errors are attributed to their own module,
rather than every error under `red4ext/logs` being treated as RED4ext startup
failure. Healthy owners can retain settings even when another mod has errors.
Failures for the same owner prevent publication of that owner's settings.

Proton's successful wrapper exit is not a confirmed game exit. A positively
observed game exit can confirm it, or a complete RED4ext shutdown marker can
establish an orderly application shutdown while the OS exit remains unknown.
This latter path also requires wrapper success, completed cleanup and expected
worker exits. A matching Cyberpunk crash report or explicit process failure
overrides it and keeps settings quarantined. Crash reports are correlated by
their write time with that launch; old reports are not reused as new failures.

`lgmd --repair-retained-settings --dry-run` reviews older quarantined captures
while the daemon/game are stopped. Without `--dry-run`, it verifies recorded
settings hashes, preserves original state/report files in
`settings-review-v7-backup`, and publishes only healthy owners from positively
confirmed normal shutdowns. Crash sessions remain quarantined. A versioned audit
marker makes this one-time repair idempotent. Captured bytes, downloaded mods,
game files, saves and reset preferences are not modified by this repair.
