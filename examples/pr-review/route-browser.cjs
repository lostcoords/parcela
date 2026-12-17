// Trusted driver only. No browser listener, profile reuse or network fallback.
const assert = require('node:assert/strict')
const { createInterface } = require('node:readline')
const { chromium } = require('playwright')

const input = createInterface({ input: process.stdin })
const lines = input[Symbol.asyncIterator]()
async function receive() {
  const { value, done } = await lines.next()
  if (done) throw new Error('Reviewer channel closed')
  return JSON.parse(value)
}

async function session(browser, reviewer) {
  const context = await browser.newContext({ serviceWorkers: 'block', acceptDownloads: false })
  await context.route('**/*', async route => {
    const request = route.request()
    if (request.method() !== 'GET' || !request.isNavigationRequest()) return route.abort()
    const url = new URL(request.url())
    process.stdout.write(JSON.stringify([reviewer, url.origin, url.pathname + url.search]) + '\n')
    const body = await receive()
    await route.fulfill({
      status: body === 'denied' ? 403 : 200,
      headers: {
        'Content-Type': 'text/plain; charset=utf-8',
        'Content-Security-Policy': "default-src 'none'; sandbox",
        'X-Content-Type-Options': 'nosniff',
        'Cache-Control': 'no-store'
      },
      body
    })
  })
  return context.newPage()
}

async function check(page, url, expected) {
  const response = await page.goto(url)
  assert.equal(response.status(), expected === 'denied' ? 403 : 200)
  assert.equal(await page.locator('body').innerText(), expected)
  assert.equal(await page.evaluate(() => document.contentType), 'text/plain')
  assert.equal(await page.evaluate(() => document.scripts.length), 0)
  assert.equal(await page.evaluate(() => window.untrusted), undefined)
  assert.doesNotMatch(JSON.stringify(await response.allHeaders()), /guest-only|set-cookie|refresh/i)
}

async function main() {
  const [a, b, c] = await receive()
  const browser = await chromium.launch({ headless: true, chromiumSandbox: true, executablePath: '/usr/bin/chromium' })
  try {
    const alice = await session(browser, 'a')
    const bob = await session(browser, 'b')
    await alice.context().addCookies([{ url: a, name: 'session', value: 'alice-only', httpOnly: true }])
    await check(alice, a, 'fixture a')
    assert.deepEqual((await alice.context().cookies(a)).map(cookie => cookie.name), ['session'])
    await check(bob, a, 'denied')
    assert.deepEqual(await bob.context().cookies(a), [])
    await check(bob, b, 'fixture b')
    await check(await session(browser, 'c'), c, 'denied')
    await check(alice, b, 'denied')
    await check(alice, a + '/_parcela/status', 'denied')
    await check(alice, a + '/ws', 'denied')
    await check(alice, a, 'fixture a')
    process.stdout.write('["revoke-a","",""]\n')
    assert.equal(await receive(), 'revoked')
    await alice.context().close()
    assert(alice.isClosed())
    const replacement = await session(browser, 'a')
    await check(replacement, a, 'denied')
    assert.deepEqual(await replacement.context().cookies(a), [])
    await check(bob, b, 'fixture b')
  } finally {
    await browser.close()
    input.close()
  }
}

main().catch(error => {
  console.error(error.message.split('\n')[0])
  process.exitCode = 1
})
