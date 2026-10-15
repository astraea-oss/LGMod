import test from "node:test";
import assert from "node:assert/strict";
import {mkdtempSync, mkdirSync, cpSync, writeFileSync, readFileSync, existsSync, rmSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {spawnSync} from "node:child_process";

function fixture() {
  const root = mkdtempSync(join(tmpdir(), "lgmod-launch-"));
  for (const directory of ["scripts", "target/debug", "commands", "state", "apps/desktop/node_modules"]) mkdirSync(join(root, directory), {recursive:true});
  for (const script of ["launch-testing", "rebuild-testing"]) cpSync(new URL(`../${script}`, import.meta.url), join(root, "scripts", script));
  const executable = (path, source) => writeFileSync(path, `#!/bin/sh\n${source}\n`, {mode:0o755});
  for (const binary of ["lgmod-desktop", "lgmd", "lgm", "lgmfs"]) executable(join(root,"target/debug",binary), 'if [ -e /proc/self/fd/9 ]; then exit 98; fi; printf "%s\\n" "$*" > "$LGM_TEST_APP_STARTED"');
  for (const command of ["npm", "cargo", "node", "npx"]) executable(join(root,"commands",command), 'echo forbidden > "$LGM_TEST_TOOL_CALLED"; exit 97');
  for (const command of ["notify-send", "hyprctl"]) executable(join(root,"commands",command), "exit 0");
  const env = {...process.env, PATH: `${join(root,"commands")}:${process.env.PATH}`, XDG_STATE_HOME:join(root,"state"), LGM_TEST_APP_STARTED:join(root,"app-started"), LGM_TEST_TOOL_CALLED:join(root,"tool-called"), LGM_TEST_BUILD_LOG:join(root,"build.log")};
  return {root, env, executable, run:(script, args=[])=>spawnSync("bash",[join(root,"scripts",script),...args],{env,encoding:"utf8",timeout:10000}), cleanup:()=>rmSync(root,{recursive:true,force:true})};
}

test("normal launch runs the existing binary, passes arguments and invokes no build tools", () => {
  const f=fixture(); try {
    const result=f.run("launch-testing",["--test-argument"]);
    assert.equal(result.status,0,result.stderr);
    assert.equal(readFileSync(f.env.LGM_TEST_APP_STARTED,"utf8").trim(),"--test-argument");
    assert.equal(existsSync(f.env.LGM_TEST_TOOL_CALLED),false);
  } finally {f.cleanup();}
});

test("missing helper fails with explicit rebuild instructions instead of compiling", () => {
  const f=fixture(); try {
    rmSync(join(f.root,"target/debug/lgmfs"));
    const result=f.run("launch-testing");
    assert.equal(result.status,1);
    assert.match(result.stderr,/missing lgmfs.*rebuild-testing/);
    assert.equal(existsSync(f.env.LGM_TEST_APP_STARTED),false);
    assert.equal(existsSync(f.env.LGM_TEST_TOOL_CALLED),false);
  } finally {f.cleanup();}
});

test("a rebuild in progress blocks a fresh launch without starting or compiling", () => {
  const f=fixture(); try {
    const result=spawnSync("flock",["-x",join(f.root,"target/testing-rebuild.lock"),"bash",join(f.root,"scripts/launch-testing")],{env:f.env,encoding:"utf8",timeout:10000});
    assert.equal(result.status,1);
    assert.match(result.stderr,/being rebuilt/);
    assert.equal(existsSync(f.env.LGM_TEST_APP_STARTED),false);
    assert.equal(existsSync(f.env.LGM_TEST_TOOL_CALLED),false);
  } finally {f.cleanup();}
});

test("explicit rebuild builds frontend and all helpers with embedded assets, without launching", () => {
  const f=fixture(); try {
    for(const command of ["npm","cargo"]) f.executable(join(f.root,"commands",command),`printf '${command} %s\\n' "$*" >> "$LGM_TEST_BUILD_LOG"`);
    const result=f.run("rebuild-testing");
    assert.equal(result.status,0,result.stderr);
    const log=readFileSync(f.env.LGM_TEST_BUILD_LOG,"utf8");
    assert.match(log,/npm run build --prefix/);
    assert.match(log,/cargo build --locked.*-p lgmod-desktop -p lgmd -p lgm -p lgmfs.*--features lgmod-desktop\/custom-protocol/);
    assert.equal(existsSync(f.env.LGM_TEST_APP_STARTED),false);
    assert.match(result.stdout,/No app, daemon or game was restarted/);
  } finally {f.cleanup();}
});

test("legacy daemon launch locks do not prevent the new fast launcher from starting", () => {
  const f=fixture(); try {
    mkdirSync(join(f.root,"state/lgmod"));
    const result=spawnSync("flock",["-x",join(f.root,"state/lgmod/testing-launch.lock"),"bash",join(f.root,"scripts/launch-testing")],{env:f.env,encoding:"utf8",timeout:10000});
    assert.equal(result.status,0,result.stderr);
    assert.equal(existsSync(f.env.LGM_TEST_APP_STARTED),true);
    assert.equal(existsSync(f.env.LGM_TEST_TOOL_CALLED),false);
  } finally {f.cleanup();}
});
