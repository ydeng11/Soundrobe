import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const tokens = readFileSync(new URL("../../src/web/tokens.css", import.meta.url), "utf8");
const web = readFileSync(new URL("../../src/web/web.css", import.meta.url), "utf8");

/** The value a property takes in the rules whose selector list names `selector`; the last one wins. */
function declared(selector: string, property: string): string {
  let value = "";
  for (const [, selectors, body] of web.replace(/\/\*[\s\S]*?\*\//g, "").matchAll(/([^{}]+)\{([^{}]*)\}/g)) {
    if (!selectors.split(/,(?![^(]*\))/).map((item) => item.trim()).includes(selector)) continue;
    const match = body.match(new RegExp(`(?:^|;)\\s*${property}:\\s*([^;]+)`));
    if (match) value = match[1].trim();
  }
  expect(value, `${selector} declares ${property}`).not.toBe("");
  return value;
}

/** A token or colour as gamma-encoded sRGB with its alpha, converted as a canvas paints it. */
function rgba(colour: string): [number, number, number, number] {
  const ref = colour.match(/^var\((--sr-[\w-]+)\)$/)?.[1];
  if (ref) {
    const next = tokens.match(new RegExp(`${ref}:\\s*([^;]+);`))?.[1]?.trim();
    expect(next, `${ref} is defined`).toBeDefined();
    return rgba(next!);
  }
  const parts = colour.match(/^oklch\(([\d.]+)\s+([\d.]+)\s+([\d.]+)(?:\s*\/\s*([\d.]+))?\)$/);
  expect(parts, `${colour} is an oklch colour`).not.toBeNull();
  const [L, C, hue, alpha = 1] = parts!.slice(1).map((part) => (part === undefined ? undefined : Number(part))) as number[];
  const a = C * Math.cos((hue * Math.PI) / 180);
  const b = C * Math.sin((hue * Math.PI) / 180);
  const l = (L + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (L - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (L - 0.0894841775 * a - 1.291485548 * b) ** 3;
  const encode = (linear: number) => {
    const clipped = Math.min(1, Math.max(0, linear));
    return clipped <= 0.0031308 ? 12.92 * clipped : 1.055 * clipped ** (1 / 2.4) - 0.055;
  };
  return [
    encode(4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s),
    encode(-1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s),
    encode(-0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s),
    alpha,
  ];
}

/** WCAG contrast of text over fills stacked from the bottom; a `linear-gradient` of one colour is that colour. */
function contrast(text: string, fills: readonly string[]): number {
  const over = (top: number[], base: number[]) => base.map((channel, i) => top[i] * top[3] + channel * (1 - top[3]));
  const ground = fills.reduce((base, fill) => over(rgba(fill), base), [1, 1, 1]);
  const luminance = (rgb: number[]) => {
    const [r, g, b] = rgb.map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
    return 0.2126 * r + 0.7152 * g + 0.0722 * b;
  };
  const [high, low] = [luminance(over(rgba(text), ground)), luminance(ground)].sort((x, y) => y - x);
  return (high + 0.05) / (low + 0.05);
}

describe("browser workspace state-token contract", () => {
  it("keeps state roles tied to the measured reference palette", () => {
    expect(tokens).toMatch(/--sr-surface-strong:\s*oklch\(0\.924169\s+0\.00108\s+197\.138\)/);
    expect(tokens).toMatch(/--sr-neutral-content:\s*oklch\(0\.978315\s+0\.006688\s+295\.453\)/);
    expect(tokens).toMatch(/--sr-hover:\s*var\(--sr-surface-strong\)/);
    expect(tokens).toMatch(/--sr-selected:\s*var\(--sr-neutral\)/);
    const hoverValue = tokens.match(/--sr-hover:\s*([^;]+);/)?.[1];
    const selectedValue = tokens.match(/--sr-selected:\s*([^;]+);/)?.[1];
    expect(selectedValue).not.toBe(hoverValue);
    expect(tokens).toMatch(/--sr-selected-text:\s*var\(--sr-neutral-content\)/);
    expect(tokens).toMatch(/--sr-focus-ring:\s*var\(--sr-primary\)/);
    expect(tokens).toMatch(/--sr-disabled-opacity:\s*0\.5/);

    for (const token of ["--sr-hover", "--sr-selected", "--sr-selected-text", "--sr-focus-ring", "--sr-disabled-opacity"]) {
      expect(web).toContain(`var(${token})`);
    }
  });

  it("does not let hover disappear into the page surface", () => {
    expect(web).not.toMatch(/:hover[^{}]*\{[^}]*var\(--sr-surface-soft\)/s);
  });

  it("keeps selected treatment distinct from hover and gives every control a ring", () => {
    expect(web).toMatch(/\.sr-table tbody tr\.is-selected td\s*\{[^}]*var\(--sr-selected\)[^}]*var\(--sr-selected-text\)/s);
    expect(web).toMatch(/\.sr-nav__item\.is-active\s*\{[^}]*var\(--sr-selected\)[^}]*var\(--sr-selected-text\)/s);
    expect(web).toMatch(/outline:\s*2px solid var\(--sr-focus-ring\)/);
    expect(web).toMatch(/\.sr-textarea:focus-visible/);
    expect(web).toMatch(/\.sr-table thead th button:focus-visible/);
    expect(web).toMatch(/\.sr-cell--name span:focus-visible/);
    expect(web).toMatch(/\.sr-tree__node:focus-visible/);
    expect(web).not.toContain("sr-crumbs");
    expect(web).not.toContain("filter: brightness(1.05)");
  });

  /**
   * The primary action's label is a dark colour on the reference's primary fill.
   * White on that fill is 2.72:1 and the darker step gave only 3.72:1; with a dark
   * label the hover must go LIGHTER, because darkening the fill drops the label to
   * 3.94:1 and breaks the floor.
   */
  it("keeps the primary button label legible at rest and while hovered", () => {
    expect(tokens).toMatch(/--sr-primary-hover:\s*oklch\(0\.73\s+0\.159168\s+293\.541\)/);
    const base = web.match(/\.sr-btn--primary\s*\{([^}]*)\}/s)?.[1] ?? "";
    expect(base).toContain("background: var(--sr-primary)");
    expect(base).toContain("color: var(--sr-text)");
    const hover = web.match(/\.sr-btn--primary:hover:not\(:disabled\)\s*\{([^}]*)\}/s)?.[1] ?? "";
    expect(hover).toContain("var(--sr-primary-hover)");
    expect(hover).toContain("var(--sr-text)");
    expect(web).not.toContain("--sr-primary-strong");
    // The white-on-accent role is gone entirely: it only ever existed for this label,
    // where it measured 2.72:1. Leaving the token invites the pairing back.
    expect(tokens).not.toMatch(/--sr-text-on-accent/);
    expect(web).not.toContain("var(--sr-text-on-accent)");
  });

  /**
   * 0.65 is a DELIBERATE DIVERGENCE: the reference does use 40% (var(--bc)/.4
   * appears six times), but 40% carries text in 12 rules at 2.33:1. The floor wins,
   * and the divergence is recorded in parity-matrix section 19.
   */
  it("keeps every text role at or above the accessibility floor", () => {
    expect(tokens).toMatch(/--sr-text-muted:\s*oklch\([^)]*\/\s*0\.65\)/);
    // The reference's 0.62 step is kept, but nothing may use it for body-sized text.
    expect(tokens).toMatch(/--sr-text-soft:\s*oklch\([^)]*\/\s*0\.62\)/);
    expect(web).not.toContain("var(--sr-text-soft)");
  });

  /**
   * The reference tints a status colour with its own alpha (bg-warning/20) rather
   * than a hand-picked hex, and it DOES pair status colours with text. Its base
   * status colours are unreadable as text on those tints (1.46:1 to 2.67:1), so
   * every status TEXT role uses the darkened step.
   */
  it("uses reference-measured status colours, tints and text roles", () => {
    expect(tokens).toMatch(/--sr-secondary:\s*oklch\(0\.894268\s+0\.054882\s+293\.283\)/);
    expect(tokens).toMatch(/--sr-success:\s*oklch\(0\.648\s+0\.15\s+160\)/);
    expect(tokens).toMatch(/--sr-warning:\s*oklch\(0\.8471\s+0\.199\s+83\.87\)/);
    expect(tokens).toMatch(/--sr-danger:\s*oklch\(0\.7176\s+0\.221\s+22\.18\)/);
    expect(tokens).toMatch(/--sr-success-soft:\s*oklch\(0\.648\s+0\.15\s+160\s*\/\s*0\.1\)/);
    expect(tokens).toMatch(/--sr-warning-soft:\s*oklch\(0\.8471\s+0\.199\s+83\.87\s*\/\s*0\.2\)/);
    expect(tokens).toMatch(/--sr-danger-soft:\s*oklch\(0\.7176\s+0\.221\s+22\.18\s*\/\s*0\.1\)/);
    for (const status of ["success", "warning", "danger"]) {
      expect(tokens).toMatch(new RegExp("--sr-" + status + "-text:\\s*oklch\\([^)]+\\)"));
      // badge, banner and any other status text must use the text role
      expect(web).not.toMatch(new RegExp("color:\\s*var\\(--sr-" + status + "\\);"));
    }
    expect(web).toMatch(/\.sr-badge--warning\s*\{[^}]*var\(--sr-warning-soft\)[^}]*var\(--sr-warning-text\)/s);
    expect(web).toMatch(/\.sr-banner--notice\s*\{[^}]*var\(--sr-success-soft\)[^}]*var\(--sr-success-text\)/s);
    expect(web).toMatch(/\.sr-banner--error\s*\{[^}]*var\(--sr-danger-soft\)[^}]*var\(--sr-danger-text\)/s);
  });

  it("keeps a review badge readable inside a selected folder row", () => {
    expect(web).toMatch(
      /\.sr-tree__node\.is-active \.sr-badge--warning\s*\{[^}]*background:\s*var\(--sr-warning\)[^}]*color:\s*var\(--sr-text\)/s,
    );
  });

  // A drop target must not be taken for a hovered, open or focused row, and the
  // rows inside it, the open one included, must stay readable.
  it("marks the artist an album would drop on apart from hover, selection and focus", () => {
    const target = ".sr-tree__group.is-drop-target";
    expect(declared(".sr-tree__group", "border")).toContain("dashed transparent");
    expect(declared(target, "border-color")).toBe("var(--sr-primary-text)");
    expect(["var(--sr-hover)", "var(--sr-selected)"]).not.toContain(declared(target, "background"));
    const fill = ["var(--sr-surface)", declared(target, "background")];
    expect(contrast(declared(".sr-tree__node", "color"), fill)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(declared(target, "border-color"), ["var(--sr-surface)"])).toBeGreaterThanOrEqual(3);
    expect(declared(".sr-tree__add .sr-input:hover:not(:disabled)", "border-color")).toBe("var(--sr-neutral)");
    expect(contrast(declared(".sr-tree__add-error", "color"), ["var(--sr-surface-soft)"])).toBeGreaterThanOrEqual(4.5);
  });

  // The editor is the place a save is pressed, so on a scrolling phone page it must stay in
  // reach with its Save and Cancel inside it, and carry the shadow that lifts it off the rows. The shadow falls upward, onto the rows
  // above; a downward one lands off screen.
  it("keeps the tag editor and its Save row reachable while the mobile workspace scrolls", () => {
    const mobile = web.slice(web.lastIndexOf("@media (max-width: 900px) {", web.indexOf(".sr-work > .sr-inspector {\n    position: sticky")));
    expect(mobile).toMatch(
      /\.sr-work > \.sr-inspector\s*\{[^}]*position:\s*sticky[^}]*bottom:\s*0[^}]*max-height:\s*62vh[^}]*overflow-y:\s*auto[^}]*box-shadow:\s*0 -8px 20px rgb\(0 0 0 \/ 0\.14\)/s,
    );
    expect(mobile).toMatch(/\.sr-work \.sr-tags__foot\s*\{[^}]*position:\s*sticky[^}]*bottom:\s*0/s);
    expect(web).toMatch(/\.sr-tags__foot\s*\{[^}]*background:\s*var\(--sr-surface\)/s);
    expect(web).toContain("scroll-padding-bottom: var(--sr-control-h)");
  });

  it("wraps Monitoring coverage without changing the editor's technical grid", () => {
    expect(web).toMatch(
      /@media \(max-width: 900px\) \{[\s\S]*?\.sr-main--monitoring \.sr-technical--monitoring\s*\{[^}]*grid-template-columns:\s*minmax\(0,\s*1fr\)/s,
    );
    expect(web).toMatch(
      /\.sr-main--monitoring \.sr-technical--monitoring \.sr-technical__row > span:last-child\s*\{[^}]*min-width:\s*0[^}]*overflow-wrap:\s*anywhere/s,
    );
  });

  it("keeps release actions within a narrow Monitoring row", () => {
    expect(web).toMatch(
      /\.sr-table--releases\s*\{[^}]*table-layout:\s*fixed/s,
    );
    expect(web).toMatch(
      /\.sr-release-path\s*\{[^}]*overflow-wrap:\s*anywhere/s,
    );
    expect(web).toMatch(
      /@media \(max-width: 900px\) \{[\s\S]*?\.sr-release-actions \.sr-btn\s*\{[^}]*height:\s*auto[^}]*white-space:\s*normal/s,
    );
  });

  it("keeps page actions and section navigation reachable while long pages scroll", () => {
    expect(web).toMatch(/\.sr-tabs--settings\s*\{[^}]*position:\s*sticky/s);
    expect(web).toMatch(
      /@media \(max-width: 900px\) \{[\s\S]*?\.sr-summary\s*\{[^}]*grid-template-columns:\s*repeat\(2,/s,
    );
  });

  it("uses a denser row height only for the album workspace table and the album edit dialog's copy of it", () => {
    expect(tokens).toMatch(/--sr-row-h:\s*73px/);
    expect(tokens).toMatch(/--sr-album-row-h:\s*53px/);
    expect(web).toMatch(
      /\.sr-pane--workspace \.sr-table tbody tr,\s*\.sr-pane--workspace \.sr-table tbody td,\s*\.sr-album-edit \.sr-table tbody tr,\s*\.sr-album-edit \.sr-table tbody td\s*\{[^}]*height:\s*var\(--sr-album-row-h\)/s,
    );
  });

  it("gives the editor's controls a hover, a ring and a disabled state, and lifts muted text on hover", () => {
    const rule = (selector: string) =>
      web.match(new RegExp(`${selector.replace(/[.\[\]="(),:>\s-]/g, (c) => "\\" + c)}\\s*\\{([^}]*)\\}`, "s"))?.[1] ?? "";
    // Each artist or genre chip is a text input plus a remove button; the add box follows them.
    expect(rule(".sr-value__remove:hover:not(:disabled)")).toContain("var(--sr-hover)");
    expect(rule(".sr-value__remove:focus-visible")).toContain("var(--sr-focus-ring)");
    expect(rule(".sr-value__remove:disabled")).toContain("var(--sr-disabled-opacity)");
    expect(rule(".sr-value__give:hover:not(:disabled)")).toContain("var(--sr-hover)");
    expect(rule(".sr-value__give:focus-visible")).toContain("var(--sr-focus-ring)");
    expect(rule(".sr-value__give:disabled")).toContain("var(--sr-disabled-opacity)");
    expect(rule(".sr-value__text:focus-visible")).toContain("var(--sr-focus-ring)");
    expect(rule(".sr-values__add:focus-visible")).toContain("var(--sr-focus-ring)");
    expect(rule(".sr-value:hover")).not.toBe("");
    expect(rule(".sr-values:hover")).not.toBe("");
    expect(rule(".sr-tags__input:focus-visible")).toContain("var(--sr-focus-ring)");
    expect(rule(".sr-tags__input:disabled")).toContain("var(--sr-disabled-opacity)");
    expect(rule(".sr-tags__input:hover:not(:disabled)")).not.toBe("");
    // Muted text measures 4.30:1 on the hover fill, below the 4.5:1 body-text floor.
    expect(web).toMatch(/\.sr-rowmenu \[role="menuitem"\]:is\(:hover, :focus\) \.sr-rowmenu__hint\s*\{[^}]*var\(--sr-text\)/s);
    expect(rule('.sr-rowmenu [role="menuitem"]:focus-visible')).toContain("var(--sr-focus-ring)");
  });

  // The footer's counts and discard actions are buttons drawn as text, so only these
  // states tell a pointer or keyboard user that they can be pressed.
  it("gives the footer's text buttons a hover, a ring and a disabled state", () => {
    const rule = (selector: string) =>
      web.match(new RegExp(`(?:^|\\n)${selector.replace(/[.\[\]():-]/g, (c) => "\\" + c)}\\s*\\{([^}]*)\\}`, "s"))?.[1] ?? "";
    // --sr-primary-text is 4.49:1 on the failed footer, so these use the body colour and an underline.
    expect(rule(".sr-textbtn")).toContain("color: var(--sr-text)");
    expect(rule(".sr-textbtn")).toContain("text-decoration: underline");
    expect(rule(".sr-textbtn:hover:not(:disabled)")).toContain("var(--sr-hover)");
    expect(rule(".sr-textbtn:focus-visible")).toContain("var(--sr-focus-ring)");
    expect(rule(".sr-textbtn:disabled")).toContain("var(--sr-disabled-opacity)");
  });

  // The box tells a gap from a title that says "Missing"; its words must stay readable on
  // every fill a row can take.
  it("keeps the Missing mark readable on the plain, review, hover and selected rows", () => {
    expect(declared(".sr-mark-missing", "color")).toBe("var(--sr-warning-text)");
    expect(declared(".sr-mark-missing", "border")).toContain("currentColor");
    const hover = ".sr-table--workspace tr:not(.is-selected):hover";
    const selected = ".sr-table tr.is-selected";
    expect(declared(`${hover} .sr-mark-missing`, "color")).toBe("var(--sr-text)");
    expect(declared(`${selected} .sr-mark-missing`, "color")).toBe("var(--sr-selected-text)");

    const plain = ["var(--sr-surface)"];
    const review = [...plain, declared(".sr-table--workspace td.sr-cell--review", "background")];
    expect(contrast(declared(".sr-mark-missing", "color"), plain)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(declared(".sr-mark-missing", "color"), review)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(declared(`${hover} .sr-mark-missing`, "color"), [declared(`${hover} td`, "background")]))
      .toBeGreaterThanOrEqual(4.5);
    expect(contrast(declared(`${selected} .sr-mark-missing`, "color"), [declared(".sr-table tbody tr.is-selected td", "background")]))
      .toBeGreaterThanOrEqual(4.5);
    // The editor says it in words on its own surface.
    expect(contrast(declared(".sr-tags__field-note", "color"), ["var(--sr-surface-soft)"])).toBeGreaterThanOrEqual(4.5);
  });

  // Italic and a pencil say "typed" without colour; the colours still have to be readable
  // wherever the row goes, and primary text is only 4.02:1 on the hover fill.
  it("keeps the Unsaved word and the pending value readable on every row", () => {
    const hover = ".sr-table--workspace tr:not(.is-selected):hover";
    const selected = ".sr-table tr.is-selected";
    const review = ["var(--sr-surface)", declared(".sr-table--workspace td.sr-cell--review", "background")];
    const hoverFill = [declared(`${hover} td`, "background")];
    const selectedFill = [declared(".sr-table tbody tr.is-selected td", "background")];

    expect(contrast(declared(".sr-unsaved", "color"), ["var(--sr-surface)"])).toBeGreaterThanOrEqual(4.5);
    expect(contrast(declared(".sr-unsaved", "color"), review)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(declared(`${hover} .sr-unsaved`, "color"), hoverFill)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(declared(`${selected} .sr-unsaved`, "color"), selectedFill)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(declared(".sr-pending", "color"), ["var(--sr-surface)"])).toBeGreaterThanOrEqual(4.5);
    expect(contrast(declared(".sr-pending", "color"), hoverFill)).toBeGreaterThanOrEqual(4.5);
    expect(contrast(declared(`${selected} .sr-pending`, "color"), selectedFill)).toBeGreaterThanOrEqual(4.5);
  });

  it("marks a pending value by form, not colour alone", () => {
    expect(declared(".sr-pending", "font-style")).toBe("italic");
    expect(declared(".sr-pending::before", "clip-path")).toContain("polygon");
    expect(declared(".sr-pending::before", "background")).toBe("currentColor");
    expect(declared(".sr-mark-missing", "border")).toContain("solid");
  });

  // The title is what a collector reads, so it wraps rather than clips: two lines in a row
  // that keeps its height, three in the editor's heading.
  it("lets a long title wrap in the row and in the editor heading", () => {
    expect(declared(".sr-table--workspace .sr-name--wrap strong", "-webkit-line-clamp")).toBe("2");
    expect(declared(".sr-table--workspace .sr-name--wrap strong", "white-space")).toBe("normal");
    expect(declared(".sr-tags__id h2", "-webkit-line-clamp")).toBe("3");
    expect(declared(".sr-tags__id h2", "overflow-wrap")).toBe("anywhere");
  });

  it("gives the table header's sort, filter and resize controls a hover, a ring and a disabled state", () => {
    const rule = (selector: string) =>
      web.match(new RegExp(`${selector.replace(/[.\[\]="(),:>\s*-]/g, (c) => "\\" + c)}\\s*\\{([^}]*)\\}`, "s"))?.[1] ?? "";
    expect(rule(".sr-table thead th .sr-th .sr-th__sort:hover")).toContain("var(--sr-hover)");
    expect(rule(".sr-table thead th .sr-th .sr-th__filter:hover")).toContain("var(--sr-hover)");
    expect(rule(".sr-table thead th .sr-th .sr-th__filter:disabled")).toContain("var(--sr-disabled-opacity)");
    // A filtered column is tinted from the palette, and its text role clears the icon floor.
    expect(rule('.sr-table thead th .sr-th .sr-th__filter[data-active="true"]')).toContain("var(--sr-primary-soft)");
    expect(rule(".sr-colresize:focus-visible::after")).toContain("var(--sr-neutral)");
    // The shared focus ring list names every new control.
    expect(web).toMatch(/\.sr-colresize:focus-visible,[^{]*\{[^}]*outline:\s*2px solid var\(--sr-focus-ring\)/s);
    // The filter box is fixed to the viewport so the scrolling table wrap cannot clip it.
    expect(rule(".sr-colfilter")).toContain("position: fixed");
    expect(rule(".sr-table thead th.is-filtering")).toContain("z-index");
  });

  // A facet chip sits on the white section surface. If its hover changes only the
  // border and text, a pointer user gets almost no sign the chip is clickable, which
  // AGENTS.md counts as a defect. The fill must be the reference hover surface (--b3),
  // differ from the surface behind it and from the selected chip, and the muted count
  // must be lifted because muted text falls below 4.5:1 on that fill.
  it("gives a facet chip a hover fill distinct from the surface and the selected chip", () => {
    const rule = (selector: string) =>
      web.match(new RegExp(`(?:^|\\n)${selector.replace(/[.:]/g, (c) => "\\" + c)}\\s*\\{([^}]*)\\}`, "s"))?.[1] ?? "";
    const resolve = (value: string): string => {
      const ref = value.match(/^var\((--sr-[\w-]+)\)$/)?.[1];
      if (!ref) return value;
      const next = tokens.match(new RegExp(`${ref}:\\s*([^;]+);`))?.[1]?.trim();
      expect(next, `${ref} is defined`).toBeDefined();
      return resolve(next!);
    };
    const background = (css: string) => css.match(/background:\s*([^;]+);/)?.[1]?.trim() ?? "";

    const hover = background(rule(".sr-facet:hover"));
    expect(hover).toBe("var(--sr-hover)");
    const surface = resolve(background(rule(".sr-facet")));
    expect(surface).toBe(resolve("var(--sr-surface)"));
    expect(resolve(hover)).not.toBe(surface);
    expect(resolve(hover)).not.toBe(resolve(background(rule(".sr-facet.is-active"))));
    expect(rule(".sr-facet:hover .sr-facet__count")).toContain("color: var(--sr-text)");
    // The selected chip keeps its own fill and count colour while hovered.
    expect(web.indexOf(".sr-facet.is-active {")).toBeGreaterThan(web.indexOf(".sr-facet:hover {"));
    expect(web.indexOf(".sr-facet.is-active .sr-facet__count")).toBeGreaterThan(
      web.indexOf(".sr-facet:hover .sr-facet__count"),
    );
  });

  it("uses no literal colour in the tag editor, row menu or More tags styles beyond the shadow and backdrop alphas", () => {
    const block = web.slice(web.indexOf("/* ---------- Tag editor, row menu and More tags ---------- */"));
    const literals = block
      .replace(/box-shadow:[^;]*;/g, "")
      .replace(/background:\s*rgb\(0 0 0 \/ 0\.32\);/g, "")
      .match(/#[0-9a-fA-F]{3,6}\b|rgb\(|hsl\(/g);
    expect(literals).toBeNull();
  });

  // The review details are the operator's basis for a decision, so their trigger
  // needs the same hover and ring every control has, and their body only the
  // palette: a literal colour here would drift from the reference.
  it("styles the review details from tokens, with a hover and a focus ring", () => {
    const rule = (selector: string) =>
      web.match(new RegExp(`${selector.replace(/[.]/g, "\\.")}\\s*\\{([^}]*)\\}`, "s"))?.[1] ?? "";
    expect(rule(".sr-release-tip__trigger:hover")).toContain("var(--sr-hover)");
    expect(rule(".sr-release-tip__trigger:focus-visible")).toContain("var(--sr-focus-ring)");
    const body = rule(".sr-release-tip__body");
    expect(body).toContain("var(--sr-surface)");
    expect(body).toContain("var(--sr-border-strong)");
    const css = [".sr-release-tip__trigger", ".sr-release-tip__body", ".sr-release-group"]
      .map((selector) => rule(selector))
      .join("")
      // The shadow alpha is one of the two tolerated literals.
      .replace(/box-shadow:[^;]*;/g, "");
    expect(css).not.toMatch(/#[0-9a-f]{3,8}\b|rgba?\(\s*\d/i);
  });
});

describe("browser workspace side editor contract", () => {
  const rules = web.replace(/\/\*[\s\S]*?\*\//g, "");

  // Three tag columns have to stay readable beside the editor, so it takes a share, not its full width.
  it("narrows the editor beside the table in the compact layout, between the inspector's widths", () => {
    expect(declared(".sr-work--compact", "grid-template-columns")).toBe(
      "minmax(0, 1fr) clamp(var(--sr-workspace-inspector-min-w), 29%, var(--sr-workspace-inspector-max-w))",
    );
  });

  it("keeps Save in view beside the table and a focused field clear of it", () => {
    expect(rules).not.toMatch(/\.sr-work--side \.sr-tags__foot\s*\{[^}]*position:\s*static/);
    expect(declared(".sr-tags__foot", "position")).toBe("sticky");
    expect(tokens).toMatch(/--sr-editor-foot-h:\s*120px/);
    expect(declared(".sr-work--side > .sr-inspector", "scroll-padding-block-end")).toBe("var(--sr-editor-foot-h)");
    expect(declared(".sr-work--compact .sr-tags__lines", "flex")).toBe("0 0 100%");
  });

  // A tall album header in a short window would otherwise squeeze the table to nothing.
  it("lets a short desktop window scroll the pane and keeps three rows in the table", () => {
    expect(rules).toMatch(
      /@media \(min-width: 901px\) and \(max-height: 820px\)\s*\{\s*\.sr-pane--workspace\s*\{[^}]*overflow-y:\s*auto[^}]*\}\s*\.sr-work--compact\s*\{[^}]*min-height:\s*calc\(var\(--sr-head-h\) \+ 3 \* var\(--sr-album-row-h\) \+ var\(--sr-gutter\)\)/,
    );
  });
});

describe("browser workspace phone layout contract", () => {
  const rules = web.replace(/\/\*[\s\S]*?\*\//g, "");

  // Five columns for four tabs broke "Workspace" over two lines at 390px.
  it("gives the four navigation tabs a column each", () => {
    expect(declared(".sr-nav", "grid-template-columns")).toBe("repeat(4, minmax(0, 1fr))");
  });

  // In the closed flex column the search box shrank to 19px.
  it("keeps the artist search box at the input height", () => {
    expect(declared(".sr-folder-disclosure__content > .sr-input", "flex")).toBe("none");
    expect(declared(".sr-input", "height")).toBe("var(--sr-input-h)");
  });

  it("hides keyboard hints for touch and for narrow screens", () => {
    expect(rules).toMatch(/@media \(pointer: coarse\), \(max-width: 900px\)\s*\{\s*\.sr-keys\s*\{\s*display:\s*none/);
  });

  it("leaves the footer of an idle editor under the table instead of over its rows", () => {
    expect(declared(".sr-work > .sr-inspector.is-idle", "position")).toBe("static");
    expect(declared(".sr-work > .sr-inspector.is-idle", "max-height")).toBe("none");
    expect(declared(".sr-work > .sr-inspector.is-idle", "box-shadow")).toBe("none");
  });
});
