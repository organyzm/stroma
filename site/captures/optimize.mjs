// SPDX-License-Identifier: AGPL-3.0-or-later
// The raw screenshots (site/img/raw/*.png, not committed) to what the site serves, encoded as WebP by the system's
// Chromium (canvas): site/img/<name>.full.webp (the whole screen), site/img/<name>.webp (the part a page shows, a crop of
// the screen named in CROPS below, or the whole screen) and site/img/thumb/<name>.webp (that part, 560 px wide). Sizes
// in site/img/sizes.json; captures.json copied next to them. No pixel is changed but by cropping and scaling.
import fs from "node:fs";
import path from "node:path";
import { chromium } from "playwright-core";
import { loadEnv } from "./env.mjs";

const env = loadEnv();
const RAW = process.argv[2] || path.join(env.root, "site/img/raw");
const IMG = path.join(env.root, "site/img");
fs.mkdirSync(path.join(IMG, "thumb"), { recursive: true });
// [x, y, width, height] in the screen's pixels (Element at 1600 x 1000): the part each page shows; the whole screen is a
// click away. The timeline of a room starts at x = 540 (space panel and room list on its left).
const TIMELINE_END = (top, left = 540) => [left, top, 1600 - left, 1000 - top];
const WIDGETS = [540, 50, 1060, 480];
const CROPS = {
  "forge-emoji-element": [880, 0, 720, 820],
  "forge-device-confirm": TIMELINE_END(520, 440),
  "nesting-element": [0, 0, 1150, 600],
  "nesting-tree-command": TIMELINE_END(330),
  "permissions-tom": WIDGETS,
  "permissions-dupont": WIDGETS,
  "approval-tom-asks": TIMELINE_END(560),
  "approval-lea-asked": TIMELINE_END(520),
  "approval-lea-approved": TIMELINE_END(480),
  "approval-tom-done": TIMELINE_END(560),
  "actions-journal": TIMELINE_END(560),
  "moves-command": TIMELINE_END(560),
  "moves-after-lea": [0, 0, 1150, 600],
  "moves-tree-after": TIMELINE_END(300),
  "moves-after-tom": [0, 0, 1400, 600],
  "agents-delegate-ask": TIMELINE_END(420),
  "agents-delegate": TIMELINE_END(420),
  "agents-held": TIMELINE_END(520),
  "agents-room": WIDGETS,
};
const browser = await chromium.launch({ executablePath: process.env.CHROMIUM || "/usr/bin/chromium", args: ["--no-sandbox"] });
const page = await browser.newPage();
await page.setContent("<html><body></body></html>");
const sizes = {};
const caps = JSON.parse(fs.readFileSync(path.join(RAW, "captures.json"), "utf8"));
for (const name of Object.keys(caps.shots)) {
  const png = fs.readFileSync(path.join(RAW, name + ".png")).toString("base64");
  const out = await page.evaluate(async ([b64, crop]) => {
    const img = new Image(); img.src = "data:image/png;base64," + b64; await img.decode();
    const enc = (w, h, [sx, sy, sw, sh], q) => { const c = document.createElement("canvas"); c.width = w; c.height = h;
      const x = c.getContext("2d"); x.imageSmoothingQuality = "high"; x.drawImage(img, sx, sy, sw, sh, 0, 0, w, h);
      return c.toDataURL("image/webp", q).split(",")[1]; };
    const all = [0, 0, img.width, img.height];
    const [cx, cy, cw, ch] = crop ? [crop[0], crop[1], Math.min(crop[2], img.width - crop[0]), Math.min(crop[3], img.height - crop[1])] : all;
    // The thumbnail: the top of the part shown, 16:10.
    const th = Math.min(ch, Math.round(cw * 10 / 16)), tw = Math.round(th * 16 / 10);
    return { full: [img.width, img.height], part: [cw, ch], fullData: enc(img.width, img.height, all, 0.9),
             partData: crop ? enc(cw, ch, [cx, cy, cw, ch], 0.92) : null, thumb: enc(560, 350, [cx, cy, tw, th], 0.88) };
  }, [png, CROPS[name] || null]);
  fs.writeFileSync(path.join(IMG, name + ".full.webp"), Buffer.from(out.fullData, "base64"));
  fs.writeFileSync(path.join(IMG, name + ".webp"), Buffer.from(out.partData || out.fullData, "base64"));
  fs.writeFileSync(path.join(IMG, "thumb", name + ".webp"), Buffer.from(out.thumb, "base64"));
  sizes[name] = { part: out.part, full: out.full, cropped: Boolean(out.partData) };
}
await browser.close();
fs.writeFileSync(path.join(IMG, "sizes.json"), JSON.stringify(sizes, null, 1) + "\n");
fs.copyFileSync(path.join(RAW, "captures.json"), path.join(IMG, "captures.json"));
console.log("optimized", Object.keys(sizes).length, "screenshots into", IMG);
