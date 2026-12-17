import assert from 'node:assert/strict';
import { existsSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { test } from 'node:test';
import { chromium } from 'playwright';

const output = new URL('../../target/docs/', import.meta.url);

test('the static homepage, search and docs work with the installed UI kit', async t => {
  const browser = await chromium.launch({ executablePath: process.env.PARCELA_CHROMIUM_EXECUTABLE });
  t.after(() => browser.close());
  const page = await browser.newPage({ reducedMotion: 'reduce' });
  page.setDefaultTimeout(5000);
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  page.on('console', msg => { if (msg.type() === 'error') errors.push(msg.text()); });

  // Exercise the build with the production URL shape, without a server or live analytics.
  await page.route('**/*', route => {
    const url = new URL(route.request().url());
    if (url.origin !== 'https://parcela.run') return route.fulfill({ body: '' });
    let path = url.pathname.slice(1) || 'index.html';
    if (!path.includes('.')) path += '.html';
    const file = new URL(path, output);
    if (!file.href.startsWith(output.href) || !existsSync(file)) return route.fulfill({ status: 404 });
    return route.fulfill({ path: fileURLToPath(file) });
  });
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', { value: { async writeText(text) { window.copied = text; } } });
    document.addEventListener('lc-copy:copied', event => { window.copyEvent = event.detail.text; });
  });

  async function checkWidths() {
    await page.evaluate(() => document.fonts.ready);
    for (const width of [1360, 768, 390, 320]) {
      await page.setViewportSize({ width, height: 850 });
      const heading = page.locator('.hero-heading');
      if (await heading.count()) {
        const lines = await heading.evaluate(el => el.offsetHeight / parseFloat(getComputedStyle(el).lineHeight));
        assert.ok(lines < 2.1, `Hero wraps at ${width}px`);
      }
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
        `${page.url()} overflows at ${width}px`);
    }
  }

  await page.goto('https://parcela.run/');
  await checkWidths();
  await page.locator('.hero').getByRole('button', { name: 'Copy', exact: true }).click();
  await page.waitForFunction(() => window.copied && window.copied === window.copyEvent);
  assert.equal(await page.evaluate(() => window.copied), await page.locator('.hero .install-text').textContent());
  await page.getByText('Does it work with my project?', { exact: true }).click();
  assert.ok(await page.locator('.question[open] p').isVisible());

  await page.keyboard.press('ControlOrMeta+k');
  const dialog = page.locator('dialog:visible');
  await dialog.locator('input:visible').fill('shared machines');
  await dialog.locator('a[href="/docs/shared-machines"]').first().click();
  await page.waitForURL('**/docs/shared-machines');
  await checkWidths();
  const menu = page.locator('[data-slot=docs-shell-menu]');
  await menu.locator('summary').click();
  await menu.getByRole('link', { name: 'How it works' }).click();
  await page.waitForURL('**/docs/how-it-works');
  assert.equal(await page.locator('figure.mermaid img').count(), 3);
  for (const image of await page.locator('figure.mermaid img').all()) {
    await image.scrollIntoViewIfNeeded();
    await image.evaluate(img => img.decode());
  }
  await page.locator('figure.mermaid summary').first().click();
  assert.ok(await page.locator('figure.mermaid pre').first().isVisible());
  await page.setViewportSize({ width: 1360, height: 850 });
  await page.locator('[data-slot=docs-shell-contents] a[href="#names"]').click();
  await page.waitForURL('**/docs/how-it-works#names');

  await page.goto('https://parcela.run/');
  await page.locator('.agent-install button').click();
  await page.waitForURL('**/docs/getting-started#install-it-with-your-agent');
  assert.ok(await page.locator('#install-it-with-your-agent').isVisible());
  assert.deepEqual(errors, []);
});
