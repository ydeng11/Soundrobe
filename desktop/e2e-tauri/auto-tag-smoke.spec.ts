import fs from "node:fs";
import { execFileSync } from "node:child_process";

const manifest = JSON.parse(fs.readFileSync(process.env.SOUNDROBE_SMOKE_MANIFEST!, "utf8"));
const read = (path: string) => JSON.parse(execFileSync("python3", ["e2e-tauri/auto-tag-media.py", "read", path], {encoding: "utf8"}));
const receipt: unknown[] = [];

async function click(label: string, partial = false) {
  const button = await $(`button${partial ? "*" : ""}=${label}`);
  await button.waitForClickable();
  await button.click();
}

describe("bounded ordinary auto-tag replay: 10 tracks / 5 albums", () => {
  before(async () => {
    await browser.waitUntil(() => browser.execute(() => Boolean(window.api)));
    await click("Open Library");
    await browser.waitUntil(() => browser.execute(() => document.body.innerText.includes("Catalogue")));
  });
  after(() => fs.writeFileSync(`${manifest.root}/readback.json`, JSON.stringify(receipt, null, 2)));
  for (const album of manifest.albums) {
    it(`${album.name}: UI action, review, independent preservation and idempotence`, async () => {
      await click(album.name, true);
      await browser.waitUntil(() => browser.execute((title: string) => document.body.innerText.includes(title), String(album.tracks[0].before.tags.title[0])));
      const first: Record<string, unknown> = {};
      for (let pass = 0; pass < 2; pass++) {
        await click("Auto-Tag");
        await $("[role='dialog'][aria-labelledby='auto-tag-summary-title']").waitForDisplayed({timeout: 60_000});
        await click("Review album");
        await $("[aria-label='Album review']").waitForDisplayed();
        await click("All metadata");
        const text = await browser.execute(() => document.querySelector('[aria-label="Album review"]')?.textContent ?? "");
        for (const track of album.tracks) {
          expect(text).toContain(track.before.tags.title[0]);
          const current = read(track.path);
          expect(current.tags).toEqual(track.expected);
          expect(current.audio).toBe(track.before.audio);
          expect(current.txxx).toEqual(track.before.txxx);
          if (pass === 0) first[track.path] = current;
          else expect(current).toEqual(first[track.path]);
          receipt.push({album: album.name, pass, path: track.path, ...current});
        }
        const decisions = await browser.execute(() => Array.from(document.querySelectorAll('[aria-label="Field decisions"] tbody tr')).map(row=>row.textContent?.toLowerCase() ?? ""));
        if (album.name === "Catalogue") {
          for (const track of album.tracks.slice(1)) {
            const title = track.before.tags.title[0].toLowerCase();
            const genre = decisions.find(row => row.includes(title) && row.includes("genre"));
            expect(genre).toContain("ai suggestion · rock");
            expect(genre).toContain("low confidence · 55% · field unchanged");
          }
        } else {
          for (const track of album.tracks) {
            const title = track.before.tags.title[0].toLowerCase();
            const year = decisions.find(row=>row.includes(title) && row.includes("year"));
            expect(year).toContain(album.name === "Conflicting Credits" ? "held · insufficient independent evidence" : "held · unsupported year source");
            if (album.name === "Conflicting Credits") {
              expect(decisions.find(row=>row.includes(title) && row.includes("genre"))).toContain("held · album first evidence unresolved");
            }
          }
        }
        await click(await $("button=Keep changes").isExisting() ? "Keep changes" : "Keep current metadata");
        await click("Done");
      }
    });
  }
});
