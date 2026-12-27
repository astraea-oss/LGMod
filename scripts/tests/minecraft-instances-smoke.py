#!/usr/bin/env python3
"""Disposable daemon/CLI check of native instances, runtime settings, adoption,
modpack imports and the CurseForge key.
Uses only temporary folders, including the Trash. Requires a debug build of
lgmd and lgm; it needs no network, launcher, Java or FUSE.
"""
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import tempfile
import time
import zipfile

BIN = Path(__file__).resolve().parents[2] / 'target/debug'

with tempfile.TemporaryDirectory(prefix='lgmod-instances-') as temporary:
    root = Path(temporary)
    data, runtime, prism = root / 'data', root / 'runtime', root / 'data/PrismLauncher/instances/pack'
    for directory in [runtime, data / 'lgmod', prism / 'minecraft']:
        directory.mkdir(parents=True)
        directory.chmod(0o700)
    (data / 'lgmod/minecraft-version-catalog.json').write_text(
        json.dumps({'versions': [{'id': '1.21.1', 'type': 'release'}, {'id': '1.20.1', 'type': 'release'}]}))
    (prism / 'instance.cfg').write_text('[General]\nname=External\n')
    (prism / 'mmc-pack.json').write_text(
        '{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"}]}')
    # Looks installed; it is inspected, never run.
    java = root / 'java-21/bin/java'
    java.parent.mkdir(parents=True)
    java.write_bytes(Path('/bin/true').read_bytes())
    java.chmod(0o755)
    (root / 'java-21/release').write_text(f'JAVA_VERSION="21.0.5"\nOS_ARCH="{platform.machine()}"\n')
    owned = {path: path.read_bytes() for path in prism.glob('*.*')}
    env = os.environ | {'HOME': str(root), 'XDG_DATA_HOME': str(data), 'XDG_RUNTIME_DIR': str(runtime),
                        # Never the user's own keyring.
                        'DBUS_SESSION_BUS_ADDRESS': f'unix:path={root}/no-bus'}
    log = open(root / 'daemon.log', 'w')

    def daemon():
        process = subprocess.Popen([BIN / 'lgmd'], env=env, stdout=log, stderr=log)
        deadline = time.monotonic() + 15
        while not (runtime / 'lgmod/lgmd.sock').exists():
            assert process.poll() is None and time.monotonic() < deadline, (root / 'daemon.log').read_text()
            time.sleep(0.05)
        return process

    def cli(*arguments, success=True, stdin=''):
        result = subprocess.run([BIN / 'lgm', *arguments], env=env, text=True, capture_output=True, timeout=20, input=stdin)
        assert (result.returncode == 0) == success, result.stdout + result.stderr
        return result.stdout if success else result.stderr

    process = daemon()
    try:
        assert cli('instances', 'versions').split() == ['1.21.1', '1.20.1']
        created = cli('instances', 'create', 'My pack', '--minecraft-version', '1.21.1',
                      '--loader', 'fabric', '--loader-version', '0.16.0')
        native = re.search(r'minecraft:my-pack-[0-9a-f]{8}', created).group()
        folder = data / 'lgmod/minecraft/instances' / native.split(':')[1]
        assert sorted(p.name for p in (folder / 'minecraft').iterdir()) == ['mods', 'resourcepacks', 'shaderpacks']
        assert 'Fabric 0.17.0' in cli('instances', 'edit', native, '--name', 'Renamed', '--loader-version', '0.17.0')
        assert 'does not change it' in cli('instances', 'edit', 'prism:pack', '--name', 'X', success=False)
        for instance in [native, 'prism:pack']:
            cli('instances', 'settings', instance, '--java', str(java), '--min-memory', '512',
                '--max-memory', '2048', '--jvm-arg', '-XX:+UseG1GC', '--jvm-arg', '-Da=b c', '--resolution', '1280x720')
            cli('instances', 'settings', instance, '--min-memory', 'auto')
        process.terminate()
        process.wait(10)
        (runtime / 'lgmod/lgmd.sock').unlink(missing_ok=True)
        process = daemon()
        for instance in [native, 'prism:pack']:
            assert cli('instances', 'settings', instance) == (
                f'java: {java}\nminimum memory: auto\nmaximum memory: 2048 MB\nwindow: 1280x720\n'
                'JVM arguments:\n  -XX:+UseG1GC\n  -Da=b c\n')
        listed = cli('instances', 'list')
        assert f'{native} — Renamed (LGMod)' in listed and 'prism:pack — External (Prism)' in listed
        assert json.loads(cli('minecraft', native))['runtimeSettings']['maxMemoryMb'] == 2048
        assert '--yes' in cli('instances', 'delete', native, success=False)
        assert folder.is_dir()
        cli('instances', 'delete', native, '--yes')
        assert not folder.exists()
        assert (data / 'Trash/files' / folder.name / 'instance.json').is_file()
        assert native not in cli('instances', 'list')
        assert {path: path.read_bytes() for path in prism.glob('*.*')} == owned

        # Adopting: a copy leaves the original alone, a move takes it.
        world = prism / 'minecraft/saves/World/level.dat'
        world.parent.mkdir(parents=True)
        world.write_bytes(b'world')
        native_id = r'minecraft:[a-z0-9-]+-[0-9a-f]{8}'
        copy = re.search(native_id, cli('instances', 'adopt', 'prism:pack')).group()
        assert world.read_bytes() == b'world' and {p: p.read_bytes() for p in owned} == owned
        assert '--yes' in cli('instances', 'adopt', 'prism:pack', '--move', success=False)
        moved = re.search(native_id, cli('instances', 'adopt', 'prism:pack', '--move', '--yes')).group()
        assert not prism.exists()
        for instance in [copy, moved]:
            game = data / 'lgmod/minecraft/instances' / instance.split(':')[1] / 'minecraft'
            assert (game / 'saves/World/level.dat').read_bytes() == b'world'
            assert 'maximum memory: 2048 MB' in cli('instances', 'settings', instance)

        def pack(name, index, content):
            with zipfile.ZipFile(root / name, 'w') as archive:
                archive.writestr(index, json.dumps(content))
                archive.writestr('overrides/config/a.toml', 'a')
            return root / name
        modrinth = pack('pack.mrpack', 'modrinth.index.json', {
            'formatVersion': 1, 'game': 'minecraft', 'versionId': '1.0', 'name': 'Modrinth pack', 'files': [],
            'dependencies': {'minecraft': '1.21.1', 'fabric-loader': '0.16.0'}})
        assert 'Minecraft 1.21.1' in cli('instances', 'import', str(modrinth), '--preview')
        imported = re.search(native_id, cli('instances', 'import', str(modrinth), '--name', 'Mine')).group()
        assert (data / 'lgmod/minecraft/instances' / imported.split(':')[1] / 'minecraft/config/a.toml').is_file()
        curseforge = pack('pack.zip', 'manifest.json', {
            'minecraft': {'version': '1.21.1', 'modLoaders': [{'id': 'fabric-0.16.0', 'primary': True}]},
            'manifestType': 'minecraftModpack', 'manifestVersion': 1, 'name': 'CurseForge pack',
            'files': [{'projectID': 1, 'fileID': 10, 'required': True}], 'overrides': 'overrides'})
        output = cli('instances', 'import', str(curseforge))
        assert 'API key' in output and 'must be downloaded by hand' in output
        incomplete = re.search(native_id, output).group()
        assert json.loads(cli('minecraft', incomplete))['manualDownloads'][0]['id'] == '1-10'
        assert 'downloaded by hand' in cli('minecraft', incomplete, 'prepare', success=False)
        assert json.loads(cli('minecraft', incomplete, 'skip_download', '--mod-id', '1-10'))['manualDownloads'] == []

        key = '$2a$10$smoke-test-not-a-real-key'
        assert 'Nothing was saved' in cli('curseforge-key', 'set', success=False, stdin=key)
        assert 'unencrypted file' in cli('curseforge-key', 'set', '--store-in-file', stdin=key)
        assert key not in cli('curseforge-key', 'status')
        saved = [p for p in (data / 'lgmod').rglob('*') if p.is_file() and key.encode() in p.read_bytes()]
        assert [(p.name, p.stat().st_mode & 0o777) for p in saved] == [('api-key.json', 0o600)]
        cli('curseforge-key', 'remove')
        assert not saved[0].exists() and key not in (root / 'daemon.log').read_text()
        print('native instance smoke test passed')
    finally:
        process.terminate()
        process.wait(10)
