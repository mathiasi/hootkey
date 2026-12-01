// SPDX-License-Identifier: GPL-3.0-or-later
// Shared by the fixture pages: the theme from the query string, and the
// page's truth written into <script id="truth">, which headless Chrome's
// --dump-dom prints. Boxes are in physical pixels.

"use strict";

const params = new URLSearchParams(location.search);
const theme = params.get("theme") === "dark" ? "dark" : "light";
document.documentElement.dataset.theme = theme;

const palette = {
  light: {
    bg: "#ffffff", panel: "#f3f3f3", text: "#1f1f1f", muted: "#5f5f5f",
    border: "#c8c8c8", accent: "#2563eb", onAccent: "#ffffff", danger: "#c62828",
    view0: "#dfe6ee", view1: "#8a9bb0",
  },
  dark: {
    bg: "#1e1e1e", panel: "#252526", text: "#e6e6e6", muted: "#a0a0a0",
    border: "#4a4a4a", accent: "#3b82f6", onAccent: "#ffffff", danger: "#ef5350",
    view0: "#3a4048", view1: "#15181c",
  },
}[theme];

function physical(r) {
  const d = devicePixelRatio;
  const x0 = Math.round(r.x * d), y0 = Math.round(r.y * d);
  const x1 = Math.round((r.x + r.w) * d), y1 = Math.round((r.y + r.h) * d);
  return { x: x0, y: y0, w: x1 - x0, h: y1 - y0 };
}

// Pages are 1280 × 800 whatever the window: headless Chrome's --dump-dom
// gives a smaller viewport than its --screenshot.
const PAGE = { w: 1280, h: 800 };

function writeTruth(page, boxes) {
  const d = devicePixelRatio;
  const truth = {
    page, theme, dpr: d,
    width: Math.round(PAGE.w * d), height: Math.round(PAGE.h * d),
    elements: boxes.filter(b => b.w > 0 && b.h > 0),
  };
  const s = document.createElement("script");
  s.type = "application/json";
  s.id = "truth";
  s.textContent = JSON.stringify(truth);
  document.body.appendChild(s);
}
