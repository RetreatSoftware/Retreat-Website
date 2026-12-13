#!/usr/bin/env node
// Browser check of the Play page stage (gate `browser:play_stage` in all.mjs): the placeholder loading
// screen and the fullscreen toggle, both driven by `assets/play.js`, which `--screenshot` snapshots cannot
// exercise (the frame loads before the picture, and fullscreen needs a user gesture).
//
//   node scripts/verify/play_stage.mjs      (after `cargo build`)
//
// It starts `retreat_site serve-throwaway` (throwaway PostgreSQL, seeded games), a headless Chrome or Edge
// (RETREAT_BROWSER, else the usual install paths) with a fresh profile, and drives it over the DevTools
// protocol like a player: sign up, open the arena page, press Play.
//   1. The game build's request is held: the stage must show the loading screen   -> play_loading.png
//   2. The request is let through: the loading screen must go away once the frame has loaded.
//   3. A click on Fullscreen (a user gesture) must put the stage in fullscreen,
//      relabel the button and give the frame the screen's height              -> play_fullscreen.png
//   4. A second click must leave fullscreen and restore the label.
// PNGs go to target/snapshots/ (open them). The browser and its profile are removed on success, failure and
// timeout; the site is stopped by closing its stdin, so its throwaway database is deleted too.

import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const WEBSITE_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..", "..");
const EXE = resolve(WEBSITE_ROOT, "target", "debug", process.platform === "win32" ? "retreat_site.exe" : "retreat_site");
const SNAPSHOTS = resolve(WEBSITE_ROOT, "target", "snapshots");
const TIMEOUT_MS = 120_000;
// Apart from the check's own time: starting a throwaway PostgreSQL took over 120 s on a busy PC.
const SITE_START_TIMEOUT_MS = 600_000;
const WINDOW = { width: 1280, height: 800 };
// The same candidates as `browser_snapshot.rs`.
const BROWSER_CANDIDATES = [
  "C:/Program Files/Google/Chrome/Application/chrome.exe",
  "C:/Program Files (x86)/Google/Chrome/Application/chrome.exe",
  "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
  "C:/Program Files/Microsoft/Edge/Application/msedge.exe",
  "/usr/bin/google-chrome",
  "/usr/bin/google-chrome-stable",
  "/usr/bin/chromium",
  "/usr/bin/chromium-browser",
];

const sleep = (ms) => new Promise((done) => setTimeout(done, ms));

function fail(message) {
  throw new Error(`play_stage: ${message}`);
}

function findBrowser() {
  if (process.env.RETREAT_BROWSER) {
    if (!existsSync(process.env.RETREAT_BROWSER)) fail(`RETREAT_BROWSER is ${process.env.RETREAT_BROWSER} but no such file exists`);
    return process.env.RETREAT_BROWSER;
  }
  const found = BROWSER_CANDIDATES.find((path) => existsSync(path));
  if (!found) fail(`no Chrome or Edge found (looked in: ${BROWSER_CANDIDATES.join(", ")}). Install Chrome or set RETREAT_BROWSER.`);
  return found;
}

/** Starts `retreat_site serve-throwaway` and resolves its base URL. */
function startSite() {
  if (!existsSync(EXE)) fail(`${EXE} is missing; run cargo build first`);
  const site = spawn(EXE, ["serve-throwaway"], { stdio: ["pipe", "pipe", "inherit"] });
  const url = new Promise((resolveUrl, reject) => {
    let text = "";
    site.stdout.on("data", (chunk) => {
      text += chunk;
      const match = text.match(/serve-throwaway: listening on (http:\/\/\S+)/);
      if (match) resolveUrl(match[1]);
    });
    site.on("exit", (code) => reject(new Error(`play_stage: retreat_site serve-throwaway exited with ${code} before listening`)));
  });
  return { site, url };
}

/** Stops the site by closing its stdin and waits for it (so its throwaway database is deleted). */
async function stopSite(site) {
  if (site.exitCode !== null) return;
  const exited = new Promise((done) => site.on("exit", done));
  site.stdin.end();
  await Promise.race([exited, sleep(15_000)]);
  if (site.exitCode === null) site.kill();
}

