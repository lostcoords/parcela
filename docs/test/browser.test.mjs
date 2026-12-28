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
  const searchRequests = [];
  function serveBuild(route) {
    const url = new URL(route.request().url());
    if (url.pathname === '/search.json' || url.pathname.startsWith('/assets/minisearch-')) searchRequests.push(url.pathname);
    if (url.origin !== 'https://parcela.run') return route.fulfill({ body: '' });
    let path = url.pathname.slice(1) || 'index.html';
    if (!path.includes('.')) path += '.html';
    const file = new URL(path, output);
    if (!file.href.startsWith(output.href) || !existsSync(file)) return route.fulfill({ status: 404 });
    return route.fulfill({ path: fileURLToPath(file) });
  }
  await page.route('**/*', serveBuild);
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', { value: { async writeText(text) { window.copied = text; } } });
    document.addEventListener('lc-copy:copied', event => { window.copyEvent = event.detail.text; });
  });

  async function checkWidths() {
    await page.evaluate(() => document.fonts.ready);
    for (const width of [1920, 1360, 960, 768, 390, 320]) {
      await page.setViewportSize({ width, height: 850 });
      const heading = page.locator('.hero-heading');
      if (await heading.count()) {
        const lines = await heading.evaluate(el => el.offsetHeight / parseFloat(getComputedStyle(el).lineHeight));
        assert.ok(lines < 2.1, `Hero wraps at ${width}px`);
        const commands = await page.locator('.version-command').all();
        assert.equal(commands.length, 2);
        for (const sample of await page.locator('.demo-address, .demo-branch, .terminal:visible .line, .bento article, .service-sample:visible, .snapshot-sample, .branch-preview:visible, .checkout-command').all()) {
          assert.ok(await sample.evaluate(el => el.scrollWidth <= el.clientWidth + 1),
            `Example clipped at ${width}px in ${await sample.getAttribute('class')}`);
        }
        for (const command of commands) {
          assert.ok(await command.evaluate(el => {
            const text = el.querySelector('code');
            const button = el.querySelector('button').getBoundingClientRect();
            return text.scrollWidth <= text.clientWidth && text.getBoundingClientRect().right <= button.left &&
              button.right <= el.getBoundingClientRect().right;
          }), `Version command overlaps or clips at ${width}px`);
        }
      }
      for (const figure of await page.locator('figure.mermaid').all()) {
        const image = figure.locator('img:visible');
        assert.equal(await image.count(), 1, `Expected one layout at ${width}px`);
        await image.scrollIntoViewIfNeeded();
        assert.ok(await image.evaluate(async img => {
          await img.decode();
          return img.naturalWidth > 0 && img.naturalHeight > 0 &&
            img.width <= img.parentElement.clientWidth;
        }), `Broken or clipped diagram at ${width}px`);
      }
      assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
        `${page.url()} overflows at ${width}px`);
    }
  }

  await page.goto('https://parcela.run/');
  await page.getByRole('heading', { level: 1, name: 'Parallel Git worktrees for coding agents', exact: true }).waitFor();
  await checkWidths();
  const header = page.getByRole('banner');
  const home = header.getByRole('link', { name: 'Parcela home' });
  const docs = header.getByRole('link', { name: 'Docs', exact: true });
  async function waitForGlass(opacity) {
    await page.waitForFunction(value =>
      getComputedStyle(document.querySelector('[data-slot=app-header-glass]')).opacity === value, opacity);
  }
  await page.emulateMedia({ reducedMotion: 'no-preference' });
  for (const width of [1360, 320]) {
    await page.setViewportSize({ width, height: 850 });
    await page.evaluate(() => scrollTo({ top: 0, behavior: 'instant' }));
    await waitForGlass('0');
    const left = (await home.boundingBox()).x;
    await page.evaluate(() => scrollTo({ top: 320, behavior: 'instant' }));
    await waitForGlass('1');
    const scrolled = await home.boundingBox();
    assert.ok(scrolled.y >= 0 && scrolled.y < 80);
    if (width === 1360) assert.ok(scrolled.x > left, 'Desktop navigation steps into the bar');
    await home.focus();
    await page.keyboard.press('Tab');
    assert.ok(await docs.evaluate(el => el === document.activeElement));
    assert.ok(await header.getByRole('link', { name: 'Parcela on GitHub' }).isVisible());
  }

  await page.emulateMedia({ reducedMotion: 'reduce' });
  const command = page.locator('.hero .version-command');
  await command.getByRole('button', { name: 'Copy version command' }).press('Enter');
  await page.waitForFunction(() => window.copied && window.copied === window.copyEvent);
  assert.equal(await page.evaluate(() => window.copied), 'parcela --version');
  assert.equal(await page.evaluate(() => window.copied), await command.locator('code').textContent());
  const terminal = page.getByRole('tablist', { name: 'Compare startup commands' });
  const results = page.locator('.terminal:visible .result');
  await terminal.getByRole('tab', { name: 'With Parcela', exact: true }).press('ArrowLeft');
  assert.equal(await results.filter({ hasText: 'Port 3000 is already in use' }).count(), 2);
  await terminal.getByRole('tab', { name: 'Without Parcela' }).press('ArrowRight');
  assert.equal(await results.filter({ hasText: '.localhost:1443' }).count(), 3);

  const worktree = page.getByRole('tablist', { name: 'Example worktree' });
  await worktree.getByRole('tab', { name: 'main' }).press('ArrowRight');
  await page.locator('.branch-preview:visible').getByText('gallery-shop-p3v6wc4m7h.localhost:1443/prints', { exact: true }).waitFor();
  await page.getByText('api-gallery-shop-b5w3mg36n4.localhost:1443', { exact: true }).waitFor();
  await page.getByRole('tab', { name: 'Logs', exact: true }).click();
  await page.getByText('Redis connection refused', { exact: false }).waitFor();
  await checkWidths();
  await page.getByRole('tab', { name: 'Status', exact: true }).click();
  await page.getByText('Failed', { exact: true }).waitFor();
  await page.getByRole('button', { name: 'Copy worktree command' }).click();
  await page.waitForFunction(() => window.copied === 'parcela create review');
  const question = page.locator('.questions details').filter({ hasText: 'Can I use my existing server?' });
  await question.locator('summary').press('Enter');
  assert.ok(await question.locator('p').isVisible());
  await question.locator('summary').press('Space');
  await question.locator('p').waitFor({ state: 'hidden' });

  assert.deepEqual(searchRequests, [], 'the index and search engine wait for the first search');
  await page.keyboard.press('ControlOrMeta+k');
  const dialog = page.locator('dialog:visible');
  await dialog.locator('input:visible').fill('shared machines');
  await dialog.locator('a[href="/docs/shared-machines"]').first().click();
  await page.waitForURL('**/docs/shared-machines');
  assert.equal(searchRequests.filter(path => path === '/search.json').length, 1);
  assert.equal(searchRequests.length, 2);
  await checkWidths();
  const menu = page.locator('[data-slot=docs-shell-menu]');
  await menu.locator('summary').click();
  await menu.getByRole('link', { name: 'How it works' }).click();
  await page.waitForURL('**/docs/how-it-works');
  assert.equal(await page.locator('figure.mermaid img:visible').count(), 3);
  for (const image of await page.locator('figure.mermaid img:visible').all()) {
    await image.scrollIntoViewIfNeeded();
    await image.evaluate(img => img.decode());
  }
  await page.locator('figure.mermaid summary').first().click();
  assert.ok(await page.locator('figure.mermaid pre').first().isVisible());
  await page.setViewportSize({ width: 1360, height: 850 });
  await page.locator('[data-slot=docs-shell-contents] a[href="#names"]').click();
  await page.waitForURL('**/docs/how-it-works#names');
  await page.locator('#the-pieces a.heading-link').click();
  await page.waitForURL('**/docs/how-it-works#the-pieces');
  await page.reload();
  await page.waitForFunction(() => {
    const top = document.querySelector('#the-pieces').getBoundingClientRect().top;
    return top >= document.querySelector('.site-header').getBoundingClientRect().bottom && top < innerHeight;
  });

  await page.goto('https://parcela.run/');
  const setup = page.getByRole('button', { name: 'Copy agent prompt' });
  await setup.click();
  await page.waitForFunction(() => window.copied?.includes('PARCELA_DATA_DIR'));
  const copied = await page.evaluate(() => window.copied);
  assert.match(copied, /https:\/\/parcela\.run\/docs\/frameworks\.md/);
  assert.match(copied, /With approval, start locally with parcela up and check its readiness result/);
  assert.equal(page.url(), 'https://parcela.run/');
  await page.evaluate(() => { navigator.clipboard.writeText = async () => { throw new Error('disabled'); }; });
  await setup.click();
  await page.waitForURL('**/docs/getting-started#install-it-with-your-agent');
  assert.ok(await page.locator('#install-it-with-your-agent').isVisible());
  assert.equal((await page.locator('pre').first().textContent()).trim(), copied.trim());
  assert.deepEqual(errors, []);

  await page.goto('https://parcela.run/docs/architecture');
  await checkWidths();
  await page.goto('https://parcela.run/docs/sharing');
  await checkWidths();
  assert.deepEqual(errors, []);

  const phone = await browser.newPage({ reducedMotion: 'reduce', viewport: { width: 320, height: 568 } });
  phone.setDefaultTimeout(5000);
  await phone.route('**/*', serveBuild);
  await phone.route('**/search.json', route => route.fulfill({ status: 503 }), { times: 1 });
  await phone.goto('https://parcela.run/docs/cli');
  const search = phone.locator('[data-slot=search-trigger]');
  await phone.getByRole('banner').getByRole('link', { name: 'Docs', exact: true }).press('Tab');
  assert.ok(await search.evaluate(el => el === document.activeElement));
  await phone.keyboard.press('Enter');
  const panel = phone.getByRole('dialog', { name: 'Search documentation' });
  await panel.getByText('Search could not load. Type to retry.').waitFor();
  const field = panel.getByRole('searchbox');
  assert.ok(await field.evaluate(el => el === document.activeElement &&
    getComputedStyle(el.parentElement).outlineStyle !== 'none'));
  assert.equal(await panel.getByRole('link', { name: /Browse documentation/ }).getAttribute('href'), '/docs');
  await field.fill('zzznomatch');
  await panel.getByRole('paragraph').filter({ hasText: 'No results' }).waitFor();
  await field.fill('shared machines');
  await panel.locator('a[href="/docs/shared-machines"]').first().waitFor();
  assert.equal(await panel.getByText('Browse documentation').count(), 0);
  await phone.keyboard.press('Escape'); // Clear the query, then close search.
  await phone.keyboard.press('Escape');
  await panel.waitFor({ state: 'hidden' });
  assert.ok(await search.evaluate(el => el === document.activeElement));

  const plain = await browser.newPage({ javaScriptEnabled: false, viewport: { width: 320, height: 720 } });
  await plain.route('**/*', serveBuild);
  await plain.goto('https://parcela.run/');
  assert.ok(await plain.getByRole('link', { name: 'Install with your agent' }).isVisible());
  assert.equal(await plain.locator('.agent-install button:visible, .version-command button:visible').count(), 0);
  assert.equal(await plain.locator('.hero .version-command code').textContent(), 'parcela --version');
  assert.ok(await plain.locator('.hero .agent[data-state=current]').isVisible());
});
