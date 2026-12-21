import test from "node:test";
import assert from "node:assert/strict";
import {mkdtempSync, mkdirSync, cpSync, writeFileSync, readFileSync, readdirSync, renameSync, symlinkSync, unlinkSync, statSync, existsSync, rmSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {spawn, spawnSync} from "node:child_process";

const testingBinaries=["lgmod-desktop","lgmd","lgm","lgmfs"];
const binarySnapshot=root=>Object.fromEntries(testingBinaries.map(binary=>[binary,readFileSync(join(root,"target/debug",binary),"utf8")]));
function assertBinarySnapshot(root,snapshot) {
  for(const binary of testingBinaries) assert.equal(readFileSync(join(root,"target/debug",binary),"utf8"),snapshot[binary],binary);
}

function fixture() {
  const root = mkdtempSync(join(tmpdir(), "lgmod-launch-"));
  const buildTarget=spawnSync("rustc",["-vV"],{encoding:"utf8"}).stdout.match(/^host: (.+)$/m)[1];
  for (const directory of ["scripts", "target/debug", "commands", "state", "apps/desktop/node_modules"]) mkdirSync(join(root, directory), {recursive:true});
  for (const script of ["launch-testing", "rebuild-testing", "package-linux", "build-target.sh"]) cpSync(new URL(`../${script}`, import.meta.url), join(root, "scripts", script));
  const executable = (path, source) => writeFileSync(path, `#!/bin/sh\n${source}\n`, {mode:0o755});
  for (const binary of testingBinaries) executable(join(root,"target/debug",binary), 'if [ -e /proc/self/fd/9 ]; then exit 98; fi; printf "%s\\n" "$*" > "$LGM_TEST_APP_STARTED"');
  for (const command of ["npm", "cargo", "node", "npx"]) executable(join(root,"commands",command), 'echo forbidden > "$LGM_TEST_TOOL_CALLED"; exit 97');
  for (const command of ["notify-send", "hyprctl"]) executable(join(root,"commands",command), "exit 0");
  const env = {...process.env, PATH: `${join(root,"commands")}:${process.env.PATH}`, XDG_STATE_HOME:join(root,"state"), LGM_TEST_ROOT:root, LGM_TEST_BUILD_TARGET:buildTarget, LGM_TEST_MV_FAILED:join(root,"mv-failed"), LGM_TEST_APP_STARTED:join(root,"app-started"), LGM_TEST_TOOL_CALLED:join(root,"tool-called"), LGM_TEST_BUILD_LOG:join(root,"build.log")};
  const fakeNpm=()=>executable(join(root,"commands","npm"), 'printf "npm %s\\n" "$*" >> "$LGM_TEST_BUILD_LOG"');
  const fakeCargo=cargoBody=>executable(join(root,"commands","cargo"), `printf 'cargo %s\\n' "$*" >> "$LGM_TEST_BUILD_LOG"\n${cargoBody}`);
  const fakeBuild=()=>fakeCargo(`if [ "$1" = build ]; then
  mkdir -p "$LGM_TEST_ROOT/target/$LGM_TEST_BUILD_TARGET/debug"
  for binary in ${testingBinaries.join(" ")}; do
    printf 'new %s\\n' "$binary" > "$LGM_TEST_ROOT/target/$LGM_TEST_BUILD_TARGET/debug/$binary"
    chmod +x "$LGM_TEST_ROOT/target/$LGM_TEST_BUILD_TARGET/debug/$binary"
  done
fi`);
  const fakePruning=()=>{
    env.LGMOD_TARGET_MAX_GB="1";
    executable(join(root,"commands","du"), 'printf "1048576\\n"');
    fakeNpm();
  };
  return {root, env, buildTarget, executable, fakeNpm, fakeCargo, fakeBuild, fakePruning, run:(script, args=[])=>spawnSync("bash",[join(root,"scripts",script),...args],{env,encoding:"utf8",timeout:10000}), cleanup:()=>rmSync(root,{recursive:true,force:true})};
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
    f.fakeNpm();
    f.fakeBuild();
    const result=f.run("rebuild-testing");
    assert.equal(result.status,0,result.stderr);
    const log=readFileSync(f.env.LGM_TEST_BUILD_LOG,"utf8");
    assert.match(log,/npm run build --prefix/);
    assert.match(log,/cargo build --locked.*-p lgmod-desktop -p lgmd -p lgm -p lgmfs.*--features lgmod-desktop\/custom-protocol/);
    assert.equal(existsSync(f.env.LGM_TEST_APP_STARTED),false);
    assert.match(result.stdout,/No app, daemon or game was restarted/);
  } finally {f.cleanup();}
});

