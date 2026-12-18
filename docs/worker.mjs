// The documentation API and Markdown views read only the static Kiln build.
// Only anonymous CLI usage events can be forwarded to PostHog.
const POSTHOG = 'https://us.i.posthog.com/i/v0/e/';
const LIMIT = 2048;

const fields = {
  schema: (value) => value === 1,
  event: (value) => value === 'command',
  command: (value) => typeof value === 'string' && /^([a-z]+( [a-z]+)?)?$/.test(value) && value.length <= 32,
  flags: (value) => Array.isArray(value) && value.length <= 24 && value.every((flag) => typeof flag === 'string' && /^--[a-z][a-z-]{0,31}$/.test(flag)),
  exit: (value) => Number.isInteger(value) && value >= -1 && value <= 255,
  duration: (value) => ['<1s', '1-5s', '5-30s', '30s-2m', '>2m'].includes(value),
  version: (value) => typeof value === 'string' && /^\d+\.\d+\.\d+(\+[0-9a-z.]{1,40})?$/.test(value),
  channel: (value) => value === 'stable' || value === 'nightly',
  os: (value) => typeof value === 'string' && /^[a-z0-9_]{1,16}$/.test(value),
  arch: (value) => typeof value === 'string' && /^[a-z0-9_]{1,16}$/.test(value),
  install: (value) => ['install.sh', 'homebrew', 'cargo', 'mise', 'unknown'].includes(value),
  ci: (value) => typeof value === 'boolean',
  terminal: (value) => typeof value === 'boolean',
  json: (value) => typeof value === 'boolean',
  install_id: (value) => typeof value === 'string' && /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(value),
};

// The event with exactly the documented fields, or null when anything is missing or off.
export function validate(body) {
  if (!body || typeof body !== 'object' || Array.isArray(body)) return null;
  const event = {};
  for (const [name, valid] of Object.entries(fields)) {
    if (!valid(body[name])) return null;
    event[name] = body[name];
  }
  return Object.keys(body).length === Object.keys(fields).length ? event : null;
}

export function capture(event, key) {
  const { install_id: distinctId, event: name, ...properties } = event;
  return {
    api_key: key,
    event: name,
    distinct_id: distinctId,
    properties: { ...properties, $process_person_profile: false, $geoip_disable: true, $ip: null },
  };
}

function failure(request, status, code, message, headers = {}) {
  const body = request.method === 'HEAD' ? null : JSON.stringify({ error: { code, message } });
  return new Response(body, {
    status,
    headers: { 'content-type': 'application/json; charset=utf-8', 'cache-control': 'no-store', ...headers },
  });
}

function wrongMethod(request, allow) {
  return failure(request, 405, 'method_not_allowed', 'Allowed methods: ' + allow + '.', { allow });
}

async function telemetry(request, env, context) {
  if (request.method !== 'POST') return wrongMethod(request, 'POST');
  let event;
  try {
    const bytes = new Uint8Array(LIMIT);
    let size = 0;
    for await (const chunk of request.body ?? []) {
      if (size + chunk.length > LIMIT) return failure(request, 413, 'too_large', 'Event exceeds 2048 bytes.');
      bytes.set(chunk, size);
      size += chunk.length;
    }
    event = validate(JSON.parse(new TextDecoder().decode(bytes.subarray(0, size))));
  } catch {
    event = null;
  }
  if (!event) return failure(request, 400, 'invalid_event', 'Invalid telemetry event.');
  if (env.POSTHOG_KEY) {
    context.waitUntil(fetch(POSTHOG, {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify(capture(event, env.POSTHOG_KEY)),
    }).catch(() => {}));
  }
  return new Response(null, { status: 204 });
}

// Require an explicit Markdown preference. Browsers and generic HTTP clients get HTML.
function prefersMarkdown(accept) {
  const quality = Object.create(null);
  for (const range of (accept ?? '').toLowerCase().split(',')) {
    const [type, ...params] = range.split(';').map((field) => field.trim());
    const q = params.find((field) => field.startsWith('q='));
    const value = q === undefined ? 1 : Number(q.slice(2));
    if (value >= 0 && value <= 1) quality[type] = value;
  }
  const markdown = quality['text/markdown'];
  if (!markdown) return false;
  if ('text/html' in quality) return markdown > quality['text/html'];
  return markdown >= (quality['text/*'] ?? quality['*/*'] ?? 0);
}

function asset(request, env, path) {
  const url = new URL(request.url);
  url.pathname = path;
  return env.ASSETS.fetch(new Request(url, request));
}

function representation(request, response, { type, noindex, vary }) {
  const headers = new Headers(response.headers);
  if (type) headers.set('content-type', type + '; charset=utf-8');
  if (noindex) headers.set('x-robots-tag', 'noindex');
  if (vary) headers.append('vary', 'Accept');
  return new Response(request.method === 'HEAD' ? null : response.body, { status: response.status, headers });
}

async function api(request, env, path) {
  const match = /^\/api\/docs(?:\/([a-z0-9]+(?:-[a-z0-9]+)*))?(?:\.json)?$/.exec(path);
  if (!match) return failure(request, 404, 'not_found', 'Unknown endpoint. See /openapi.json.');
  if (!['GET', 'HEAD'].includes(request.method)) return wrongMethod(request, 'GET, HEAD');
  const slug = match[1];
  try {
    const response = await asset(request, env, slug ? '/api/docs/' + slug + '.json' : '/api/docs.json');
    if (slug && response.status === 404) {
      return failure(request, 404, 'not_found', 'Documentation page not found. List pages at /api/docs.');
    }
    if (response.ok || response.status === 304) {
      return representation(request, response, { type: 'application/json', noindex: true });
    }
  } catch {
    // Do not return infrastructure details to clients.
  }
  return failure(request, 503, 'unavailable', 'Documentation temporarily unavailable.');
}

async function page(request, env, path) {
  const direct = path.endsWith('.md');
  const negotiate = !direct && prefersMarkdown(request.headers.get('accept'));
  const known = /^\/(?:docs(?:\/[a-z0-9-]+)?|about|privacy|contact)?$/.test(path);
  const target = negotiate && known ? (path === '/' ? '/index.md' : path + '.md') : path;
  const response = await asset(request, env, target);
  if (response.status === 404) {
    const markdown = direct || negotiate;
    const type = markdown ? 'text/markdown' : 'text/html';
    const body = markdown
      ? '# Page not found\n\nBrowse the [documentation](https://parcela.run/docs) or [page index](https://parcela.run/llms.txt).\n'
      : (await env.ASSETS.fetch(new Request(new URL('/404', request.url)))).body;
    return new Response(request.method === 'HEAD' ? null : body, {
      status: 404,
      headers: { 'content-type': type + '; charset=utf-8', vary: 'Accept', 'x-robots-tag': 'noindex' },
    });
  }
  return representation(request, response, {
    type: target.endsWith('.md') ? 'text/markdown' : null,
    noindex: direct,
    vary: !direct,
  });
}

export default {
  async fetch(request, env, context) {
    const path = new URL(request.url).pathname;
    if (path === '/api/telemetry') return telemetry(request, env, context);
    if (path === '/api' || path.startsWith('/api/')) return api(request, env, path);
    if (!['GET', 'HEAD'].includes(request.method)) return wrongMethod(request, 'GET, HEAD');
    return page(request, env, path);
  },
};
