// Keep one real profile per browser across retirement, re-enrollment and
// uninstall. Verify the old data is still present and the next origin is fresh.
import assert from 'node:assert/strict';

export async function populate(context, origin, previous) {
  for (const old of previous) {
    assert((await context.cookies(old)).some(c => c.name === 'saved' && c.value === 'old'));
    const saved = await openSaved(context, old);
    await saved.close();
  }
  assert.equal((await context.cookies(origin)).length, 0);
  const tab = await context.newPage();
  await tab.goto(origin);
  await checkCaching(tab);
  assert(await tab.evaluate(async () => {
    const clean = !localStorage.length && !(await caches.keys()).length &&
      !(await indexedDB.databases()).length && !(await navigator.serviceWorker.getRegistrations()).length;
    if (!clean) return false;
    localStorage.setItem('sort', 'old');
    document.cookie = 'saved=old; Max-Age=3600; Path=/; Secure';
    const cache = await caches.open('old');
    await cache.put('/retained', new Response('old'));
    await new Promise((resolve, reject) => {
      const request = indexedDB.open('old');
      request.onupgradeneeded = () => request.result.createObjectStore('values').put('old', 'key');
      request.onerror = () => reject(request.error);
      request.onsuccess = () => { request.result.close(); resolve(); };
    });
    await navigator.serviceWorker.register('/worker.js');
    await navigator.serviceWorker.ready;
    return true;
  }), 'a replacement inherited an earlier origin’s browser state');
  await tab.waitForFunction(() => navigator.serviceWorker.controller !== null);
  const worker = await tab.goto(origin + '/retained');
  assert(worker.fromServiceWorker());
  assert.equal(await worker.text(), 'stored worker');
  await context.setOffline(true);
  try {
    const offline = await tab.reload();
    assert(offline.fromServiceWorker());
    assert.equal(await offline.text(), 'stored worker');
    assert(await tab.evaluate(() => fetch('/who', { cache: 'no-store' }).then(() => false, () => true)));
  } finally {
    await context.setOffline(false);
  }
  await tab.goBack();
  assert.equal(tab.url(), origin + '/');
  await tab.close();
}

async function checkCaching(page) {
  const headers = await page.evaluate(async () => {
    const entries = [];
    for (const cache of ['default', 'force-cache', 'no-cache']) {
      const response = await fetch('/cache', { cache });
      entries.push({
        visits: response.headers.get('x-visits'), revalidated: response.headers.get('x-revalidated'),
        vary: response.headers.get('vary'), encoding: response.headers.get('content-encoding'), body: await response.text(),
      });
    }
    await fetch('/cookies');
    return entries;
  });
  assert(headers.every(h => h.vary === 'Accept-Language' && h.encoding === 'gzip' && h.body === 'cache entry'));
  assert.deepEqual(headers.map(h => h.revalidated), ['no', 'no', 'yes']);
  assert.equal(headers[0].visits, headers[1].visits);
  assert.notEqual(headers[2].visits, headers[1].visits);
  const cookies = await page.context().cookies(page.url());
  assert.deepEqual(cookies.map(c => c.name).sort(), ['fixture', 'sealed']);
  assert.equal(await page.evaluate(() => document.cookie), 'fixture=one');
  // A script may write its own reserved-looking cookie; it still cannot
  // pass that value to an upstream or change the dashboard cookie.
  const who = await page.evaluate(async () => {
    document.cookie = '__Host-parcela-session=forged; Path=/; Secure';
    if (!document.cookie.includes('forged')) throw new Error('app cookie was not set');
    return fetch('/who').then(r => r.json());
  });
  assert.deepEqual(who.cookies.split('; ').sort(), ['fixture=one', 'sealed=two']);
}

async function openSaved(context, origin) {
  const tab = await context.newPage();
  const worker = await tab.goto(origin + '/retained');
  assert(worker.fromServiceWorker());
  assert.equal(await worker.text(), 'stored worker');
  assert(await tab.evaluate(async () => localStorage.getItem('sort') === 'old' &&
    (await indexedDB.databases()).some(db => db.name === 'old') &&
    await (await caches.match('/retained')).text() === 'old'));
  return tab;
}

export async function checkStopped(context, origin) {
  // Stopping network access must not promise to erase old service workers.
  const tab = await openSaved(context, origin);
  const blocked = await tab.evaluate(async () => {
    const response = await fetch('/who', { cache: 'no-store' });
    return response.status === 503 && response.headers.get('cache-control')?.includes('no-store');
  });
  assert(blocked);
  await tab.close();
}
