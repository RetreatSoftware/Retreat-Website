// The Play page's script (served at /assets/play.js, rendered by game_pages::render_play_page).
// 1. Loading screen: the stage starts with `play-stage--loading`, which shows the placeholder loading
//    overlay over the game frame; the frame's `load` event removes it. A build that loads more after its
//    page (e.g. a large WASM game) can keep its own loading screen inside the frame.
// 2. Fullscreen: the button with `data-play-fullscreen` puts the whole stage (frame and toolbar) in
//    fullscreen and back, and its label follows the real state (`fullscreenchange`, so Esc is handled too).
//    Browsers only allow fullscreen from a user gesture, so this is a button and not a site command.
(function () {
  "use strict";
  const stage = document.querySelector("[data-play-stage]");
  if (!stage) {
    return;
  }
  const frame = stage.querySelector("[data-play-frame]");
  const button = stage.querySelector("[data-play-fullscreen]");

  function showLoaded() {
    stage.classList.remove("play-stage--loading");
    stage.setAttribute("aria-busy", "false");
  }

  frame.addEventListener("load", showLoaded);
  // The frame may have finished before this deferred script ran (same-origin builds only; a cross-origin
  // frame throws here and its `load` event is still to come).
  try {
    const doc = frame.contentDocument;
    if (doc && doc.readyState === "complete" && doc.URL !== "about:blank") {
      showLoaded();
    }
  } catch (_crossOrigin) {
    // Wait for the load event.
  }

  function isFullscreen() {
    return document.fullscreenElement === stage;
  }

  function showFullscreenState() {
    const on = isFullscreen();
    button.setAttribute("aria-pressed", on ? "true" : "false");
    button.textContent = on ? button.dataset.labelExit : button.dataset.labelEnter;
  }

  button.addEventListener("click", function () {
    const change = isFullscreen() ? document.exitFullscreen() : stage.requestFullscreen();
    change
      .catch(function (error) {
        console.error("Play page: the fullscreen toggle failed: " + error.message);
      })
      .finally(function () {
        // Give keyboard input back to the game.
        frame.focus();
      });
  });
  document.addEventListener("fullscreenchange", showFullscreenState);
  if (!document.fullscreenEnabled) {
    button.disabled = true;
    button.title = "This browser does not allow fullscreen here";
  }
  showFullscreenState();
})();