test("a failed pruned rebuild restores binaries and cleans both dev caches", () => {
  const f=fixture(); try {
    f.fakePruning();
    f.fakeCargo(`
if [ "$1" = clean ]; then rm -rf "$LGM_TEST_ROOT/target/debug"; fi
if [ "$1" = build ]; then
  mkdir -p "$LGM_TEST_ROOT/target/$LGM_TEST_BUILD_TARGET/debug/deps"
  printf 'new helper\\n' > "$LGM_TEST_ROOT/target/$LGM_TEST_BUILD_TARGET/debug/deps/lgm-hash"
  ln "$LGM_TEST_ROOT/target/$LGM_TEST_BUILD_TARGET/debug/deps/lgm-hash" "$LGM_TEST_ROOT/target/$LGM_TEST_BUILD_TARGET/debug/lgm"
  exit 42
fi`);
    mkdirSync(join(f.root,"target",f.buildTarget,"debug"),{recursive:true});
    const stale=join(f.root,"target",f.buildTarget,"debug/stale-artifact");
    writeFileSync(stale,"stale");
    const before=binarySnapshot(f.root);
    const result=f.run("rebuild-testing");
    assert.equal(result.status,42,result.stderr);
    assert.equal(existsSync(stale),false);
    const log=readFileSync(f.env.LGM_TEST_BUILD_LOG,"utf8");
    assert.ok(log.includes(`cargo clean --profile dev --target-dir ${f.root}/target`));
    assertBinarySnapshot(f.root,before);
    const cached=join(f.root,"target",f.buildTarget,"debug/deps/lgm-hash");
    assert.equal(readFileSync(cached,"utf8"),"new helper\n");
    assert.notEqual(statSync(join(f.root,"target/debug/lgm")).ino,statSync(cached).ino);
    assert.match(result.stderr,/restored the previous testing binaries/);
  } finally {f.cleanup();}
});

test("an incomplete backup never activates rollback or starts the build", () => {
  const f=fixture(); try {
    f.executable(join(f.root,"commands","cp"), `case "$2" in
  */lgmd) printf 'partial\\n' > "$3"; exit 1 ;;
esac
exec /bin/cp "$@"`);
    const before=binarySnapshot(f.root);
    const result=f.run("rebuild-testing");
    assert.equal(result.status,1);
    assertBinarySnapshot(f.root,before);
    assert.equal(existsSync(f.env.LGM_TEST_BUILD_LOG),false);
    assert.doesNotMatch(result.stderr,/restored the previous testing binaries/);
    assert.deepEqual(readdirSync(join(f.root,"target")).filter(name=>name.startsWith("testing-rebuild-backup.")),[]);
  } finally {f.cleanup();}
});

test("a failed rebuild with pruning disabled rolls back a partial installation", () => {
  const f=fixture(); try {
    f.env.LGMOD_TARGET_MAX_GB="0";
    f.fakeNpm();
    f.fakeBuild();
    f.executable(join(f.root,"commands","mv"), `if [ "$3" = "$LGM_TEST_ROOT/target/debug/lgmd" ] && [ ! -e "$LGM_TEST_MV_FAILED" ]; then
  : > "$LGM_TEST_MV_FAILED"
  exit 42
fi
exec /bin/mv "$@"`);
    const before=binarySnapshot(f.root);
    const result=f.run("rebuild-testing");
    assert.equal(result.status,42,result.stderr);
    assertBinarySnapshot(f.root,before);
    assert.equal(existsSync(f.env.LGM_TEST_MV_FAILED),true);
    assert.doesNotMatch(readFileSync(f.env.LGM_TEST_BUILD_LOG,"utf8"),/cargo clean/);
    assert.match(result.stderr,/restored the previous testing binaries/);
  } finally {f.cleanup();}
});

test("a host-only dev cache is pruned without an unqualified debug directory", () => {
  const f=fixture(); try {
    f.fakePruning();
    f.fakeBuild();
    rmSync(join(f.root,"target/debug"),{recursive:true,force:true});
    mkdirSync(join(f.root,"target",f.buildTarget,"debug"),{recursive:true});
    const stale=join(f.root,"target",f.buildTarget,"debug/stale-artifact");
    writeFileSync(stale,"stale");
    const result=f.run("rebuild-testing");
    assert.equal(result.status,0,result.stderr);
    assert.equal(existsSync(stale),false);
    for(const binary of testingBinaries) assert.equal(readFileSync(join(f.root,"target/debug",binary),"utf8"),`new ${binary}\n`);
  } finally {f.cleanup();}
});

