# Minecraft accounts

LGMod signs in to Microsoft itself. The daemon does all of it; the desktop and
`lgm account` only show the code to type and the result.

## Client ID

LGMod has no approved Microsoft client ID yet (#12) and never uses another
launcher's. Until then signing in needs your own app registration, with
personal accounts and "Allow public client flows" enabled. Mojang must also
[approve the ID](https://aka.ms/mce-reviewappid); without that, Minecraft
services answer 403 and LGMod says so.

Set it in either place; the environment wins:

- `lgm account client-id <id>`, or "Microsoft client ID" in the accounts dialog.
- `LGMOD_MSA_CLIENT_ID` in the environment **of lgmd**. The daemon outlives the
  app, so a variable set for a new desktop window does not reach a running one.

An account keeps the client ID it signed in with, because its refresh token
works with no other.

## Sign-in

Device code → Xbox Live → XSTS → Minecraft services → `entitlements/mcstore`
and `minecraft/profile`. An account is only saved when it owns
`product_minecraft` or `game_minecraft` and has a Java profile. Game Pass
accounts that Minecraft services do not list as owners are refused with a
message of their own.

A sign-in in progress exists only in daemon memory and is not an Operation:
operation messages are kept in SQLite.

## Where tokens go

- **Refresh token:** the desktop keyring (Secret Service). Attributes hold only
  an opaque account ID. Without a keyring the user must confirm storage in
  `minecraft-accounts/<id>.json` (0600, unencrypted) under LGMod's data folder.
  A locked keyring or a dismissed unlock prompt is an error, never a reason to
  use the file.
- **Minecraft access token:** daemon memory only, renewed an hour before expiry.
- **Everything else** (SQLite, plans, session state, RPC replies): never.

`lgm_core::credentials::Secret` enforces this: it prints as `[redacted]` and
cannot be serialized. Every received token is also registered with a `Redactor`
that filters all daemon log output.

Signing out deletes the stored token. Microsoft has no public way to revoke it;
users can do that under
[app access](https://account.microsoft.com/privacy/app-access).

## Offline play

Only for accounts whose ownership was verified online. A network failure leaves
that verification in place. An online check that finds no ownership removes it.

## Testing

Fixture tests in `crates/lgmd/src/accounts/tests.rs` need no network, keyring or
account. The real keyring test needs a private D-Bus session, never your own:

```sh
root=$(mktemp -d); mkdir -m 700 "$root/run"
env HOME="$root" XDG_RUNTIME_DIR="$root/run" XDG_DATA_HOME="$root/data" \
  LGMOD_TEST_PRIVATE_KEYRING=1 dbus-run-session -- sh -c '
    printf "\n" | gnome-keyring-daemon --unlock --components=secrets >/dev/null
    sleep 1
    cargo test -p lgmd live_keyring -- --ignored'
```

With `HOME` moved, also set `CARGO_HOME` and `RUSTUP_HOME` to your real ones.

Never verified against the live services: the 403 response's body, whether
`mcstore` covers Game Pass, and KWallet.
