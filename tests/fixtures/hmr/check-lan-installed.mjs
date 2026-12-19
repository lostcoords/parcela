// Only in the no-NIC LAN guest. Separate users and network namespaces
// exchange a public URL and comparison code through anonymous pipes.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtemp, rm } from 'node:fs/promises';
import { createInterface } from 'node:readline';
import { testProfile } from './browser.mjs';

const directory = await mkdtemp('/tmp/parcela-lan-');
const profile = testProfile(directory);
const role = process.argv[2];
const input = createInterface({ input: process.stdin });
const lines = input[Symbol.asyncIterator]();
const send = value => process.stdout.write(value + '\n');
async function read() {
  const { done, value } = await lines.next();
  assert(!done, 'other browser disconnected');
  return value;
}
const cli = (...args) => JSON.parse(execFileSync('parcela', ['--json', ...args], { timeout: 10000 }));
const button = (page, name) => page.getByRole('button', { name, exact: true });
let context;

async function owner() {
  const state = cli('status');
  assert(state.ready && state.shares.length === 0 && state.endpoints[0].lan_candidate);
  const expected = state.endpoints[0].url.replace('.localhost:', '.local:');
  context = await profile.open();
  const page = await context.newPage();
  page.setDefaultTimeout(13500);
  const dialog = page.locator('dialog');
  async function confirm(name) {
    await dialog.getByText(expected, { exact: true }).waitFor();
    await button(dialog, name).click();
    await dialog.waitFor({ state: 'hidden' });
  }
  await page.goto(cli('ui').launch);
  await page.locator('article .disclosure').first().click();
  assert.equal(new URL(page.url()).hash, '');
  await button(page, 'Share on LAN').click();
  await confirm('Share on LAN');
  await button(page, 'Manage access').click();
  await page.getByText('Waiting for a browser to request access.').waitFor();
  const grant = cli('status').shares[0];
  assert.equal(grant.url, expected);
  assert.equal(grant.state, 'published');
  send(grant.url);
  const code = await read();
  assert(/^[A-F0-9]{4}-[A-F0-9]{4}$/.test(code));
  await page.getByText(code, { exact: true }).waitFor();
  await button(page, 'Approve browser').click();
  await dialog.getByText(code, { exact: true }).waitFor();
  await dialog.getByText('192.168.52.2', { exact: true }).waitFor();
  await confirm('Approve browser');
  send('approved');
  assert.equal(await read(), 'streaming');
  await button(page, 'Revoke access').click();
  await confirm('Revoke access');
  assert.equal(await read(), 'revoked');
  await button(page, 'End sharing').click();
  await confirm('End sharing');
  const final = cli('status');
  assert.deepEqual(final.shares, []);
  assert.equal(final.run, state.run);
  assert.equal(final.owner_pid, state.owner_pid);
  assert(final.ready);
  send('ended');
}

async function visitor() {
  const origin = await read();
  const url = new URL(origin);
  assert.equal(url.protocol, 'https:');
  assert.equal(url.port, '32443');
  assert.equal(origin, url.origin);
  context = await profile.open({ lanHost: url.hostname });
  const page = await context.newPage();
  page.setDefaultTimeout(13000);
  const first = await page.goto(origin + '/');
  assert.equal(first.status(), 403);
  assert(page.url() === origin + '/');
  assert.equal(await page.locator('a').getAttribute('href'), '/_parcela/certificate');
  await button(page, 'Request access').click();
  const code = await page.locator('output').textContent();
  assert(/^[A-F0-9]{4}-[A-F0-9]{4}$/.test(code));
  send(code);
  assert.equal(await read(), 'approved');
  await button(page, 'Open app').click();
  await page.waitForURL(origin + '/');
  const response = await page.evaluate(async () => (await fetch('/private?x=a%2Fb')).json());
  assert.equal(response.host, url.host);
  assert.equal(response.path, '/private?x=a%2Fb');
  assert.equal(response.cookies, 'app=kept');
  const cookies = await context.cookies(origin);
  assert.deepEqual(cookies.map(c => c.name).sort(), ['__Host-parcela-access', 'app']);
  const grant = cookies.find(c => c.name === '__Host-parcela-access');
  assert(grant.secure && grant.httpOnly && grant.sameSite === 'Strict' && grant.domain === url.hostname);
  await page.evaluate(() => new Promise((resolve, reject) => {
    window.lost = false;
    const events = new EventSource('/events');
    events.onmessage = () => resolve();
    events.onerror = () => { events.close(); window.lost = true; reject(new Error('events interrupted')); };
  }));
  send('streaming');
  await page.waitForFunction(() => window.lost);
  assert.equal(await page.evaluate(async () => (await fetch('/')).status), 403);
  send('revoked');
  assert.equal(await read(), 'ended');
  await assert.rejects(page.goto(origin + '/'), /net::ERR_/);
}

const limit = setTimeout(() => { console.error('LAN browser deadline', role); process.exit(2); }, 50000);
try {
  profile.install('/etc/parcela/root.crt');
  if (role === 'owner') await owner();
  else if (role === 'visitor') await visitor();
  else throw new Error('unexpected role');
} finally {
  input.close();
  process.stdin.destroy();
  await context?.close();
  await rm(directory, { recursive: true, force: true });
  clearTimeout(limit);
}