test("a symlinked target is resolved before measuring and pruning", () => {
  const f=fixture(); try {
    const actualTarget=join(f.root,"actual-target");
    renameSync(join(f.root,"target"),actualTarget);
    symlinkSync(actualTarget,join(f.root,"target"),"dir");
    f.fakePruning();
    f.fakeBuild();
    f.env.LGM_TEST_DU_LOG=join(f.root,"du.log");
    f.executable(join(f.root,"commands","du"), `printf '%s\\n' "$2" >> "$LGM_TEST_DU_LOG"
printf '1048576\\n'`);
    mkdirSync(join(actualTarget,f.buildTarget,"debug"),{recursive:true});
    const stale=join(actualTarget,f.buildTarget,"debug/stale-artifact");
    writeFileSync(stale,"stale");
    const result=f.run("rebuild-testing");
    assert.equal(result.status,0,result.stderr);
    assert.equal(readFileSync(f.env.LGM_TEST_DU_LOG,"utf8").trim(),actualTarget);
    assert.equal(existsSync(stale),false);
  } finally {f.cleanup();}
});

test("a symlinked checkout cannot hide a running testing binary", () => {
  const f=fixture();
  const linked=`${f.root}-checkout`;
  symlinkSync(f.root,linked,"dir");
  let running;
  try {
    f.fakePruning();
    f.fakeBuild();
    mkdirSync(join(f.root,"target",f.buildTarget,"debug"),{recursive:true});
    const stale=join(f.root,"target",f.buildTarget,"debug/stale-artifact");
    writeFileSync(stale,"stale");
    cpSync("/bin/sleep",join(f.root,"target/debug/lgm"));
    running=spawn(join(f.root,"target/debug/lgm"),["30"],{stdio:"ignore"});
    spawnSync("sleep",["0.1"]);
    const result=spawnSync("bash",[join(linked,"scripts/rebuild-testing")],{env:f.env,encoding:"utf8",timeout:10000});
    assert.equal(result.status,0,result.stderr);
    assert.match(result.stderr,/but .* is running; not pruning/);
    assert.equal(readFileSync(stale,"utf8"),"stale");
  } finally {
    if(running) running.kill();
    unlinkSync(linked);
    f.cleanup();
  }
});

test("consecutive incremental rebuilds accept identical hard-linked outputs", () => {
  const f=fixture(); try {
    f.fakeNpm();
    f.fakeBuild();
    const first=f.run("rebuild-testing");
    assert.equal(first.status,0,first.stderr);
    const before=binarySnapshot(f.root);
    f.executable(join(f.root,"commands","cargo"), `printf 'cargo %s\\n' "$*" >> "$LGM_TEST_BUILD_LOG"
if [ "$1" = build ]; then
  mkdir -p "$LGM_TEST_ROOT/target/$LGM_TEST_BUILD_TARGET/debug"
  for binary in ${testingBinaries.join(" ")}; do
    ln "$LGM_TEST_ROOT/target/debug/$binary" "$LGM_TEST_ROOT/target/$LGM_TEST_BUILD_TARGET/debug/$binary"
  done
fi`);
    const second=f.run("rebuild-testing");
    assert.equal(second.status,0,second.stderr);
    assertBinarySnapshot(f.root,before);
    assert.doesNotMatch(second.stderr,/restored the previous testing binaries/);
  } finally {f.cleanup();}
});

test("an explicit host target overrides incompatible Cargo target configuration", () => {
  const f=fixture(); try {
    f.env.CARGO_BUILD_TARGET="not-the-host-target";
    f.fakeNpm();
    f.fakeBuild();
    const result=f.run("rebuild-testing");
    assert.equal(result.status,0,result.stderr);
    const log=readFileSync(f.env.LGM_TEST_BUILD_LOG,"utf8");
    assert.ok(log.includes(`--target ${f.buildTarget}`),log);
    for(const binary of testingBinaries) assert.equal(readFileSync(join(f.root,"target/debug",binary),"utf8"),`new ${binary}\n`);
  } finally {f.cleanup();}
});

test("SIGTERM after cleanup restores every previous binary", () => {
  const f=fixture(); try {
    f.fakePruning();
    f.fakeCargo(`
if [ "$1" = clean ]; then rm -rf "$LGM_TEST_ROOT/target/debug"; fi
if [ "$1" = build ]; then kill -TERM "$PPID"; exit 0; fi`);
    const before=binarySnapshot(f.root);
    const result=f.run("rebuild-testing");
    assert.equal(result.status,143,result.stderr);
    assertBinarySnapshot(f.root,before);
    assert.match(result.stderr,/restored the previous testing binaries/);
    assert.deepEqual(readdirSync(join(f.root,"target")).filter(name=>name.startsWith("testing-rebuild-backup.")),[]);
  } finally {f.cleanup();}
});

