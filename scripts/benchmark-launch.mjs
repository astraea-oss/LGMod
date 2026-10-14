#!/usr/bin/env node
// Controlled local Hyprland benchmark. Templates require visual confirmation.
// Never clicks a menu item, opens a save, alters the loadout or force-kills games.
import {execFileSync, spawn, spawnSync} from "node:child_process";
import {mkdirSync, writeFileSync, existsSync} from "node:fs";
import {resolve, join} from "node:path";
import {createInterface} from "node:readline";

if (!["--warmup", "--run-five-pairs"].includes(process.argv[2])) {
  console.log("Explicit opt-in required. Usage: node scripts/benchmark-launch.mjs --warmup native|projected, then --run-five-pairs. This starts real games; do not run while playing or compiling.");
  process.exit(process.argv[2] === "--help" ? 0 : 2);
}
const root = resolve(process.env.LGM_BENCH_DIR || "target/launch-benchmark");
const cli = resolve(process.env.LGM_BENCH_CLI || "target/release/lgm");
mkdirSync(root, {recursive:true});
const run = (command, args) => execFileSync(command, args, {encoding:"utf8", stdio:["ignore","pipe","pipe"]});
const sleep = ms => new Promise(resolve => setTimeout(resolve, ms));
const window = () => JSON.parse(run("hyprctl", ["-j", "clients"])).find(w => w.class === "steam_app_1091500");
const dispatch = expression => {
  const result = run("hyprctl", ["dispatch", expression]);
  if (!result.trim().startsWith("ok")) throw new Error(result);
};
const capture = async (file) => {
  const w = window(); if (!w) throw new Error("Cyberpunk window not found");
  // This explicit geometry is part of the template, not an arbitrary desktop.
  if (w.size[0] !== 3440 || w.size[1] !== 1440) throw new Error("Templates require 3440x1440 game geometry; recalibrate the crops for another resolution");
  const monitor = JSON.parse(run("hyprctl",["-j","monitors"])).find(m=>m.id===w.monitor);
  if (monitor?.activeWorkspace.id!==w.workspace.id) {
    dispatch(`hl.dsp.focus({workspace=${JSON.stringify(w.workspace.name)}})`);
    await sleep(500);
  }
  run("grim", ["-g", `${w.at[0]},${w.at[1]} ${w.size[0]}x${w.size[1]}`, file]);
};
const mask = (source, kind, destination) => run("magick", [source, "-crop", {menu:"250x260+680+530",intro:"400x60+2420+1200",title:"400x70+1520+1135"}[kind], "+repage", "-fx", "r>0.65 && g>0.15 && b<0.65 ? 1 : 0", destination]);
const distance = (a,b) => {
  const result=spawnSync("magick", ["compare", "-metric", "RMSE", a,b,"null:"], {encoding:"utf8"});
  if (result.status !== 0 && result.status !== 1) throw new Error(result.stderr);
  return Number(result.stderr.match(/\(([^)]+)\)/)?.[1]);
};
const assertIdle = () => {
  if (window()) throw new Error("An existing Cyberpunk window is open; exit it normally first");
  if (!run(cli,["session"]).includes("No active")) throw new Error("A projection is active; recover/deactivate it before benchmarking");
};
const launch = mode => {
  assertIdle();
  const started = performance.now();
  const child = spawn(mode === "native" ? "steam" : cli, mode === "native" ? ["-applaunch","1091500","--launcher-skip"] : ["launch"], {stdio:["ignore","pipe","pipe"]});
  child.stdout.on("data", data => process.stdout.write(data));
  child.stderr.on("data", data => process.stderr.write(data));
  child.on("error", error => { throw error; });
  return started;
};
const closeNormally = async () => {
  const w = window(); if (!w) throw new Error("Game disappeared before normal close");
  dispatch(`hl.dsp.window.close({window=${JSON.stringify("address:"+w.address)}})`);
  for (let i=0;i<120;i++) {
    await sleep(500);
    if (!window() && run(cli,["session"]).includes("No active")) { await sleep(5000); return; }
  }
  throw new Error("Game or projection did not clean up; stop and inspect. No force kill attempted.");
};

