/**
 * The kiosk page in a real Chromium, against the v2 image. Run by
 * ci/image-v2.yml in a container that shares the server's network, after
 * ci/kiosk_seed.py, whose output is in $SEED. With $SHOTS, it leaves
 * screenshots in that directory.
 */
import assert from 'node:assert/strict';

import { chromium } from 'playwright-core';

const BASE = 'http://127.0.0.1:5000';
const { frame, frame_token, api_token } = JSON.parse(process.env.SEED);

async function api(method, path, body) {
  const res = await fetch(`${BASE}/api${path}`, {
    method,
    headers: { Authorization: `Bearer ${api_token}`, 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  assert.ok(res.ok, `${method} ${path}: ${res.status}`);
}

const browser = await chromium.launch({
  executablePath: '/usr/bin/chromium',
  args: ['--no-sandbox', '--no-proxy-server'],
});
const page = await browser.newPage({ viewport: { width: 1280, height: 720 } });
page.setDefaultTimeout(15_000);
// A blocked script or style (the CSP) shows up here.
const problems = [];
page.on('console', (m) => ['error', 'warning'].includes(m.type()) && problems.push(m.text()));
page.on('pageerror', (e) => problems.push(e.message));
const shot = async (name) => {
  if (process.env.SHOTS) await page.screenshot({ path: `${process.env.SHOTS}/${name}.png` });
};
const poster = page.locator('[data-test=still]');
const video = page.locator('[data-test=video]');
/** Faded in completely, and really a picture. */
const posterShows = async () => {
  await poster.waitFor();
  await page.waitForFunction(() => {
    const img = document.querySelector('[data-test=still]');
    return img?.naturalWidth > 0 && getComputedStyle(img).opacity === '1';
  });
};

const connected = page.waitForResponse((r) => r.url().includes('/events'));
await page.goto(`${BASE}/kiosk/?frame=${frame}#t=${frame_token}`);
await posterShows();
assert.equal(await page.locator('[data-test=above]').innerText(), 'COMING SOON');
assert.equal(page.url(), `${BASE}/kiosk/?frame=${frame}`, 'the token is still in the address');
console.log('the poster is shown, and the token is out of the address');
await shot('poster-0');

// Turned, the page still fills the screen exactly, and the first banner is at
// the edge that is up for a screen that hangs that way.
for (const [rotation, edge] of [[90, 'right'], [180, 'bottom'], [270, 'left'], [0, 'top']]) {
  await api('PATCH', `/frames/${frame}`, { rotation });
  await page.waitForFunction(
    (r) => document.querySelector('[data-test=screen]').style.transform.includes(`rotate(${r}deg)`),
    rotation,
  );
  const [screen, banner] = await page.evaluate(() =>
    ['screen', 'above'].map((n) => {
      const r = document.querySelector(`[data-test=${n}]`).getBoundingClientRect();
      return Object.fromEntries(['left', 'top', 'right', 'bottom'].map((k) => [k, Math.round(r[k])]));
    }),
  );
  assert.deepEqual(screen, { left: 0, top: 0, right: 1280, bottom: 720 }, `rotation ${rotation}`);
  assert.equal(banner[edge], screen[edge], `rotation ${rotation}: ${JSON.stringify(banner)}`);
  await shot(`poster-${rotation}`);
}
console.log('rotation 90, 180, 270 and 0 fill the screen');

// Events aren't kept for a page that isn't connected yet.
await connected;
await api('POST', `/frames/${frame}/command`, { command: 'next' });
await video.waitFor();
await page.waitForFunction(() => document.querySelector('[data-test=video]').currentTime > 0.5);
assert.equal(await page.locator('[data-test=above]').innerText(), 'TEST TRAILER');
console.log('`next` brought the trailer, and it plays');
await shot('trailer-0');

await video.waitFor({ state: 'detached' });
await posterShows();
console.log('the poster is back after the end of the trailer');

assert.deepEqual(problems, []);
await browser.close();
console.log('kiosk ok');
