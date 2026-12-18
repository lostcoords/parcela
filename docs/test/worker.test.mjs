import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import worker, { validate, capture } from '../worker.mjs';
import { renderCard } from '../og.mjs';

const event = {
  schema: 1, event: 'command', command: 'proxy install', flags: ['--json'], exit: 0, duration: '<1s',
  version: '0.5.0', channel: 'stable', os: 'macos', arch: 'aarch64', install: 'homebrew',
  ci: false, terminal: true, json: true, install_id: '4208b56a-3d78-451f-8c9d-889a2e13a766',
};

test('a CLI event is accepted and anything else is rejected', () => {
  assert.deepEqual(validate(event), event);
  assert.equal(validate({ ...event, install: 'mise' }).install, 'mise');
  for (const [name, value] of [['path', '/Users/me'], ['command', 'up /Users/me'], ['flags', ['--name=client']], ['version', '1.0.0 /tmp'], ['install_id', 'me@example.com']]) {
    assert.equal(validate({ ...event, [name]: value }), null, `${name}=${JSON.stringify(value)} is rejected`);
  }
  assert.equal(capture(event, 'key').properties.$process_person_profile, false, 'events are anonymous');
});

test('the endpoint takes valid events and refuses the rest', async () => {
  const respond = (body) => worker.fetch(new Request('https://parcela.run/api/telemetry', { method: 'POST', body }), {}, { waitUntil() {} });
  assert.equal((await respond(JSON.stringify(event))).status, 204);
  assert.equal((await respond('{"schema":1}')).status, 400);
  assert.equal((await respond('x'.repeat(5000))).status, 413);
});

test('cards are 1200x630', () => {
  const png = renderCard({ title: 'Configuration', description: 'Parcela reads parcela.yaml from the root of your checkout.' });
  assert.deepEqual([png.readUInt32BE(16), png.readUInt32BE(20)], [1200, 630]);
});

const spec = JSON.parse(readFileSync(new URL('../public/openapi.json', import.meta.url)));
const page = {
  slug: 'cli', title: 'CLI', description: 'Commands',
  url: 'https://parcela.run/docs/cli', markdown_url: 'https://parcela.run/docs/cli.md',
};
const assets = new Map([
  ['/', '<h1>Home</h1>'], ['/index.md', '# Home'],
  ['/docs/cli', '<h1>CLI</h1>'], ['/docs/cli.md', '# CLI'],
  ['/404', '<h1>Missing</h1>'],
  ['/api/docs.json', JSON.stringify({ pages: [page] })],
  ['/api/docs/cli.json', JSON.stringify({ ...page, markdown: '# CLI' })],
]);

async function request(path, { accept, method = 'GET', body } = {}) {
  const headers = accept ? { accept } : {};
  const req = new Request('https://parcela.run' + path, { method, headers, body });
  return worker.fetch(req, { ASSETS: {
    async fetch(asset) {
      const value = assets.get(new URL(asset.url).pathname);
      if (!value) return new Response(null, { status: 404 });
      return new Response(value, { headers: { vary: 'Accept-Encoding', etag: '"example"' } });
    },
  } });
}

test('only explicit, preferred Markdown overrides HTML, with cache variants preserved', async () => {
  for (const accept of [
    undefined, '*/*', 'text/*', 'text/markdown;q=0', 'text/markdown;q=0.1, text/html',
    'text/markdown, text/html', 'text/markdown;q=0.5, */*;q=0.8', 'text/markdown;q=oops',
  ]) {
    const response = await request('/', { accept });
    assert.equal(await response.text(), '<h1>Home</h1>', accept);
    assert.equal(response.headers.get('vary'), 'Accept-Encoding, Accept');
    assert.equal(response.headers.get('x-robots-tag'), null);
  }
  for (const accept of ['text/markdown', 'TEXT/MARKDOWN, */*', 'text/html;q=0.3, text/markdown; q=0.6']) {
    const response = await request('/?ref=test', { accept });
    assert.equal(await response.text(), '# Home', accept);
    assert.match(response.headers.get('content-type'), /^text\/markdown/);
    assert.equal(response.headers.get('vary'), 'Accept-Encoding, Accept');
    assert.equal(response.headers.get('etag'), '"example"');
  }
});

test('direct Markdown and HEAD use the same content as negotiated pages', async () => {
  const direct = await request('/docs/cli.md');
  assert.equal(direct.headers.get('x-robots-tag'), 'noindex');
  assert.match(direct.headers.get('content-type'), /^text\/markdown/);
  assert.equal(await direct.text(), await (await request('/docs/cli', { accept: 'text/markdown' })).text());
  const head = await request('/docs/cli', { method: 'HEAD', accept: 'text/markdown' });
  assert.equal(head.status, 200);
  assert.match(head.headers.get('content-type'), /^text\/markdown/);
  assert.equal(head.body, null);
});

test('missing pages retain 404 and link to the index in Markdown', async () => {
  const html = await request('/missing');
  assert.equal(html.status, 404);
  assert.equal(await html.text(), '<h1>Missing</h1>');
  for (const path of ['/missing', '/docs/missing', '/docs/missing.md']) {
    const response = await request(path, { accept: 'text/markdown' });
    assert.equal(response.status, 404);
    assert.match(response.headers.get('content-type'), /^text\/markdown/);
    assert.match(await response.text(), /https:\/\/parcela.run\/llms.txt/);
  }
});

