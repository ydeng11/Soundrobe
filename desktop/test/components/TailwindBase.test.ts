/**
 * The renderer looks the way Tailwind 3 drew it. Tailwind 4 changed several defaults, and
 * src/index.css and tailwind.config.ts put the old ones back. Each test names what a user
 * would see change if one of those lines were removed as unnecessary.
 */
import { readFileSync } from "node:fs";
import postcss, { type Rule } from "postcss";
import tailwindcss from "@tailwindcss/postcss";
import { beforeAll, describe, expect, it } from "vitest";

let rules: Rule[] = [];

const matching = (part: string) => rules.filter((rule) => rule.selector.includes(part));
const declared = (selector: string, prop: string) =>
  rules
    .filter((rule) => rule.selectors.includes(selector))
    .flatMap((rule) => rule.nodes.flatMap((node) => (node.type === "decl" && node.prop === prop ? [node.value] : [])));

beforeAll(async () => {
  const from = "src/index.css";
  const result = await postcss([tailwindcss({ optimize: { minify: false } })]).process(readFileSync(from, "utf8"), { from });
  result.root.walkRules((rule) => void rules.push(rule));
});

describe("Tailwind 3 look on Tailwind 4", () => {
  it("shows the hand cursor on buttons", () => {
    expect(declared("button", "cursor")).toContain("pointer");
  });

  it("applies hover styles without asking whether the device can hover", () => {
    const hover = matching(".hover\\:bg-surface-hover:hover");
    expect(hover.length).toBeGreaterThan(0);
    for (const rule of hover) expect(rule.parent?.type).toBe("root");
  });

  it("keeps hover utilities after the dark overrides, so hovering still shows in dark mode", () => {
    const position = (part: string) => rules.findIndex((rule) => rule.selector.includes(part));
    expect(position(".dark .bg-surface-alt")).toBeGreaterThan(-1);
    expect(position(".hover\\:bg-accent\\/10:hover")).toBeGreaterThan(position(".dark .bg-surface-alt"));
  });

  it("keeps the strong fill on every row of a multiple selection", () => {
    expect(declared(".bg-table-selectedMulti", "background-color")).toEqual(["#007aff99"]);
  });

  it("puts stacked gaps above each later child, so a child's own margin does not add to them", () => {
    const [stack] = matching(".stack-y-2 >");
    expect(stack.selector).toContain(":not([hidden]) ~ :not([hidden])");
    expect(stack.nodes.map((node) => node.type === "decl" && node.prop)).toEqual(["margin-top", "margin-bottom"]);
  });

  it("clears the outline with a transparent one, as before, so the edges of focused fields draw the same", () => {
    expect(declared(".outline-clear", "outline")).toEqual(["2px solid #0000"]);
    expect(declared(".outline-clear", "outline-style")).toEqual([]);
  });

  it("does not fade in the keyboard focus ring", () => {
    expect(declared(".transition-colors", "transition-property").join()).not.toContain("outline");
  });

  it("gives text sizes a fixed line height, which smaller text inside them does not shrink", () => {
    expect(declared(".text-sm", "line-height").join()).toContain("1.25rem");
  });
});
