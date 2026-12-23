//! Verifies element selection without activating the underlying page.
import test from 'node:test';
import assert from 'node:assert/strict';
import { createRequire } from 'node:module';
import { readFile } from 'node:fs/promises';

let playwright;
try { playwright = createRequire(import.meta.url)('playwright'); }
catch (error) { if (error.code !== 'MODULE_NOT_FOUND') throw error; }

test('DOM Path selects the exact repeated sibling, escapes IDs and releases clicks after Escape', {
  skip: !playwright && 'requires Playwright',
}, async t => {
  const picker = await readFile(new URL('../src-tauri/src/dom-picker.js', import.meta.url), 'utf8');
  const browser = await playwright.chromium.launch({headless:true, executablePath:process.env.CHROME_BIN});
  t.after(() => browser.close());
  const page = await browser.newPage();
  await page.setContent('<main id="a:b"><button>A</button><button onclick="window.clicked=true">B</button></main>');
  const start = () => page.evaluate('(' + picker + ')(path => window.path = path)');
  await start();
  await page.getByText('B',{exact:true}).click();
  assert.equal(await page.evaluate(() => document.querySelector(window.path).textContent),'B');
  assert.equal(await page.evaluate(() => window.clicked),undefined);
  await page.setContent('<a id="nav">Link</a>');
  await start();
  await page.getByText('Link').click();
  assert.equal(await page.evaluate(()=>window.path),'a#nav');
  await page.setContent('<button onclick="window.clicked=true">B</button>');
  await start();
  await page.keyboard.press('Escape');
  await page.getByText('B',{exact:true}).click();
  assert.equal(await page.evaluate(() => window.clicked),true);
});
