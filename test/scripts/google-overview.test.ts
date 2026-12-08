import { readFileSync } from 'node:fs';
import { JSDOM } from 'jsdom';
import { expect, test } from 'vitest';

function capture(html: string, url = 'https://www.google.com/search?q=Lead+Sessions') {
  const dom = new JSDOM(html, { url, runScripts: 'outside-only' });
  const script = readFileSync('src-tauri/src/commands/google_overview.js', 'utf8');
  return dom.window.Function(script).call(dom.window, ['Lead Sessions']);
}

test('only the labelled Overview supplies summary text and its own source links', () => {
  const result = capture('<section aria-label="AI Overview"><h2>AI Overview</h2><p>A dated programme.</p><a href="https://label.example/edition">Label</a></section><p>Unrelated result.</p>');
  expect(result.text).toContain('A dated programme.');
  expect(result.text).not.toContain('Unrelated');
  expect(result.citations).toEqual(['https://label.example/edition']);
});

test('a snippet mentioning AI Overview, another query, and consent pages stay unavailable', () => {
  expect(capture('<h3>AI Overview</h3><p>ordinary snippet</p>').status).toBe('unavailable');
  expect(capture('<section aria-label="AI Overview">Wrong album</section>', 'https://www.google.com/search?q=Other').status).toBe('unavailable');
  expect(capture('Before you continue', 'https://consent.google.com/').reason).toBe('access_block');
});

test('an Overview or an attribution hidden by a parent cannot supply visible evidence', () => {
  const source = '<a href="https://label.example/edition">Label</a>';
  expect(capture('<div style="display:none"><section aria-label="AI Overview">Hidden' + source + '</section></div>').status).toBe('unavailable');
  expect(capture('<section aria-label="AI Overview">A claim<div style="display:none">' + source + '</div></section>').status).toBe('unavailable');
  const result = capture('<section aria-label="AI Overview">Visible<span style="opacity:0">Hidden claim</span>' + source + '</section>');
  expect(result.text).not.toContain('Hidden claim');
});