test('OpenAPI describes the public read-only endpoints and both accept HEAD and .json', async () => {
  assert.match(spec.openapi, /^3\.1\./);
  assert.deepEqual(Object.keys(spec.paths).sort(), ['/api/docs', '/api/docs/{slug}']);
  for (const [path, operations] of Object.entries(spec.paths)) {
    assert.deepEqual(Object.keys(operations), ['get']);
    assert.ok(operations.get.operationId);
    const detail = path.includes('{slug}');
    for (const suffix of ['', '.json']) {
      const url = path.replace('{slug}', page.slug) + suffix;
      const response = await request(url, { accept: 'text/markdown' });
      assert.equal(response.status, 200);
      assert.match(response.headers.get('content-type'), /^application\/json/);
      assert.equal(response.headers.get('x-robots-tag'), 'noindex');
      assert.deepEqual(await response.json(), detail ? { ...page, markdown: '# CLI' } : { pages: [page] });
      const head = await request(url, { method: 'HEAD' });
      assert.equal(head.status, 200);
      assert.equal(head.body, null);
    }
  }
});

test('API errors are JSON, describe permitted methods and keep input private', async () => {
  for (const [path, method, status, allow, body] of [
    ['/api', 'GET', 404], ['/api/private', 'GET', 404], ['/api/docs/private', 'GET', 404],
    ['/api/docs/cli%2Fprivate', 'GET', 404], ['/api/docs/cli', 'POST', 405, 'GET, HEAD'],
    ['/api/telemetry', 'GET', 405, 'POST'], ['/api/telemetry', 'POST', 400, undefined, 'private'],
    ['/api/telemetry', 'POST', 413, undefined, 'private' + 'é'.repeat(1024)],
  ]) {
    const response = await request(path, { method, body });
    assert.equal(response.status, status);
    if (allow) assert.equal(response.headers.get('allow'), allow);
    assert.match(response.headers.get('content-type'), /^application\/json/);
    const { error } = await response.json();
    assert.ok(error.code && error.message);
    assert.doesNotMatch(JSON.stringify(error), /private/);
  }
  assert.equal((await request('/api/unknown', { method: 'HEAD' })).body, null);
});

test('asset errors return a generic 503 instead of leaking diagnostics', async () => {
  const response = await worker.fetch(new Request('https://parcela.run/api/docs'), {
    ASSETS: { fetch() { throw new Error('private'); } },
  });
  assert.equal(response.status, 503);
  assert.equal((await response.json()).error.code, 'unavailable');
});

// Run against a local Wrangler serving the Kiln build with PARCELA_DOCS_TEST_PORT=<port> npm test.
if (process.env.PARCELA_DOCS_TEST_PORT) {
  test('Wrangler serves each Kiln page through both public representations and the API', async () => {
    const port = Number(process.env.PARCELA_DOCS_TEST_PORT);
    assert.ok(Number.isInteger(port) && port > 0 && port <= 65535);
    const get = (path, accept = '*/*', method = 'GET') =>
      fetch('http://127.0.0.1:' + port + path, { headers: { accept }, method, redirect: 'error' });
    const specResponse = await get('/openapi.json');
    assert.deepEqual(await specResponse.json(), spec);
    const index = await get('/api/docs');
    assert.equal(index.status, 200);
    const { pages } = await index.json();
    assert.ok(pages.some((item) => item.slug === 'cli'));
    for (const item of pages) {
      assert.deepEqual(Object.keys(item).sort(), [...spec.components.schemas.Page.required].sort());
      const path = new URL(item.url).pathname;
      const html = await get(path, 'text/html, text/markdown;q=0.2');
      assert.equal(html.status, 200, path);
      assert.match(html.headers.get('content-type'), /^text\/html/);
      assert.match(html.headers.get('vary'), /\bAccept\b/);
      await html.body.cancel();
      const detail = await get('/api/docs/' + item.slug);
      const direct = await get(new URL(item.markdown_url).pathname);
      const markdown = await get(path, 'text/markdown');
      assert.match(direct.headers.get('content-type'), /^text\/markdown/);
      assert.match(markdown.headers.get('content-type'), /^text\/markdown/);
      assert.match(markdown.headers.get('vary'), /\bAccept\b/);
      const content = await direct.text();
      assert.equal(await markdown.text(), content, path);
      assert.deepEqual(await detail.json(), { ...item, markdown: content });
      const head = await get('/api/docs/' + item.slug + '.json', '*/*', 'HEAD');
      assert.equal(head.status, 200);
      assert.equal(head.body, null);
    }
    for (const [path, accept, type] of [
      ['/missing', 'text/html', /^text\/html/], ['/missing', 'text/markdown', /^text\/markdown/],
      ['/docs/missing', 'text/markdown', /^text\/markdown/], ['/api/missing', '*/*', /^application\/json/],
    ]) {
      const response = await get(path, accept);
      assert.equal(response.status, 404, path);
      assert.match(response.headers.get('content-type'), type, path);
      assert.ok((await response.text()).length > 20);
    }
  });
}
