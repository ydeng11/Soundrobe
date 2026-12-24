// @vitest-environment jsdom
import { afterEach, describe, expect, it, vi } from "vitest";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { confirmAction } from "../../src/utils/confirm";

afterEach(() => vi.restoreAllMocks());

describe("confirmAction", () => {
  it.each([true, false])("returns a browser's immediate answer: %s", async (answer) => {
    vi.spyOn(window, "confirm").mockReturnValue(answer);
    expect(await confirmAction("Sure?")).toBe(answer);
  });

  // A question that could not be shown must not block every later one.
  it("asks again after a question that failed to open", async () => {
    const confirm = vi.spyOn(window, "confirm");
    confirm.mockImplementationOnce(
      (() => Promise.reject(new Error("no dialog"))) as unknown as typeof window.confirm,
    );
    await expect(confirmAction("Sure?")).rejects.toThrow("no dialog");
    confirm.mockReturnValue(true);
    expect(await confirmAction("Sure?")).toBe(true);
  });
});

// `if (!window.confirm(...)) return` compiles and passes every test that fakes
// a plain boolean, and in the desktop app it deletes files after Cancel.
it("asks every desktop question through confirmAction", () => {
  const files = (directory: string): string[] =>
    readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
      const path = join(directory, entry.name);
      if (path === join("src", "web")) return [];
      return entry.isDirectory() ? files(path) : /\.tsx?$/.test(entry.name) ? [path] : [];
    });
  const direct = files("src").filter((path) =>
    /\b(?:window|globalThis)\.confirm\(/.test(readFileSync(path, "utf8")),
  );
  expect(direct).toEqual([join("src", "utils", "confirm.ts")]);
});