/** Launches the browser with remote debugging on a free port; resolves its DevTools page WebSocket URL. */
async function startBrowser(profile) {
  const browser = spawn(findBrowser(), [
    "--headless=new",
    "--remote-debugging-port=0",
    `--user-data-dir=${profile}`,
    `--window-size=${WINDOW.width},${WINDOW.height}`,
    "--no-first-run",
    "--no-default-browser-check",
    "about:blank",
  ], { stdio: "ignore" });
  const portFile = join(profile, "DevToolsActivePort");
  // The browser may still hold the file while writing it (EBUSY), so read until it gives a port.
  let port = "";
  await waitUntil("the browser's DevTools port", () => {
    try {
      port = readFileSync(portFile, "utf8").split("\n")[0].trim();
    } catch {
      port = "";
    }
    return port !== "";
  }, 60_000);
  const targets = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
  const page = targets.find((target) => target.type === "page");
  if (!page) fail("the browser has no page target");
  return { browser, pageSocketUrl: page.webSocketDebuggerUrl };
}

/** A minimal DevTools protocol client: `send` resolves a command's result, `waitFor` an event. */
async function connect(socketUrl) {
  const socket = new WebSocket(socketUrl);
  await new Promise((done, reject) => {
    socket.addEventListener("open", done);
    socket.addEventListener("error", () => reject(new Error("play_stage: cannot connect to the browser's DevTools")));
  });
  let nextId = 0;
  const pending = new Map();
  const listeners = [];
  socket.addEventListener("message", (event) => {
    const message = JSON.parse(event.data);
    if (message.id && pending.has(message.id)) {
      const { done, method } = pending.get(message.id);
      pending.delete(message.id);
      if (message.error) done(Promise.reject(new Error(`play_stage: ${method} failed: ${message.error.message}`)));
      else done(message.result);
    } else if (message.method) {
      for (const listener of [...listeners]) listener(message);
    }
  });
  const send = (method, params = {}) => new Promise((done) => {
    const id = ++nextId;
    pending.set(id, { done, method });
    socket.send(JSON.stringify({ id, method, params }));
  });
  const on = (listener) => listeners.push(listener);
  const evaluate = async (expression, userGesture = false) => {
    const answer = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true, userGesture });
    if (answer.exceptionDetails) fail(`page script failed: ${answer.exceptionDetails.exception?.description ?? answer.exceptionDetails.text}`);
    return answer.result.value;
  };
  return { socket, send, on, evaluate };
}

async function waitUntil(what, check, timeoutMs = 15_000) {
  const end = Date.now() + timeoutMs;
  while (Date.now() < end) {
    if (await check()) return;
    await sleep(100);
  }
  fail(`timed out after ${timeoutMs / 1000} s waiting for ${what}`);
}

async function screenshot(page, name) {
  const { data } = await page.send("Page.captureScreenshot", { format: "png" });
  mkdirSync(SNAPSHOTS, { recursive: true });
  const path = join(SNAPSHOTS, `${name}.png`);
  writeFileSync(path, Buffer.from(data, "base64"));
  console.log(`play_stage: wrote ${path} (open it and look at it)`);
}

const STAGE_STATE = `(() => {
  const stage = document.querySelector('[data-play-stage]');
  if (!stage) return null;
  const button = stage.querySelector('[data-play-fullscreen]');
  return {
    loading: stage.classList.contains('play-stage--loading'),
    busy: stage.getAttribute('aria-busy'),
    overlay: getComputedStyle(stage.querySelector('[data-play-loading]')).display,
    overlayText: stage.querySelector('[data-play-loading]').textContent,
    fullscreen: document.fullscreenElement === stage,
    label: button.textContent,
    pressed: button.getAttribute('aria-pressed'),
    frameHeight: Math.round(stage.querySelector('[data-play-frame]').getBoundingClientRect().height),
    viewportHeight: innerHeight,
  };
})()`;

