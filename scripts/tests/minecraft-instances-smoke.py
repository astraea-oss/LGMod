#!/usr/bin/env python3
"""Disposable daemon/CLI check of native instances and runtime settings.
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
    env = os.environ | {'HOME': str(root), 'XDG_DATA_HOME': str(data), 'XDG_RUNTIME_DIR': str(runtime)}
    log = open(root / 'daemon.log', 'w')

    def daemon():
        process = subprocess.Popen([BIN / 'lgmd'], env=env, stdout=log, stderr=log)
        deadline = time.monotonic() + 15
        while not (runtime / 'lgmod/lgmd.sock').exists():
            assert process.poll() is None and time.monotonic() < deadline, (root / 'daemon.log').read_text()
            time.sleep(0.05)
        return process

    def cli(*arguments, success=True):
        result = subprocess.run([BIN / 'lgm', *arguments], env=env, text=True, capture_output=True, timeout=20)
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
        print('native instance smoke test passed')
    finally:
        process.terminate()
        process.wait(10)
