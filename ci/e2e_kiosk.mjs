/**
 * The kiosk page in a real Chromium for the end-to-end test (ci/e2e.yml):
 * the URL the installed agent wrote to its kiosk-url file, the poster the
 * test seeded, and `next` sent through the API. Runs in the browser image
 * built from ci/kiosk-browser.Dockerfile with SMOKE=e2e_kiosk.mjs, sharing
 * the server's network.
 *
 * Env: KIOSK_URL (from /var/lib/frameit-agent/kiosk-url), API_TOKEN, FRAME_ID.
 */
import assert from 'node:assert/strict';
import { chromium } from 'playwright-core';

const url = new URL(process.env.KIOSK_URL);
const BASE = url.origin;
const frame = process.env.FRAME_ID;

const browser = await chromium.launch({
  executablePath: '/usr/bin/chromium',
  args: ['--no-sandbox', '--no-proxy-server'],
});
const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
const problems = [];
page.on('pageerror', (e) => problems.push(String(e.message)));
page.on('console', (m) => { if (m.type() === 'error') problems.push(m.text()); });

await page.goto(process.env.KIOSK_URL);
// The seeded poster, fully opaque: the frame the installer enrolled shows it.
await page.waitForFunction(() => {
  const el = document.querySelector('[data-test=still]');
  return el && el.naturalWidth > 0 && getComputedStyle(el).opacity === '1';
}, null, { timeout: 30000 });
assert.equal((await page.locator('[data-test=above]').innerText()).trim(), 'COMING SOON');
console.log('ok: poster shown from the installed agent’s kiosk url');

const res = await fetch(`${BASE}/api/frames/${frame}/command`, {
  method: 'POST',
  headers: { 'Content-Type': 'application/json', Authorization: `Bearer ${process.env.API_TOKEN}` },
  body: JSON.stringify({ command: 'next' }),
});
assert.equal(res.status, 200, `command: ${res.status}`);

await page.waitForSelector('[data-test=video]', { timeout: 30000 });
await page.waitForFunction(
  () => document.querySelector('[data-test=video]').currentTime > 0.5,
  null, { timeout: 30000 },
);
assert.equal((await page.locator('[data-test=above]').innerText()).trim(), 'TEST TRAILER');
assert.deepEqual(problems, [], `browser errors: ${problems.join(' | ')}`);
console.log('kiosk e2e ok');
await browser.close();