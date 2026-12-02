// SPDX-License-Identifier: GPL-3.0-or-later
// Added to a fixture page by scripts/check-run.ps1, which serves the page
// from 127.0.0.1. It tells the driver where the page's targets are, and what
// each click, double click and right click hit. Nothing is drawn or changed
// on the page, so a click leaves the screen as it was, and the browser's
// own menu never opens.

"use strict";

(() => {
  const truth = JSON.parse(document.getElementById("truth").textContent);
  // Boxes are in the page's physical pixels, from its top left.
  const targets = truth.elements
    .filter(e => e.type !== "document" && e.type !== "text")
    .map((e, i) => ({ i, type: e.type, x: e.x, y: e.y, w: e.w, h: e.h }));

  const post = (path, data) =>
    fetch(path, { method: "POST", body: JSON.stringify(data), keepalive: true }).catch(() => {});

  const tell = () => post("/targets", {
    page: truth.page,
    dpr: devicePixelRatio,
    viewport: { w: innerWidth, h: innerHeight },
    targets,
  });
  tell();
  // The window was moved or resized: the viewport, again.
  let soon = 0;
  addEventListener("resize", () => {
    clearTimeout(soon);
    soon = setTimeout(tell, 100);
  });

  // The smallest target the point is in, or -1.
  function hit(ev) {
    const x = ev.clientX * devicePixelRatio, y = ev.clientY * devicePixelRatio;
    let best = -1, area = Infinity;
    for (const t of targets) {
      if (x >= t.x && x < t.x + t.w && y >= t.y && y < t.y + t.h && t.w * t.h < area) {
        best = t.i;
        area = t.w * t.h;
      }
    }
    return best;
  }

  function report(ev) {
    ev.preventDefault();
    post("/event", {
      page: truth.page,
      kind: ev.type,
      button: ev.button,
      detail: ev.detail,
      x: ev.clientX,
      y: ev.clientY,
      hit: hit(ev),
      t: performance.now(),
    });
  }
  for (const kind of ["click", "dblclick", "contextmenu"]) {
    addEventListener(kind, report, { capture: true });
  }

  // Moved to a monitor of another scale: draw again at the new one, and
  // tell the driver the new boxes.
  matchMedia(`(resolution: ${devicePixelRatio}dppx)`)
    .addEventListener("change", () => location.reload(), { once: true });
})();
