// One disposable checkout per owner, alongside the API checks on the original.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { testProfile } from './browser.mjs';

const { HOME: home, USER: user } = process.env;
assert.equal(process.argv[1], '/suite/check-retention-installed.mjs');
assert.notEqual(process.getuid(), 0);
assert(['alice', 'bob'].includes(user) && home === '/home/' + user);
assert(readFileSync('/proc/cmdline', 'utf8').split(/\s+/).includes('parcelavm'));
assert.deepEqual(readdirSync('/sys/class/net'), ['lo']);
const binaries = { Chromium: '/usr/lib/chromium/chromium', Brave: '/opt/brave-bin/brave' };
const brand = process.argv[2];
assert(Object.hasOwn(binaries, brand));
process.env.PARCELA_CHROMIUM_EXECUTABLE = binaries[brand];

const project = home + '/review';
const setup = project + '/setup-count';
const resources = home + '/.local/share/parcela/resources/';
mkdirSync(project);
copyFileSync(home + '/demo/parcela.yaml', project + '/parcela.yaml');

function cli(...args) {
  return JSON.parse(execFileSync('/usr/local/bin/parcela', ['--json', '-C', project, ...args],
    { timeout: 12000, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] }));
}

function stopped() {
  const state = cli('status');
  assert(!state.active && !existsSync(setup), 'setup ran without an explicit start');
  return state.workspace;
}

function denied() {
  assert.throws(() => cli('up'), error => error.stderr?.includes('retained_data'));
  return stopped();
}

const notices = new Map(readdirSync(resources).filter(file => file.endsWith('.retained'))
  .map(file => [file.split('.')[0], JSON.parse(readFileSync(resources + file))]));
const original = [...notices.values()].find(record => record.source === home + '/demo');
assert(original && original.project === 'demo');

function publish(name) {
  const record = { ...original, data: home + '/' + name };
  const raw = JSON.stringify(record);
  const id = createHash('sha256').update(raw).digest('hex');
  writeFileSync(resources + id + '.retained', raw, { flag: 'wx', mode: 0o600 });
  notices.set(id, record);
}

const workspace = denied();
const profile = testProfile(mkdtempSync('/tmp/retention-'));
profile.install('/etc/parcela/root.crt');
const context = await profile.open({ nativeResolution: true });
context.setDefaultTimeout(8000);
const page = await context.newPage();
const { launch } = cli('ui');
const origin = new URL(launch).origin;
const api = origin + '/api/workspaces/' + workspace + '/';
const row = page.locator('article').filter({ hasText: project });
const dialog = page.getByRole('dialog');
const button = (name, where = dialog) => where.getByRole('button', { name, exact: true });
const empty = 'Use empty data';
const keep = 'Keep workspace data';
const start = 'Start environment';

async function click(name, action, status = 200) {
  const [reply] = await Promise.all([
    page.waitForResponse(api + action),
    button(name, action === 'plan' ? row : dialog).click()
  ]);
  assert.equal(reply.status(), status, name + ' ' + action + ' returned ' + reply.status());
  return reply.json();
}

async function review(choice) {
  const { data } = await click('Start', 'plan');
  await button(choice).waitFor();
  for (const label of [empty, keep, start]) {
    assert.equal(await button(label).count(), Number(label === choice));
  }
  const visible = dialog.locator('dl').filter({ has: page.getByText('Notice', { exact: true }) });
  const shown = await visible.evaluateAll(lists => lists.map(list =>
    Array.from(list.querySelectorAll('dd'), field => field.textContent)));
  assert.deepEqual(shown, [...notices].sort().map(([id, r]) => [id, r.project, r.source, r.data]));
  if (choice === empty) assert.equal(data.resource, null);
  else await dialog.getByText(data.resource.data, { exact: true }).waitFor();
  return data.resource;
}

async function decide(choice, reserved = null) {
  for (const stale of [true, false]) {
    assert.deepEqual(await review(choice), reserved);
    await click(choice, 'prepare');
    await button(choice).waitFor();
    if (stale) {
      // The owner discovers another matching store after opening confirmation.
      publish(reserved ? 'late-keep' : 'late-empty');
      await click(choice, 'fresh', 409);
      const alert = dialog.getByRole('alert');
      await alert.waitFor();
      assert.match(await alert.innerText(), /retained data changed/);
      assert.equal(await button(choice).count(), 0);
      await button('Cancel').click();
      assert.equal(denied(), workspace);
      await page.reload();
    } else {
      await click(choice, 'fresh');
      await dialog.waitFor({ state: 'hidden' });
      assert.equal(stopped(), workspace);
    }
  }
}

try {
  const login = page.waitForResponse(origin + '/api/login');
  await page.goto(launch);
  assert.equal((await login).status(), 200);
  assert.equal(page.url(), origin + '/');
  await decide(empty);
  const reserved = await review(start);
  await button('Cancel').click();
  assert.deepEqual(readdirSync(reserved.data), []);
  const inode = statSync(reserved.data).ino;
  const marker = reserved.data + '/keep-me';
  writeFileSync(marker, 'owner data', { flag: 'wx' });
  publish('after-reservation');
  assert.equal(denied(), workspace);
  await page.reload();
  await decide(keep, reserved);
  const kept = await review(start);
  assert.notEqual(kept.reviewed_retention, reserved.reviewed_retention);
  assert.deepEqual(kept, { ...reserved, reviewed_retention: kept.reviewed_retention });
  assert.equal(statSync(reserved.data).ino, inode);
  assert.equal(readFileSync(marker, 'utf8'), 'owner data');
  assert.equal(stopped(), workspace);
  await click(start, 'up');
  const running = cli('status', '--wait');
  assert(running.active);
  assert.equal(readFileSync(setup, 'utf8'), process.getuid() + '\n');
  assert.equal(cli('down', '--if-run', running.run).state, 'stopped');
  console.log(context.browser().version());
} finally {
  await context.close();
}
