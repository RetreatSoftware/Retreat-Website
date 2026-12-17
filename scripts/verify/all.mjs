#!/usr/bin/env node
// Every check of Retreat-Website, in parallel lanes: THE gate list of this repository (the one place;
// CLAUDE.md points here instead of repeating it). The runner is the engine's shared
// `scripts/checks/run_checks.mjs`, pinned and fetched by `engine_runner.mjs`; its header lists every option.
//
//   node scripts/verify/all.mjs                          the automated tests (the check queue runs it)
//   node scripts/verify/all.mjs --fast [--verify home] [-- <cargo test args>]   while working
//   node scripts/verify/all.mjs --list                   the plan
//
// Each `scripts/verify/*.cmds` is a gate `verify:<stem>`: the built `retreat_site run-script <file>`,
// which starts a throwaway PostgreSQL and a local server and writes PNGs to target/snapshots/<name>.png.
// `browser:play_stage` (`play_stage.mjs`) drives a headless browser over the DevTools protocol through what
// `--screenshot` cannot show: the Play page's loading screen and fullscreen toggle (play_loading.png,
// play_fullscreen.png).
// No wasm32 gate: the website is a native server only (Retreat-Website/CLAUDE.md). No timing gates.

import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

import { WEBSITE_ROOT, engineScripts } from "./engine_runner.mjs";

const EXE = resolve(WEBSITE_ROOT, "target", "debug", process.platform === "win32" ? "retreat_site.exe" : "retreat_site");

export const WEBSITE_GATES = [
  { name: "fmt", pool: "tool", mode: "both", run: ["cargo", "fmt", "--all", "--check"] },
  { name: "build", pool: "cargo", uses: ["target-debug"], run: ["cargo", "build"] },
  { name: "test", pool: "cargo", mode: "both", uses: ["target-debug"], run: ["cargo", "test", "--workspace"], fastArgs: ["--workspace"] },
  { name: "clippy", pool: "cargo", mode: "both", uses: ["target-debug"], run: ["cargo", "clippy", "--workspace", "--all-targets", "--", "-D", "warnings"] },
  {
    each: { dir: "scripts/verify", suffix: ".cmds" },
    name: "verify:{stem}",
    pool: "native",
    needs: ["build"],
    run: [EXE, "run-script", "{file}"],
  },
  { name: "browser:play_stage", pool: "browser", needs: ["build"], run: ["node", "scripts/verify/play_stage.mjs"] },
];

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const runnerFile = join(engineScripts(), "checks", "run_checks.mjs");
  const { runChecks } = await import(pathToFileURL(runnerFile).href);
  const code = await runChecks({
    root: WEBSITE_ROOT,
    entries: WEBSITE_GATES,
    argv: process.argv.slice(2),
    title: "website checks",
    pictureFolders: ["target/snapshots"],
  });
  process.exit(code);
}
