// HTTPS origin reuse experiment. No system trust or real browser profile.
// From the checkout with docs dependencies available, run
//   node scripts/check-origin-reuse.cjs
// PARCELA_PLAYWRIGHT_MODULE and PARCELA_CHROMIUM_EXECUTABLE override local defaults.
const os = require('node:os')
const fs = require('node:fs')
const path = require('node:path')
const https = require('node:https')
const { execFileSync } = require('node:child_process')
const { createHash, X509Certificate } = require('node:crypto')
const assert = require('node:assert/strict')
const { chromium } = require(process.env.PARCELA_PLAYWRIGHT_MODULE || '../docs/node_modules/playwright')
const [first, second] = [32471, 32472]
const hostname = 'orchard.localhost'
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'parcela-origin-'))
process.env.TMPDIR = tmp
const servers = new Set()
let browser, tls, pin

function prepareTls() {
  const keyFile = path.join(tmp, 'key.pem')
  const certFile = path.join(tmp, 'cert.pem')
  execFileSync('openssl', [
    'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-days', '1',
    '-subj', '/CN=orchard.localhost',
    '-addext', 'subjectAltName=DNS:orchard.localhost,DNS:meadow.localhost',
    '-addext', 'basicConstraints=critical,CA:FALSE',
    '-addext', 'extendedKeyUsage=serverAuth',
    '-keyout', keyFile, '-out', certFile
  ], {stdio: ['ignore', 'ignore', 'pipe'], env: {HOME: tmp, TMPDIR: tmp, PATH: process.env.PATH}})
  tls = {key: fs.readFileSync(keyFile), cert: fs.readFileSync(certFile)}
  const certificate = new X509Certificate(tls.cert)
  for (const host of [hostname, 'meadow.localhost']) assert.equal(certificate.checkHost(host), host)
  pin = createHash('sha256').update(certificate.publicKey.export({type: 'spki', format: 'der'})).digest('base64')
}

async function start(port, version) {
  const server = https.createServer(tls, (req, res) => {
    const send = (type, value) => {
      res.writeHead(200, { 'Content-Type': type, 'Cache-Control': 'no-store' })
      res.end(value)
    }
    if (req.url === '/banner') return send('text/plain', version + ' banner')
    if (req.url === '/sw.js') {
      if (version === 'B') {
        res.writeHead(404)
        return res.end()
      }
      return send('text/javascript', `
        self.addEventListener('fetch', event => {
          if (new URL(event.request.url).pathname === '/banner')
            event.respondWith(new Response('A banner'))
        })
      `)
    }
    if (version === 'A') return send('text/html', '<h1>A</h1>')
    const theme = req.headers.cookie?.split('; ').includes('theme=dark') ? 'dark' : 'light'
    send('text/html', `
      <h1>B</h1><p id="theme">${theme}</p><p id="sort"></p><p id="label"></p><p id="banner"></p>
      <script>
        (async () => {
          document.querySelector('#sort').textContent = localStorage.getItem('sort') ?? 'recent'
          const label = await caches.match('/label')
          document.querySelector('#label').textContent = label ? await label.text() : 'B label'
          document.querySelector('#banner').textContent = await (await fetch('/banner')).text()
        })()
      </script>
    `)
  })
  await new Promise((resolve, reject) => {
    server.once('error', reject)
    server.listen(port, '127.0.0.1', resolve)
  })
  servers.add(server)
}

async function stop() {
  if (browser) await browser.close()
  browser = null
  for (const server of servers) {
    await new Promise(resolve => server.close(resolve))
    servers.delete(server)
  }
}

async function open() {
  browser = await chromium.launchPersistentContext(path.join(tmp, 'profile'), {
    headless: true, executablePath: process.env.PARCELA_CHROMIUM_EXECUTABLE,
    env: { HOME: tmp, TMPDIR: tmp, XDG_CONFIG_HOME: tmp, XDG_CACHE_HOME: tmp, PATH: process.env.PATH },
    args: ['--ignore-certificate-errors-spki-list=' + pin, '--no-proxy-server', '--disable-background-networking', '--host-resolver-rules=MAP *.localhost 127.0.0.1, MAP * ~NOTFOUND']
  })
  return browser.pages()[0]
}

async function test() {
  prepareTls()
  await start(first, 'A')
  const seed = await open()
  const origin = 'https://' + hostname + ':' + first
  await seed.goto(origin)
  assert.equal(await seed.evaluate(() => window.isSecureContext), true)
  await seed.evaluate(async () => {
    document.cookie = 'theme=dark; Path=/; Max-Age=3600; Secure; SameSite=Lax'
    localStorage.setItem('sort', 'oldest')
    await (await caches.open('ui')).put('/label', new Response('A label'))
    await navigator.serviceWorker.register('/sw.js')
    await Promise.race([navigator.serviceWorker.ready, new Promise((_, reject) =>
      setTimeout(() => reject(new Error("Service worker did not activate")), 10000))])
  })
  const [cookie] = await browser.cookies(origin)
  assert.equal(cookie.secure, true)
  assert.equal(cookie.domain, hostname)
  await stop()
  await start(first, 'B')
  await start(second, 'B')
  const page = await open()
  const rows = []
  for (const url of ['https://meadow.localhost:' + first, 'https://' + hostname + ':' + second, origin]) {
    await page.goto(url, {timeout: 10000})
    await page.locator('#banner').waitFor({timeout: 5000})
    rows.push({url, display: (await page.locator('body').innerText()).split(/\n+/),
      worker: await page.evaluate(() => Boolean(navigator.serviceWorker.controller))})
  }
  console.log(JSON.stringify({browser: await page.evaluate(() => navigator.userAgent), seed: origin, secureContext: true, cookie: {domain: cookie.domain, secure: cookie.secure}, rows}, null, 2))
  assert.deepEqual(rows.map(r => [...r.display,r.worker]), [
    ['B','light','recent','B label','B banner',false],
    ['B','dark','recent','B label','B banner',false],
    ['B','dark','oldest','A label','A banner',true]
  ])
}
test().finally(async () => {
  try { await stop() } finally { fs.rmSync(tmp, {recursive: true}) }
}).catch(err => { console.error(err); process.exitCode = 1 })
