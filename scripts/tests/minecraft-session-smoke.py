#!/usr/bin/env python3
"""Disposable daemon/CLI/FUSE/Prism fixture; never launches real Java or a game.
Requires a debug lgmd/lgm/lgmfs build, /dev/fuse, fusermount3 and cc.
"""
import json
import os
from pathlib import Path
import signal
import socket
import subprocess
import tempfile
import time
import zipfile

REPO = Path(__file__).resolve().parents[2]
BIN = REPO / 'target/debug'


def wait(predicate, timeout=20):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        value = predicate()
        if value:
            return value
        time.sleep(0.1)
    raise AssertionError('fixture timed out')


with tempfile.TemporaryDirectory(prefix='lgmod-prism-session-') as temporary:
    root = Path(temporary)
    instances = root / 'PrismLauncher/instances'
    instance = instances / 'smoke'
    game = instance / 'minecraft'
    tools = root / 'bin'
    runtime = root / 'runtime'
    for directory in [tools, runtime, game / 'mods', game / 'resourcepacks', game / 'shaderpacks', game / 'saves', game / 'config']:
        directory.mkdir(parents=True, exist_ok=True)
        directory.chmod(0o700)
    (instance / 'instance.cfg').write_text('[General]\nname=Smoke fixture\n')
    pack = '{"formatVersion":1,"components":[{"uid":"net.minecraft","version":"1.21.1"},{"uid":"net.fabricmc.fabric-loader","version":"0.16.0"}]}'
    (instance / 'mmc-pack.json').write_text(pack)
    (game / 'saves/world.dat').write_bytes(b'world remains ordinary game state')
    (game / 'config/settings.json').write_bytes(b'initial settings')
    source = tools / 'java.c'
    source.write_text('#include <unistd.h>\nint main(void){sleep(12);return 0;}\n')
    subprocess.run(['cc', str(source), '-o', str(tools / 'java')], check=True)
    launcher = tools / 'prismlauncher'
    launcher.write_text(f"#!/bin/sh\nexec '{tools / 'java'}' --gameDir '{game}' org.prismlauncher.EntryPoint\n")
    launcher.chmod(0o700)
    archive = root / 'example.jar'
    with zipfile.ZipFile(archive, 'w') as payload:
        payload.writestr('fabric.mod.json', json.dumps({'schemaVersion': 1, 'id': 'example', 'version': '1.0.0', 'depends': {'minecraft': '1.21.1', 'fabricloader': '>=0.15'}}))
    env = os.environ | {'XDG_RUNTIME_DIR': str(runtime), 'XDG_DATA_HOME': str(root / 'data'), 'PATH': f'{tools}:{os.environ["PATH"]}'}
    log = open(root / 'daemon.log', 'w')
    daemons = []
    java_pids = []
    worker_pids = []

    def start_daemon():
        process = subprocess.Popen([str(BIN / 'lgmd')], env=env, stdout=log, stderr=log)
        daemons.append(process)
        def ready():
            if process.poll() is not None:
                raise AssertionError((root / 'daemon.log').read_text())
            connection = socket.socket(socket.AF_UNIX)
            try:
                connection.connect(str(runtime / 'lgmod/lgmd.sock'))
                return True
            except OSError:
                return False
            finally:
                connection.close()
        wait(ready)
        return process

    def cli(action='inspect', *arguments, success=True):
        result = subprocess.run([str(BIN / 'lgm'), 'minecraft', 'smoke', action, '--instances-dir', str(instances), *arguments], env=env, text=True, capture_output=True, timeout=20)
        if not success:
            assert result.returncode, 'operation unexpectedly succeeded'
            return result.stderr
        assert result.returncode == 0, result.stderr
        return json.loads(result.stdout)

    def state(expected):
        snapshot = cli()
        session = snapshot['session']
        if session and session['state'] == expected:
            return session
        if session and session['state'] in ['failed', 'recovery_required'] and expected not in ['recovery_required', 'finished']:
            raise AssertionError(session)
        return None

    try:
        daemon = start_daemon()
        imported = cli('import', '--path', str(archive), '--kind', 'mods')
        mod_id = imported['managedMods'][0]['id']
        saved = cli('save_configuration', '--name', 'Enabled')
        config_id = saved['configurations'][0]['id']
        cli('enable', '--mod-id', mod_id, '--enabled', 'false')
        assert cli('apply_configuration', '--mod-id', config_id)['managedMods'][0]['enabled']
        assert not (game / 'mods/example.jar').exists()
        # Without this, LGMod starts the game itself, which needs an account.
        cli('set_launcher', '--name', 'prism')
        assert cli('prepare')['prepared']
        cli('launch')
        running = wait(lambda: state('running'))
        java_pids.append(running['game'])
        worker_pids.append(running['worker'])
        assert running['visibilityConfirmed']
        assert (game / 'mods/example.jar').read_bytes() == archive.read_bytes()
        assert 'finish or recover' in cli('enable', '--mod-id', mod_id, '--enabled', 'false', success=False)
        daemon.kill()
        daemon.wait(timeout=5)
        start_daemon()
        adopted = wait(lambda: state('running'))
        assert adopted['id'] == running['id'] and adopted['game'] == running['game']
        assert len(cli()['inventory']['jars']) == 1  # frozen inventory survives restart
        (game / 'config/settings.json').write_bytes(b'ordinary settings persist')
        wait(lambda: state('finished'))
        assert not (game / 'mods/example.jar').exists()
        assert (game / 'config/settings.json').read_bytes() == b'ordinary settings persist'
        assert (game / 'saves/world.dat').read_bytes() == b'world remains ordinary game state'
        # Start another session, kill only its independent monitor, then prove
        # recovery refuses while Java lives and succeeds after it has stopped.
        cli('prepare')
        cli('launch')
        running = wait(lambda: state('running'))
        java_pids.append(running['game'])
        worker_pids.append(running['worker'])
        os.kill(running['worker']['pid'], signal.SIGKILL)
        wait(lambda: state('recovery_required'))
        assert 'still running' in cli('recover', '--override-warnings', success=False)
        os.kill(running['game']['pid'], signal.SIGKILL)
        wait(lambda: Path(f'/proc/{running["game"]["pid"]}/stat').read_text().rsplit(') ', 1)[1].startswith('Z ') if Path(f'/proc/{running["game"]["pid"]}/stat').exists() else True)
        cli('recover', '--override-warnings')
        wait(lambda: state('finished'))
        assert not (game / 'mods/example.jar').exists()
        launcher.write_text('#!/bin/sh\nexit 1\n')
        cli('prepare')
        cli('launch')
        wait(lambda: state('launching'))
        cli('recover', '--override-warnings')
        wait(lambda: state('finished'))
        print(json.dumps({'passed': True, 'pendingLaunchCancellation': True, 'daemonRestart': True, 'javaVisibility': True, 'workerKillRecovery': True, 'worldsAndSettingsPreserved': True}))
    finally:
        for identity in java_pids + worker_pids:
            stat = Path(f'/proc/{identity["pid"]}/stat')
            if stat.exists() and int(stat.read_text().rsplit(') ', 1)[1].split()[19]) == identity['startTicks']:
                try:
                    os.kill(identity['pid'], signal.SIGKILL)
                except ProcessLookupError:
                    pass
        for daemon in daemons:
            if daemon.poll() is None:
                daemon.terminate()
                daemon.wait(timeout=5)
        for manifest in (root / 'data/lgmod/sessions').glob('*/minecraft-plan.json'):
            plan = json.loads(manifest.read_text())
            expected_source = f'lgmod:{plan["session_id"]}:{plan["token"]}'
            for projection in plan['roots']:
                target = projection['root']
                owned = any(line.split(' - ', 1)[-1].split()[1:2] == [expected_source] and line.split()[4] == target for line in Path('/proc/self/mountinfo').read_text().splitlines())
                if owned:
                    subprocess.run(['fusermount3', '-u', '--', target], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        log.close()
