import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const themeCss = readFileSync(new URL("../src/styles.css", import.meta.url), "utf8");

const token = (name: string): number[] => {
  const match = themeCss.match(new RegExp(`--${name}: #([a-f0-9]{6});`));
  assert.ok(match, `Missing CSS token --${name}`);
  return match[1].match(/../g)!.map((value) => parseInt(value, 16));
};

const mix = (a: string, weight: number, b: string) =>
  token(a).map((channel, index) => channel * weight + token(b)[index] * (1 - weight));

const luminance = (channels: number[]) => {
  const [r, g, b] = channels.map((value) => {
    const c = value / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  });
  return r * 0.2126 + g * 0.7152 + b * 0.0722;
};

const contrast = (a: number[], b: number[]) => {
  const [hi, lo] = [luminance(a), luminance(b)].sort((x, y) => y - x);
  return (hi + 0.05) / (lo + 0.05);
};

const assertReadable = (label: string, text: number[], surface: number[]) => {
  const ratio = contrast(text, surface);
  assert.ok(ratio >= 4.5, `${label}: ${ratio.toFixed(2)}:1`);
};

test("secondary and tone text has readable contrast on every base surface", () => {
  for (const text of ["muted", "dim", "red", "amber"]) {
    for (const surface of ["bg", "bg-raised", "panel", "panel-hover", "control"]) {
      assertReadable(`${text} on ${surface}`, token(text), token(surface));
    }
  }
});

test("background-coloured text stays readable on solid tone fills, at rest and mixed toward text on hover", () => {
  for (const tone of ["red", "amber"]) {
    assertReadable(`bg on ${tone}`, token("bg"), token(tone));
    assertReadable(`bg on ${tone} 80% text`, token("bg"), mix(tone, 0.8, "text"));
  }
});

test("static CSS keeps toolbars single-line and never defines a drag-hover overlay", () => {
  assert.equal(themeCss.includes(".drop-overlay"), false);
  assert.match(themeCss, /\.tab-row\s*\{[^}]*flex-wrap:\s*nowrap/);
  assert.match(themeCss, /\.configuration-controls\s*\{[^}]*flex-wrap:\s*nowrap/);
});
