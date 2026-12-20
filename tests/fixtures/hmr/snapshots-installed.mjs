// Only called by the guarded --sibling guest, as the enrolled checkout owner.
import assert from 'node:assert/strict';
import { appendFileSync, existsSync, readFileSync, writeFileSync } from 'node:fs';
import { DatabaseSync } from 'node:sqlite';
import { setTimeout } from 'node:timers/promises';
import { confirm } from './dashboard-installed.mjs';

const policy = `data:
  files: [receipt.txt]
  sqlite: [items.sqlite]
`;
const manifest = `version: 1
project: sample
services:
  worker:
    command: exec /usr/bin/sleep 900
hooks:
  setup:
    command: 'echo attempt >> "$PARCELA_DATA_DIR/attempts" && test -f permit-setup'
` + policy;

const inventory = checkout => '/home/alice/.local/share/parcela/resources/' + checkout.workspace + '.json';
const resource = checkout => JSON.parse(readFileSync(inventory(checkout), 'utf8'));
const button = (where, name) => where.getByRole('button', { name, exact: true });
const dialog = page => page.getByRole('dialog');

async function openPlan(page, checkout) {
  const row = page.locator('article').filter({ has: page.getByText(checkout.path, { exact: true }) });
  await button(row, 'Start').click();
  const plan = dialog(page);
  await plan.getByText('Workspace data', { exact: true }).waitFor();
  return plan;
}

async function reviewSnapshot(page, checkout, name, source) {
  const plan = await openPlan(page, checkout);
  const action = source ? 'Restore snapshot' : 'Save snapshot';
  await button(plan, action).click();
  for (const file of ['receipt.txt', 'items.sqlite']) await plan.getByText(file, { exact: true }).waitFor();
  const input = plan.getByPlaceholder('Snapshot name');
  if (source) {
    await plan.getByRole('combobox', { name: 'Saved snapshots' }).selectOption(name);
    assert.equal(await input.inputValue(), name);
    for (const value of [source.path, source.workspace]) await plan.getByText(value, { exact: true }).waitFor();
  } else {
    await input.fill(name);
  }
  await button(plan, 'Review').click();
  await button(plan, action).waitFor();
  for (const value of [name, checkout.path]) await plan.getByText(value, { exact: true }).waitFor();
  if (source) {
    for (const value of [source.path, source.workspace, resource(source).snapshots[name]]) {
      await plan.getByText(value, { exact: true }).waitFor();
    }
  }
  return plan.locator('dt', { hasText: 'Data directory' }).evaluate(node => node.nextElementSibling.textContent);
}

function change(data, db, value) {
  writeFileSync(data + '/receipt.txt', value);
  db.prepare('INSERT OR REPLACE INTO items VALUES (1, ?)').run(value);
}

function verify(data, db, value) {
  assert.equal(readFileSync(data + '/receipt.txt', 'utf8'), value);
  assert.equal(db.prepare('SELECT value FROM items WHERE id = 1').get().value, value);
}

async function checkSetup(page, target, data, parcela) {
  const cli = (...args) => parcela('-w', target.workspace, ...args);
  const attempts = () => readFileSync(data + '/attempts', 'utf8');
  assert.throws(() => cli('up'), error => error.stderr?.includes('setup'));
  // An unsuccessful up can return while its supervisor is still releasing the lease.
  const deadline = Date.now() + 10000;
  while (cli('status').active) {
    assert(Date.now() < deadline, 'failed setup did not release the workspace');
    await setTimeout(100);
  }
  assert.equal(resource(target).setup.status, 'pending');
  assert.throws(() => cli('up'), error => error.stderr?.includes('setup_uncertain'));
  assert.equal(attempts(), 'attempt\n');
  await page.reload();
  const plan = await openPlan(page, target);
  await plan.getByText(/Setup was interrupted/).waitFor();
  assert.equal(await button(plan, 'Start environment').count(), 0);
  await button(plan, 'Allow retry').click();
  await plan.getByText(String(resource(target).setup.generation), { exact: true }).waitFor();
  await confirm(page, 'Allow retry', 'setup');
  assert.equal(attempts(), 'attempt\n');
  assert(!cli('status').active);
  writeFileSync(target.path + '/permit-setup', 'ok');
  const started = cli('up');
  assert(started.ready);
  assert.equal(cli('down', '--if-run', started.run).state, 'stopped');
  assert.equal(attempts(), 'attempt\nattempt\n');
  assert.equal(resource(target).setup.status, 'complete');
}

export async function exerciseSnapshots(browsers, source, data, parcela) {
  appendFileSync(source.path + '/parcela.yaml', policy);
  const db = new DatabaseSync(data + '/items.sqlite');
  try {
    db.exec('PRAGMA journal_mode=WAL; CREATE TABLE items(id INTEGER PRIMARY KEY, value TEXT)');
    for (const browser of browsers) {
      const page = browser.dashboard;
      const other = browsers.find(b => b !== browser).dashboard;
      const suffix = browser.name.toLowerCase();
      const name = 'baseline-' + suffix;
      change(data, db, name);
      assert(existsSync(data + '/items.sqlite-wal'));
      await page.reload();
      assert.equal(await reviewSnapshot(page, source, name), data);
      await confirm(page, 'Save snapshot', 'snapshot');
      change(data, db, 'source changed');
      await reviewSnapshot(page, source, name);
      const duplicate = await confirm(page, 'Save snapshot', 'snapshot', 409);
      assert.match((await duplicate.json()).error, /snapshot names are immutable/);

      const target = parcela('-C', source.path, 'create', 'copy-' + suffix);
      assert.equal(target.vcs, 'git');
      assert.notEqual(target.workspace, source.workspace);
      writeFileSync(target.path + '/parcela.yaml', manifest);
      const status = () => parcela('-w', target.workspace, 'status');
      assert(!status().active && !existsSync(inventory(target)));
      // Both sessions review an empty destination. Only one approval may initialize it.
      await Promise.all([page.reload(), other.reload()]);
      const dest = await reviewSnapshot(page, target, name, source);
      assert.notEqual(dest, data);
      assert.equal(await reviewSnapshot(other, target, name, source), dest);
      assert(!existsSync(dest));
      await confirm(page, 'Restore snapshot', 'restore');
      assert(!status().active && !existsSync(dest + '/attempts'));
      assert.equal(resource(target).data, dest);
      assert.equal(resource(target).restored_from, name);
      assert(!existsSync(dest + '/checkout'), 'undeclared source marker was restored');
      const copy = new DatabaseSync(dest + '/items.sqlite');
      try {
        verify(dest, copy, name);
        change(dest, copy, 'sibling changed');
        const stale = await confirm(other, 'Restore snapshot', 'restore', 409);
        assert.match((await stale.json()).error, /workspace_changed/);
        await checkSetup(page, target, dest, parcela);
        verify(dest, copy, 'sibling changed');
        verify(data, db, 'source changed');
        assert.equal(readFileSync(data + '/checkout', 'utf8'), source.path + '\n');
      } finally {
        copy.close();
      }
      console.log('PASS B8', browser.name, 'saved files and SQLite WAL, restored a stopped Git sibling, rejected overwrites and reviewed setup retry');
    }
  } finally {
    db.close();
  }
}
