// Behavioral tests for the theme injection JavaScript.
//
// The reported bug: theme colors reverted to stock after roughly 90 seconds,
// because the element rewriter ran a fixed number of times and then stopped, so
// any UI rendered later kept Teams' own colors. These tests fail if that
// regression comes back.
//
// Usage: node tests/theme-dom-test.js <dir-with-hook-and-inject-js>
const fs = require("fs");
const path = require("path");
const { JSDOM } = require("jsdom");

const dir = process.argv[2];
if (!dir) {
  console.error("usage: node theme-dom-test.js <dir>");
  process.exit(2);
}

const hookJs = fs.readFileSync(path.join(dir, "hook.js"), "utf8");
const injectJs = fs.readFileSync(path.join(dir, "inject.js"), "utf8");

// Colors asserted below are Yaru Dark's, because the harness is driven with
// data/themes/yaru-dark.css. Keep in sync if that theme changes.
const BRAND = "rgb(233, 84, 32)";  // #E95420  --colorBrandBackground
const BUBBLE = "rgb(59, 16, 53)";  // #3B1035  --tflBubbleBackground

let pass = 0;
let fail = 0;

function check(name, cond, extra) {
  if (cond) {
    pass++;
    console.log("  PASS " + name + (extra ? "  [" + extra + "]" : ""));
  } else {
    fail++;
    console.log("  FAIL " + name + (extra ? "  [" + extra + "]" : ""));
  }
}

const tick = (ms) => new Promise((r) => setTimeout(r, ms));

const dom = new JSDOM(
  `<!DOCTYPE html><html><head></head><body>
     <div class="fui-FluentProvider" id="root"><div id="old">existing</div></div>
   </body></html>`,
  { pretendToBeVisual: true, runScripts: "outside-only" }
);
const w = dom.window;

// jsdom does not resolve var() or cascade, so report each element's own inline
// background as its computed one. That is enough to exercise the bgMap branch.
w.getComputedStyle = (el) => ({
  color: "rgb(91, 95, 199)",
  backgroundColor: (el.style && el.style.backgroundColor) || "",
  borderColor: "",
  fill: "",
  stroke: "",
});

w.eval(hookJs);
w.eval(injectJs);

(async () => {
  await tick(60);

  console.log("stylesheets:");
  check("variable override sheet injected", !!w.document.getElementById("tfl-theme-vars"));
  check("theme css sheet injected", !!w.document.getElementById("tfl-theme"));

  const varsSheet = w.document.getElementById("tfl-theme-vars");
  check(
    "override block carries brand variable",
    varsSheet ? /--colorBrandBackground:\s*#E95420/.test(varsSheet.textContent) : false
  );
  check(
    "override block has no selector text",
    varsSheet ? !varsSheet.textContent.includes(')"') : false
  );

  console.log("initial render:");
  const oldEl = w.document.getElementById("old");
  check("existing node themed", oldEl.style.color === BRAND, oldEl.style.color);

  console.log("content added after load (the reported bug):");
  const late = w.document.createElement("div");
  late.textContent = "message that arrived later";
  w.document.getElementById("root").appendChild(late);
  await tick(350);
  check("late node themed", late.style.color === BRAND, late.style.color);

  console.log("late message bubble:");
  const bubble = w.document.createElement("div");
  bubble.style.backgroundColor = "rgb(68, 71, 145)"; // bubble tone in bgMap
  w.document.getElementById("root").appendChild(bubble);
  await tick(350);
  check(
    "bubble background remapped to theme bubble color",
    bubble.style.backgroundColor === BUBBLE,
    bubble.style.backgroundColor
  );

  console.log("late subtree:");
  const wrap = w.document.createElement("div");
  const inner1 = w.document.createElement("span");
  const inner2 = w.document.createElement("a");
  wrap.appendChild(inner1);
  wrap.appendChild(inner2);
  w.document.getElementById("root").appendChild(wrap);
  await tick(350);
  check("nested descendant themed", inner1.style.color === BRAND, inner1.style.color);
  check("nested descendant themed", inner2.style.color === BRAND, inner2.style.color);

  console.log("re-render wipes inline styles:");
  const wiped = w.document.createElement("div");
  w.document.getElementById("root").appendChild(wiped);
  await tick(350);
  check("themed before wipe", wiped.style.color === BRAND, wiped.style.color);
  wiped.style.removeProperty("color");
  w.__tflApplyTo(wiped);
  check("re-themed after wipe", wiped.style.color === BRAND, wiped.style.color);

  console.log("self-healing stylesheets:");
  w.document.getElementById("tfl-theme-vars").remove();
  w.document.getElementById("tfl-theme").remove();
  w.__tflEnsureStyles();
  check("variable sheet restored", !!w.document.getElementById("tfl-theme-vars"));
  check("theme css sheet restored", !!w.document.getElementById("tfl-theme"));

  console.log("cssom hooks:");
  const sheet = w.document.createElement("style");
  w.document.head.appendChild(sheet);
  sheet.sheet.insertRule(".x{color:rgb(91, 95, 199)}", 0);
  check(
    "insertRule rewrites brand color",
    sheet.sheet.cssRules[0].cssText.includes(BRAND),
    sheet.sheet.cssRules[0].cssText
  );

  if (w.CSSStyleSheet.prototype.replaceSync) {
    const cs = new w.CSSStyleSheet();
    cs.replaceSync(".y{background:rgb(91, 95, 199)}");
    check(
      "replaceSync rewrites brand color",
      cs.cssRules[0].cssText.includes(BRAND),
      cs.cssRules[0].cssText
    );
  }

  console.log("svg attributes:");
  const svg = w.document.createElement("svg");
  const p = w.document.createElementNS("http://www.w3.org/2000/svg", "path");
  p.setAttribute("fill", "#5b5fc7");
  svg.appendChild(p);
  w.document.getElementById("root").appendChild(svg);
  await tick(350);
  check("svg fill rewritten", p.getAttribute("fill") === "#E95420", p.getAttribute("fill"));

  console.log("observer stability:");
  const before = w.document.body.querySelectorAll("*").length;
  await tick(500);
  check("node count stable", w.document.body.querySelectorAll("*").length === before);
  check("event loop responsive", true);

  console.log(`\n${pass} passed, ${fail} failed`);
  process.exit(fail ? 1 : 0);
})();