async function check(page, base) {
  const origin = new URL(base).origin;
  // Headless Chrome refuses fullscreen unless the permission is granted (`allowWithoutGesture` is the only
  // form it accepts); the click below still sends a real user gesture, as a player's would.
  await page.send("Browser.setPermission", { permission: { name: "fullscreen", allowWithoutGesture: true }, setting: "granted", origin });
  await page.send("Page.enable");
  await page.send("Page.navigate", { url: `${base}/` });
  await waitUntil("the home page", async () => (await page.evaluate("document.readyState")) === "complete");
  console.log(`play_stage: browser renderer: ${await page.evaluate(`(() => { const gl = document.createElement('canvas').getContext('webgl'); const info = gl && gl.getExtension('WEBGL_debug_renderer_info'); return info ? gl.getParameter(info.UNMASKED_RENDERER_WEBGL) : 'unknown'; })()`)}`);
  const signup = await page.evaluate(`(async () => {
    const session = await fetch('/api/v1/session').then((r) => r.json());
    const answer = await fetch('/api/v1/commands', { method: 'POST', headers: { 'content-type': 'application/json', 'x-retreat-csrf': session.csrf_token },
      body: JSON.stringify({ line: 'site.account.signup stage@example.test StageTester stage-password-1' }) });
    return answer.status;
  })()`);
  if (signup !== 200) fail(`signing up answered ${signup}, expected 200`);

  await page.send("Page.navigate", { url: `${base}/games/arena` });
  await waitUntil("the arena game page", async () => (await page.evaluate("!!document.querySelector('form[action$=\"/play\"]')")) === true);

  // 1. Hold the game build's request: the stage must show the loading screen.
  const held = [];
  page.on((message) => { if (message.method === "Fetch.requestPaused") held.push(message.params.requestId); });
  await page.send("Fetch.enable", { patterns: [{ urlPattern: "*/builds/*", requestStage: "Request" }] });
  await page.evaluate(`document.querySelector('form[action$="/play"]').submit()`);
  await waitUntil("the game build request (held)", async () => held.length > 0);
  await waitUntil("the Play page stage", async () => (await page.evaluate(STAGE_STATE)) !== null);
  await sleep(300); // let the overlay's spinner draw
  const loading = await page.evaluate(STAGE_STATE);
  if (!loading.loading || loading.busy !== "true" || loading.overlay !== "flex") fail(`while the build loads the loading screen must show: ${JSON.stringify(loading)}`);
  if (!loading.overlayText.includes("Loading Arena")) fail(`the loading screen must say "Loading Arena": ${JSON.stringify(loading)}`);
  await screenshot(page, "play_loading");

  // 2. Let the build through: the loading screen must go away.
  for (const requestId of held.splice(0)) await page.send("Fetch.continueRequest", { requestId });
  await page.send("Fetch.disable");
  await waitUntil("the loading screen to hide after the frame loaded", async () => {
    const state = await page.evaluate(STAGE_STATE);
    return !state.loading && state.overlay === "none" && state.busy === "false";
  });

  // 3. Fullscreen on (a click is a user gesture).
  const before = await page.evaluate(STAGE_STATE);
  if (before.fullscreen || before.label !== "Fullscreen" || before.pressed !== "false") fail(`before the click: ${JSON.stringify(before)}`);
  await page.evaluate(`document.querySelector('[data-play-fullscreen]').click()`, true);
  await waitUntil("the stage to be fullscreen", async () => (await page.evaluate(STAGE_STATE)).fullscreen);
  await sleep(300);
  const full = await page.evaluate(STAGE_STATE);
  if (full.label !== "Exit fullscreen" || full.pressed !== "true") fail(`in fullscreen the button must offer to exit: ${JSON.stringify(full)}`);
  if (full.frameHeight < full.viewportHeight * 0.8) fail(`in fullscreen the frame must fill the screen above the toolbar: ${JSON.stringify(full)}`);
  await screenshot(page, "play_fullscreen");

  // 4. Fullscreen off.
  await page.evaluate(`document.querySelector('[data-play-fullscreen]').click()`, true);
  await waitUntil("the stage to leave fullscreen", async () => !(await page.evaluate(STAGE_STATE)).fullscreen);
  const after = await page.evaluate(STAGE_STATE);
  if (after.label !== "Fullscreen" || after.pressed !== "false") fail(`after leaving fullscreen: ${JSON.stringify(after)}`);
}

async function main() {
  const { site, url } = startSite();
  const profile = mkdtempSync(join(tmpdir(), "retreat-play-stage-"));
  let browser = null;
  let page = null;
  const giveUpAfter = (ms, what) => setTimeout(() => {
    console.error(`play_stage: ${what} timed out after ${ms / 1000} s`);
    process.exitCode = 1;
    cleanup().finally(() => process.exit(1));
  }, ms);
  let timer = giveUpAfter(SITE_START_TIMEOUT_MS, "starting the site");
  async function cleanup() {
    try { page?.socket.close(); } catch { /* already closed */ }
    if (browser && browser.exitCode === null) {
      const exited = new Promise((done) => browser.on("exit", done));
      browser.kill();
      await Promise.race([exited, sleep(5_000)]);
    }
    for (let i = 0; i < 20; i++) {
      try { rmSync(profile, { recursive: true, force: true }); break; } catch { await sleep(250); }
    }
    await stopSite(site);
  }
  try {
    const base = await url;
    console.log(`play_stage: site at ${base}`);
    clearTimeout(timer);
    timer = giveUpAfter(TIMEOUT_MS, "the check");
    const started = await startBrowser(profile);
    browser = started.browser;
    page = await connect(started.pageSocketUrl);
    await check(page, base);
    console.log("play_stage: passed (loading screen shown while the build loads, hidden after; fullscreen on and off)");
  } catch (error) {
    console.error(error.message);
    process.exitCode = 1;
  } finally {
    clearTimeout(timer);
    await cleanup();
  }
}

await main();
