# Modpacks

**Import modpack**, or dropping the file on the list of instances, creates a
native instance from a Modrinth `.mrpack` or a CurseForge `.zip`. The import is an
Operation that can be cancelled. Its instance appears in one step at the end; a
failure, a cancellation or a crash leaves nothing.

```bash
lgm instances import pack.mrpack --preview
lgm instances import pack.mrpack --name "My pack" --skip mods/optional.jar
```

Mods, resource packs and shader packs that the modpack lists become part of the
loadout, so they can be switched off or removed. Files the modpack brings itself
are normal files of the instance, and win over listed ones with the same path.

A modpack is untrusted. Absolute paths, `..`, links, names that differ only in case,
and archives that say they unpack to more than 8 GiB, or to over 1000 times their
size, are refused before anything is downloaded. So is a modpack that does not fit
on the disk; its own files are checked first, and the downloads once their sizes
are known. While unpacking, no file may be larger than the modpack said.

## Modrinth

Each file is checked against the size and SHA-512 in the modpack. Downloads are
allowed from the hosts of the `.mrpack` format only: `cdn.modrinth.com`,
`github.com`, `raw.githubusercontent.com` and `gitlab.com`, with GitHub's own
redirect targets. If one file fails, so does the import.

## CurseForge

A CurseForge modpack names its files by number. Looking them up needs the user's
own API key. With one, LGMod gets each file

1. from Modrinth, when it has a file with the same SHA-1,
2. from CurseForge, when the author allows other apps to download it,
3. otherwise from the user, who downloads it in the browser.

Without a key, everything is left to the user. Optional files are added but
disabled.

The instance lists the missing files, each with its reason and a button that opens
its page. Files are added by dropping them on the instance or choosing them. LGMod
recognises them by SHA-1. Without a key it does not know what the modpack expects:
the user then says which entry a file is for, and it stays marked as **Unverified**.
The loadout cannot be prepared until every required file is added or skipped.

A file that is neither a mod, a resource pack nor a shader pack, such as a world,
stays in the list, because LGMod cannot know where it belongs.

```bash
lgm minecraft minecraft:<id>                                    # manualDownloads
lgm minecraft minecraft:<id> add_download --path ~/Downloads/a.jar
lgm minecraft minecraft:<id> add_download --path ~/Downloads/b.jar --mod-id 123-456
lgm minecraft minecraft:<id> skip_download --mod-id 123-456
```

### The API key

**Settings → CurseForge API key**, or `lgm curseforge-key set < key.txt`. Keys come
from [CurseForge for Studios](https://console.curseforge.com/). The key is stored
in the desktop keyring or, if the user agrees, in an owner-only file.
It is sent to `api.curseforge.com` only, never shown again, and removed from logs.
Games, launchers and loader installers that LGMod starts do not inherit it.

The environment variable `LGMOD_CURSEFORGE_API_KEY` of the daemon takes precedence
over a stored key. It is meant for development and for systems without a keyring:
like every environment variable, other programs of the same user can read it.

### Memory

A CurseForge modpack can recommend an amount of memory (`recommendedRam`). LGMod
sets it as the new instance's maximum memory, if the computer has more than that.
It can be changed in the instance's settings like any other value.

## Checking with a real modpack

```bash
LGMOD_TEST_MODPACK=/absolute/pack.mrpack \
  cargo test -p lgmd live_modpack -- --ignored --nocapture
```

This downloads the files into a temporary folder and prints what the dependency
check says about them.