const warmup = process.argv[2] === "--warmup";
if (warmup) {
  const mode = process.argv[3]; if (!["native","projected"].includes(mode)) throw new Error("--warmup native|projected");
  launch(mode);
  console.log("Commands: capture, intro/title (visually confirmed PRESS SPACE screens), space, menu (visually confirmed MAIN MENU), close. Never send space after reaching the menu.");
  const input = createInterface({input:process.stdin});
  for await (const command of input) {
    if (command === "capture") { await capture(join(root, "current.png")); console.log(join(root, "current.png")); }
    if (["intro","title","menu"].includes(command)) {
      const path = join(root, `${mode}-${command}.png`); await capture(path);
      mask(path, command, join(root,`${mode}-${command}-mask.png`));
      console.log(`Retained ${command} template: ${path}`);
    }
    if (command === "space") {
      const w=window(); if (!w) throw new Error("No game window");
      dispatch(`hl.dsp.send_shortcut({mods="",key="space",window=${JSON.stringify("address:"+w.address)}})`);
    }
    if (command === "close") { await closeNormally(); input.close(); break; }
  }
} else {
  for (const mode of ["native","projected"]) for (const kind of ["intro","title","menu"]) {
    if (!existsSync(join(root,`${mode}-${kind}-mask.png`))) throw new Error("Visually confirm both warm-ups first");
  }
  const rows=[];
  for (let pair=1;pair<=5;pair++) {
    const modes=pair%2 ? ["native","projected"] : ["projected","native"];
    for (const mode of modes) {
      console.log(`Pair ${pair}/5: ${mode}`);
      const started=launch(mode); const pressed=new Set(); let previous=0; let result;
      while (performance.now()-started<180000) {
        await sleep(500); if (!window()) continue;
        const frame=join(root,`pair-${pair}-${mode}.png`); await capture(frame);
        const observed=performance.now()-started;
        const menu=join(root,"menu-mask.png"); mask(frame,"menu",menu);
        const menuDistance=distance(menu,join(root,`${mode}-menu-mask.png`));
        if (menuDistance < 0.08) {
          result={pair,mode,previousObservationSeconds:previous/1000,menuObservationSeconds:observed/1000,menuDistance,frame};
          break;
        }
        for (const kind of ["intro","title"]) if (!pressed.has(kind)) {
          const intro=join(root,`${kind}-mask.png`); mask(frame,kind,intro);
          if (distance(intro,join(root,`${mode}-${kind}-mask.png`))<0.10) {
            const w=window(); dispatch(`hl.dsp.send_shortcut({mods="",key="space",window=${JSON.stringify("address:"+w.address)}})`);
            pressed.add(kind);
          }
        }
        previous=observed;
      }
      if (!result) throw new Error("Menu detection timed out. Game left open for inspection; no menu clicks/force kill.");
      rows.push(result); writeFileSync(join(root,"measurements.json"),JSON.stringify({status:"incomplete",rows},null,2));
      console.log(JSON.stringify(result));
      await closeNormally();
      if (mode==="projected") writeFileSync(join(root,`pair-${pair}-report.json`),run(cli,["report"]));
    }
  }
  const median = values => values.sort((a,b)=>a-b)[2];
  const samples=mode=>rows.filter(r=>r.mode===mode);
  const native=median(samples("native").map(r=>r.menuObservationSeconds));
  const projected=median(samples("projected").map(r=>r.menuObservationSeconds));
  // Include polling uncertainty instead of rounding a borderline result green.
  const worstCase=100*(projected/median(samples("native").map(r=>r.previousObservationSeconds))-1);
  const result={status:"complete",cache:"warm, excluded calibration launches; existing shader cache retained",rows,nativeMedianSeconds:native,projectedMedianSeconds:projected,regressionPercent:100*(projected/native-1),worstCaseRegressionPercent:worstCase,budgetPercent:10,passed:worstCase<=10};
  writeFileSync(join(root,"measurements.json"),JSON.stringify(result,null,2)); console.log(JSON.stringify(result,null,2));
  if (!result.passed) process.exitCode=1;
}