test("package staging cleanup and package builds share a lock", () => {
  const f=fixture(); try {
    f.env.LGMOD_TARGET_MAX_GB="1";
    mkdirSync(join(f.root,"target/lgmod-package-active"));
    const marker=join(f.root,"target/lgmod-package-active/marker");
    writeFileSync(marker,"active");
    const lock=join(f.root,"target/lgmod-package.lock");
    const rebuilt=spawnSync("flock",["-x",lock,"bash",join(f.root,"scripts/rebuild-testing")],{env:f.env,encoding:"utf8",timeout:10000});
    assert.equal(rebuilt.status,1,rebuilt.stderr);
    assert.match(rebuilt.stderr,/Another LGMod package or testing rebuild holds the package lock/);
    assert.equal(readFileSync(marker,"utf8"),"active");
    assert.equal(existsSync(f.env.LGM_TEST_BUILD_LOG),false);
    const packaged=spawnSync("flock",["-x",lock,"bash",join(f.root,"scripts/package-linux")],{env:f.env,encoding:"utf8",timeout:10000});
    assert.equal(packaged.status,1);
    assert.match(packaged.stderr,/Another LGMod package or testing rebuild holds the package lock/);
    assert.equal(readFileSync(marker,"utf8"),"active");
    assert.equal(existsSync(f.env.LGM_TEST_TOOL_CALLED),false);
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

test("a linked host directory cannot redirect cleanup into a running external tree", () => {
  const f=fixture();
  let running;
  try {
    f.fakePruning();
    f.fakeBuild();
    const external=join(f.root,"external");
    mkdirSync(join(external,"debug"),{recursive:true});
    const sentinel=join(external,"debug/sentinel");
    writeFileSync(sentinel,"keep");
    const binary=join(external,"debug/lgm");
    cpSync("/bin/sleep",binary);
    running=spawn(binary,["30"],{stdio:"ignore"});
    symlinkSync(external,join(f.root,"target",f.buildTarget),"dir");
    const result=f.run("rebuild-testing");
    assert.equal(result.status,1,result.stderr);
    assert.match(result.stderr,/Refusing symlinked build path/);
    assert.equal(readFileSync(sentinel,"utf8"),"keep");
    assert.equal(existsSync(f.env.LGM_TEST_BUILD_LOG),false);
  } finally {
    running?.kill();
    f.cleanup();
  }
});

test("both builds reject target pointing back to the checkout before locking", () => {
  const f=fixture(); try {
    renameSync(join(f.root,"target"),join(f.root,"original"));
    symlinkSync(".",join(f.root,"target"),"dir");
    const sentinel=join(f.root,"lgmod-package-abcdef");
    mkdirSync(sentinel);
    writeFileSync(join(sentinel,".lgmod-stage"),"");
    for(const script of ["package-linux","rebuild-testing"]) {
      const result=f.run(script);
      assert.equal(result.status,1,result.stderr);
      assert.match(result.stderr,/Refusing unsafe LGMod target directory/);
      assert.ok(existsSync(sentinel));
      assert.equal(existsSync(join(f.root,"lgmod-package.lock")),false);
      assert.equal(existsSync(f.env.LGM_TEST_TOOL_CALLED),false);
    }
  } finally {f.cleanup();}
});

test("pruning removes generated stages and preserves unrelated names and links", () => {
  const f=fixture(); try {
    f.fakePruning();
    f.fakeBuild();
    const stage=name=>join(f.root,"target","lgmod-package-"+name);
    mkdirSync(stage("old123"));
    writeFileSync(join(stage("old123"),".lgmod-stage"),"");
    const legacy=join(stage("old456"),"LGMod-0.1-linux");
    mkdirSync(join(legacy,"bin"),{recursive:true});
    for(const file of ["manifest.json","SHA256SUMS","bin/lgmod-desktop"]) writeFileSync(join(legacy,file),"");
    mkdirSync(stage("active"));
    writeFileSync(stage("notes1"),"keep");
    symlinkSync(stage("active"),stage("linked"),"dir");
    const result=f.run("rebuild-testing");
    assert.equal(result.status,0,result.stderr);
    assert.equal(existsSync(stage("old123")),false);
    assert.equal(existsSync(stage("old456")),false);
    assert.ok(existsSync(stage("linked")));
    assert.equal(readFileSync(stage("notes1"),"utf8"),"keep");
  } finally {f.cleanup();}
});
