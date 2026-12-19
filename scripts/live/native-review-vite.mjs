// Trusted offline recipe, built into the HMR guest only. Never open a
// checkout on the host. The HTTP trigger accepts no path, text or command.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile, rename, writeFile } from 'node:fs/promises';
import { networkInterfaces } from 'node:os';
import { createServer, version } from 'vite';

assert.equal(process.getuid(), 1501);
assert.deepEqual(Object.keys(networkInterfaces()), ['lo']);
assert.match(await readFile('/proc/cmdline', 'utf8'), /\bparcela_review\b/);
const root = '/app/source';
const path = root + '/main.js';
const initial = await readFile(path, 'utf8');
assert.equal(initial.split('Revision 0').length, 2);
const digest = createHash('sha256').update(initial).digest('hex');
let revision = 0;
let writing = false;
const server = await createServer({
  root, cacheDir: '/runtime/cache', configFile: false, envFile: false,
  server: { host: '127.0.0.1', port: Number(process.env.PORT), strictPort: true,
    cors: false, fs: { strict: true, allow: [root] } },
  plugins: [{
    name: 'review-fixture',
    configureServer(vite) {
      vite.middlewares.use(async (req, res, next) => {
        if (req.url !== '/edit') return next();
        if (req.method !== 'POST' || writing || revision >= 12) return res.writeHead(409).end();
        writing = true;
        try {
          const changed = initial.replace('Revision 0', 'Revision ' + (revision + 1));
          await writeFile('/app/new.js', changed, { flag: 'wx', mode: 0o600 });
          await rename('/app/new.js', path);
          res.writeHead(200, { 'Content-Type': 'application/json' });
          res.end(JSON.stringify({ revision: ++revision, digest, version, uid: process.getuid() }));
        } catch (error) {
          next(error);
        } finally {
          writing = false;
        }
      });
    }
  }]
});
await server.listen();
