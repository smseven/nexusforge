// Browser acceptance of the counter produced by verify-live.mjs.
import assert from 'node:assert/strict';
import { readFile, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { chromium } from '../.nexus/browser-check/node_modules/playwright/index.mjs';

const report = JSON.parse(await readFile('.nexus/live-verification.json', 'utf8'));
assert(report.passed, 'Run the live CLI fixture successfully first.');
const browser = await chromium.launch({ headless: true, executablePath: 'C:/Program Files/Google/Chrome/Application/chrome.exe' });
try {
  const page = await browser.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.route('http://counter.test/**', async (route) => {
    const name = new URL(route.request().url()).pathname.slice(1) || 'index.html';
    if (!['index.html', 'styles.css', 'app.mjs', 'counter.mjs'].includes(name)) {
      await route.fulfill({ status: 404, body: 'Not found' });
      return;
    }
    await route.fulfill({ body: await readFile(join(report.workspace, name)), contentType:
      name.endsWith('.mjs') ? 'text/javascript' : name.endsWith('.css') ? 'text/css' : 'text/html' });
  });
  await page.goto('http://counter.test/');
  assert.equal(await page.locator('output').textContent(), '0');
  await page.getByRole('button', { name: 'Increment', exact: true }).click();
  assert.equal(await page.locator('output').textContent(), '1');
  await page.getByRole('button', { name: 'Increment', exact: true }).focus();
  await page.keyboard.press('Enter');
  assert.equal(await page.locator('output').textContent(), '2');
  assert.deepEqual(errors, []);
  await page.screenshot({ path: '.nexus/generated-app.png', fullPage: true });
  report.generatedAppBrowser = { passed: true, initialValue: 0, clickValue: 1, keyboardValue: 2, errors };
  await writeFile('.nexus/live-verification.json', JSON.stringify(report, null, 2));
  console.log('PASS: generated app initial state, click, keyboard interaction, no browser errors.');
} finally { await browser.close(); }
