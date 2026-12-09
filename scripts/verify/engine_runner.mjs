// Where the shared check runner (`scripts/checks/run_checks.mjs` of Retreat-Engine-3D) comes from.
//
// The website does not depend on the engine through Cargo, so it pins the engine commit here instead
// (as Dungeon-Crawler pins it through Cargo.lock). The first run fetches only `scripts/checks/` of that
// commit into `target/engine-runner/<first 12 of commit>/` (a shallow sparse git fetch from the public repository);
// later runs reuse it. This works in the check queue's own clone too, which has no sibling folders.
// To take a newer runner: set ENGINE_RUNNER_COMMIT to a pushed engine commit that has it.
// To try an unpushed runner: set RETREAT_ENGINE_SCRIPTS to an engine checkout's `scripts` folder.

import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

/** This repository's root; every script here runs from it. */
export const WEBSITE_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");
export const ENGINE_REPOSITORY = "https://github.com/RetreatSoftware/Retreat-Engine-3D.git";
export const ENGINE_RUNNER_COMMIT = "458b4e5a9d8d023f1456caa52be8b340933e1f4c";

/** The engine `scripts` folder holding `checks/run_checks.mjs`. */
export function engineScripts() {
  const override = process.env.RETREAT_ENGINE_SCRIPTS;
  if (override) {
    console.log(`website checks: using the engine runner in ${override} (RETREAT_ENGINE_SCRIPTS), not the pinned one`);
    return override;
  }
  // A short folder name: the check queue's clone already sits in a long path, and git's object paths
  // under it once passed Windows' 260-character limit ("Filename too long", 2026-12-09).
  const checkout = join(WEBSITE_ROOT, "target", "engine-runner", ENGINE_RUNNER_COMMIT.slice(0, 12));
  const scripts = join(checkout, "scripts");
  if (existsSync(join(scripts, "checks", "run_checks.mjs"))) return scripts;
  console.log(`website checks: fetching scripts/checks of engine ${ENGINE_RUNNER_COMMIT.slice(0, 7)} into ${checkout}`);
  rmSync(checkout, { recursive: true, force: true });
  mkdirSync(checkout, { recursive: true });
  const git = (...args) => execFileSync("git", ["-c", "core.longpaths=true", ...args], { cwd: checkout, stdio: ["ignore", "ignore", "inherit"] });
  try {
    git("init", "-q");
    git("remote", "add", "origin", ENGINE_REPOSITORY);
    git("sparse-checkout", "set", "--no-cone", "/scripts/checks/");
    git("fetch", "-q", "--depth", "1", "origin", ENGINE_RUNNER_COMMIT);
    git("checkout", "-q", "FETCH_HEAD");
  } catch (error) {
    rmSync(checkout, { recursive: true, force: true });
    throw new Error(`cannot fetch the engine check runner ${ENGINE_RUNNER_COMMIT} from ${ENGINE_REPOSITORY}: ${error.message}. Check the network, or set RETREAT_ENGINE_SCRIPTS.`);
  }
  if (!existsSync(join(scripts, "checks", "run_checks.mjs"))) {
    throw new Error(`engine commit ${ENGINE_RUNNER_COMMIT} has no scripts/checks/run_checks.mjs; pin a newer commit in scripts/verify/engine_runner.mjs`);
  }
  return scripts;
}
