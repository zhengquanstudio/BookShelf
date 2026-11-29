/* T16: page_frame.js 纯逻辑单测（Node 运行，不依赖浏览器）。
 * 运行：node tests/test_page_frame.js   （退出码 0 = 全绿）
 */
"use strict";

const assert = require("node:assert");
const path = require("node:path");

const BSPageFrame = require(path.join(
  __dirname,
  "..",
  "app",
  "reader",
  "assets",
  "page_frame.js"
));

let passed = 0;
function test(name, fn) {
  fn();
  passed += 1;
  console.log("ok - " + name);
}

const vp = (w, h) => ({ width: w, height: h });

test("default epub: page width pinned to page_width (560) on wide viewport", () => {
  const prefs = { page_width: 560, max_column_width: 920 };
  const f = BSPageFrame.computeFrame(vp(2400, 900), prefs, "epub");
  assert.strictEqual(f.width, 560);
  assert.strictEqual(f.fixed, true);
  // 视口继续变宽 → 页宽不动（固定页框，不被拉长）
  const f2 = BSPageFrame.computeFrame(vp(4000, 900), prefs, "epub");
  assert.strictEqual(f2.width, 560);
});

test("fluid (fixed_page_width=false) widens up to max_column_width", () => {
  const prefs = {
    page_width: 560,
    max_column_width: 920,
    fixed_page_width: false,
    margin_left: 56,
    margin_right: 56,
  };
  const f = BSPageFrame.computeFrame(vp(2400, 900), prefs, "epub");
  assert.strictEqual(f.fixed, false);
  // R05：流式也受 560 页宽上限约束，不再放宽到 920。
  assert.strictEqual(f.width, 560);
  assert.strictEqual(f.widthCap, 560);
});

test("fluid shrinks to fit a narrow viewport", () => {
  const prefs = {
    page_width: 560,
    max_column_width: 920,
    fixed_page_width: false,
    margin_left: 0,
    margin_right: 0,
  };
  const f = BSPageFrame.computeFrame(vp(600, 900), prefs, "epub");
  // R05：高度比例上限先于可用宽度收敛，页宽钉到 560。
  assert.strictEqual(f.width, 560);
});

test("page height follows viewport height (fixed frame, not content)", () => {
  assert.strictEqual(BSPageFrame.computeFrame(vp(800, 700), {}, "epub").height, 700);
  assert.strictEqual(BSPageFrame.computeFrame(vp(800, 1200), {}, "epub").height, 1200);
});

test("height falls back to 640 when viewport missing", () => {
  assert.strictEqual(BSPageFrame.computeFrame(vp(800, 0), {}, "epub").height, 640);
});

test("width never drops below 320", () => {
  const f = BSPageFrame.computeFrame(vp(100, 100), { page_width: 560 }, "epub");
  assert.ok(f.width >= 320);
});

test("spread activates with enough width, deactivates when narrow", () => {
  const prefs = {
    page_mode: "spread",
    page_width: 560,
    max_column_width: 920,
    margin_left: 0,
    margin_right: 0,
  };
  const wide = BSPageFrame.computeFrame(vp(2400, 900), prefs, "epub");
  assert.strictEqual(wide.spread, true);
  assert.strictEqual(wide.maxColumnCount, 2);
  const narrow = BSPageFrame.computeFrame(vp(800, 900), prefs, "epub");
  assert.strictEqual(narrow.spread, false);
  assert.strictEqual(narrow.maxColumnCount, 1);
});

test("PDF keeps max_column_width cap and ignores the fixed flag", () => {
  const f = BSPageFrame.computeFrame(
    vp(2400, 900),
    { max_column_width: 920, fixed_page_width: false },
    "pdf"
  );
  assert.strictEqual(f.width, 920);
  assert.strictEqual(f.fixed, false);
});

test("missing prefs falls back to defaults (560 / 920)", () => {
  const f = BSPageFrame.computeFrame(vp(2400, 900), undefined, "epub");
  assert.strictEqual(f.desired, 560);
  assert.strictEqual(f.width, 560);
});

test("fixed_page_width string 'false' is treated as fluid", () => {
  const prefs = { fixed_page_width: "false", margin_left: 0, margin_right: 0 };
  const f = BSPageFrame.computeFrame(vp(2400, 900), prefs, "epub");
  assert.strictEqual(f.fixed, false);
  // R05：流式也受 560 页宽上限约束，不再放宽到 920。
  assert.strictEqual(f.width, 560);
  assert.strictEqual(f.widthCap, 560);
});

test("R05: 1366x768 falls back to single page and reports frame metrics", () => {
  const f = BSPageFrame.computeFrame(vp(1366, 768), { page_mode: "spread" }, "epub");
  assert.strictEqual(f.spread, false);
  assert.strictEqual(f.maxColumnCount, 1);
  assert.strictEqual(f.gap, 24);
  assert.strictEqual(f.limitH, 654);
  assert.strictEqual(f.width, 490);
  assert.strictEqual(f.frameWidth, 490);
});

test("R05: 1600x900 activates spread with 24px gap and 560px pages", () => {
  const f = BSPageFrame.computeFrame(vp(1600, 900), { page_mode: "spread" }, "epub");
  assert.strictEqual(f.spread, true);
  assert.strictEqual(f.maxColumnCount, 2);
  assert.strictEqual(f.width, 560);
  assert.strictEqual(f.frameWidth, 1144);
  assert.strictEqual(f.gap, 24);
});

test("R05: ultra tall viewport does not expand page width beyond 560", () => {
  const f = BSPageFrame.computeFrame(vp(2400, 2000), { page_mode: "spread" }, "epub");
  assert.strictEqual(f.spread, true);
  assert.strictEqual(f.width, 560);
  assert.strictEqual(f.frameWidth, 1144);
  assert.ok(f.limitH > f.width);
});

console.log("\n" + passed + " tests passed");
