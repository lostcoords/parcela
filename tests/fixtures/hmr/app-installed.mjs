// This is Alice's supervised application in the VM. Vite serves the checkout.
import { createServer } from 'vite';
import { watchFile } from 'node:fs';
import { gzipSync } from 'node:zlib';

const hostname = new URL(process.env.PARCELA_URL).hostname;
const allowedHosts = [hostname, ...(process.env.PARCELA_CANDIDATE_ORIGINS || '')
  .split(',').filter(Boolean).map(origin => new URL(origin).hostname)];
const port = Number(process.env.PORT);
const vite = await createServer({
  root: process.cwd(), configFile: false, envFile: false, logLevel: 'error',
  plugins: [{ name: 'fixture', configureServer(server) { server.middlewares.use(handle); } }],
  cacheDir: '.cache', server: { host: '127.0.0.1', port, allowedHosts, strictPort: true },
});
let visits = 0;
function handle(req, res, next) {
  const { pathname } = new URL(req.url, process.env.PARCELA_URL);
  if (pathname === '/who') {
    res.writeHead(200, { 'Content-Type': 'application/json', 'Cache-Control': 'no-store' });
    res.end(JSON.stringify({ uid: process.getuid(), pid: process.pid, host: req.headers.host,
      cookies: req.headers.cookie || '' }));
  } else if (pathname === '/cookies') {
    res.writeHead(200, { 'Set-Cookie': [
      'fixture=one; Secure; Path=/', 'sealed=two; Secure; HttpOnly; Path=/',
      '__Host-parcela-session=forged; Secure; Path=/', 'broad=denied; Secure; Domain=' + hostname + '; Path=/',
    ] });
    res.end('ok');
  } else if (pathname === '/events') {
    res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-store' });
    let sequence = 0;
    const timer = setInterval(() => res.write(`data: ${++sequence}\n\n`), 100);
    res.on('close', () => clearInterval(timer));
  } else if (pathname === '/cache') {
    visits++;
    const valid = req.headers['if-none-match'] === '"fixture"';
    res.writeHead(valid ? 304 : 200, { ETag: '"fixture"', Vary: 'Accept-Language',
      'Content-Encoding': 'gzip', 'Cache-Control': 'private, max-age=120',
      'X-Visits': visits, 'X-Revalidated': valid ? 'yes' : 'no' });
    res.end(valid ? undefined : gzipSync('cache entry'));
  } else if (pathname === '/worker.js') {
    res.writeHead(200, { 'Content-Type': 'text/javascript', 'Cache-Control': 'no-store' });
    res.end(`
      self.addEventListener('activate', event => event.waitUntil(self.clients.claim()));
      self.addEventListener('fetch', event => {
        if (new URL(event.request.url).pathname === '/retained')
          event.respondWith(new Response('stored worker'));
      });
    `);
  } else next();
}
await vite.listen();
// The installed dashboard test can fail just Vite after both routes are up.
watchFile('.fail-web', { interval: 100, persistent: false }, marker => {
  if (marker.isFile()) process.exit(23);
});
console.log('Alice only <img src=x onerror="window.leaked=true">');
