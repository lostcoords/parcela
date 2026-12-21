// The documentation API and Markdown views read only the static Kiln build.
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
  async fetch(request, env) {
    const path = new URL(request.url).pathname;
    if (path === '/api' || path.startsWith('/api/')) return api(request, env, path);
    if (!['GET', 'HEAD'].includes(request.method)) return wrongMethod(request, 'GET, HEAD');
    return page(request, env, path);
  },
};
