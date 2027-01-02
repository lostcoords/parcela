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
        assert.ok(lines < 3.1, `Hero wraps at ${width}px`);
        for (const sample of await page.locator('.dash:visible, .dash-checkout:visible, .hero a:visible').all()) {
          assert.ok(await sample.evaluate(el => el.scrollWidth <= el.clientWidth + 1),
            `Example clipped at ${width}px in ${await sample.getAttribute('class')}`);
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
  assert.ok(await page.locator('.hero-harness[data-state="current"]').getByText('Codex').isVisible());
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
  await checkWidths();
  await page.getByRole('button', { name: 'Copy parcela create review' }).click();
  await page.waitForFunction(() => window.copied === 'parcela create review' && window.copyEvent === window.copied);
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
  const setup = page.getByRole('button', { name: 'Copy setup prompt' });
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
  assert.equal((await page.locator('pre').filter({ hasText: 'Set up Parcela for this repository' }).first().textContent()).trim(), copied.trim());
  assert.deepEqual(errors, []);

  await page.goto('https://parcela.run/docs/architecture');
  await checkWidths();
  await page.goto('https://parcela.run/docs/sharing');
  await checkWidths();
  assert.deepEqual(errors, []);

  const motionPage = await browser.newPage({ reducedMotion: 'no-preference', viewport: { width: 1360, height: 850 } });
  motionPage.setDefaultTimeout(5000);
  motionPage.on('pageerror', error => errors.push(error.message));
  await motionPage.route('**/*', serveBuild);
  await motionPage.goto('https://parcela.run/');
  const scene = motionPage.locator('.scene').first();
  const risen = () => scene.locator('.tween-rise').evaluate(el => new DOMMatrix(getComputedStyle(el).transform).f);
  const dots = async () => (await motionPage.screenshot({ clip: { x: 0, y: 200, width: 100, height: 600 } })).toString('base64');
  await motionPage.waitForFunction(() => document.documentElement.classList.contains('lenis'));
  await motionPage.mouse.move(700, 450);
  await motionPage.mouse.wheel(0, 340);
  await motionPage.waitForFunction(() => scrollY > 200);
  const printed = await dots();
  await motionPage.waitForTimeout(200);
  assert.notEqual(await dots(), printed, 'The hero dots move');
  assert.ok(await risen() > 50, 'The second app waits below the ground');
  await motionPage.waitForFunction(() => !document.documentElement.classList.contains('lenis-scrolling'));
  await motionPage.evaluate(() => {
    const { top, height } = document.querySelector('.scene').getBoundingClientRect();
    window.scrollTo({ top: scrollY + top + height - innerHeight, behavior: 'instant' });
  });
  await motionPage.waitForFunction(() => document.querySelector('.scene').dataset.step === '3');
  assert.equal(await risen(), 0, 'The second app stands at the end of its scene');
  assert.ok(await scene.locator('.scene-pin').evaluate(el => Math.abs(el.getBoundingClientRect().top) < 2), 'The scene stays pinned');
  await motionPage.mouse.wheel(0, 500);
  await motionPage.keyboard.press('End');
  await motionPage.waitForFunction(() => Math.abs(scrollY - (document.documentElement.scrollHeight - innerHeight)) < 2);
  await motionPage.emulateMedia({ reducedMotion: 'reduce' });
  await motionPage.evaluate(() => window.dispatchEvent(new Event('scroll')));
  await motionPage.waitForFunction(() => !document.querySelector('.scene .parcel-scene').style.getPropertyValue('--progress'));
  assert.equal(await risen(), 0, 'Without motion every scene is complete');
  assert.equal(await scene.locator('.scene-pin').evaluate(el => getComputedStyle(el).position), 'static');
  await motionPage.close();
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
  await panel.getByText("Search couldn't load. Type to try again.").waitFor();
  const field = panel.getByRole('searchbox');
  assert.ok(await field.evaluate(el => el === document.activeElement &&
    getComputedStyle(el.parentElement).outlineStyle !== 'none'));
  assert.equal(await panel.getByRole('link', { name: /Browse docs/ }).getAttribute('href'), '/docs');
  await field.fill('zzznomatch');
  await panel.getByRole('paragraph').filter({ hasText: 'No results' }).waitFor();
  await field.fill('shared machines');
  await panel.locator('a[href="/docs/shared-machines"]').first().waitFor();
  assert.equal(await panel.getByText('Browse docs').count(), 0);
  await phone.keyboard.press('Escape'); // Clear the query, then close search.
  await phone.keyboard.press('Escape');
  await panel.waitFor({ state: 'hidden' });
  assert.ok(await search.evaluate(el => el === document.activeElement));

  await phone.goto('https://parcela.run/docs');
  const firstRun = phone.locator('.docs-index #start-an-app + ul a').first();
  await firstRun.getByText('Run an existing project').click();
  await phone.waitForURL('**/docs/getting-started');
  const phoneOutline = phone.locator('.docs-sections');
  await phoneOutline.locator('summary').click();
  await phoneOutline.locator('a[href="#stop-the-app"]').click();
  await phone.waitForURL('**/docs/getting-started#stop-the-app');
  await phone.waitForFunction(() => {
    const top = document.querySelector('#stop-the-app').getBoundingClientRect().top;
    return top >= document.querySelector('.site-header').getBoundingClientRect().bottom && top < innerHeight;
  });

  const rotation = await browser.newPage({ viewport: { width: 320, height: 568 } });
  await rotation.route('**/*', serveBuild);
  await rotation.clock.install();
  await rotation.goto('https://parcela.run/');
  const activeHarness = rotation.locator('.hero-harness[data-state="current"]');
  await activeHarness.waitFor();
  const heroBefore = await rotation.locator('.hero-heading').boundingBox();
  await rotation.clock.runFor(3000);
  assert.match(await activeHarness.textContent(), /Claude Code/);
  await rotation.locator('.hero-title').hover();
  await rotation.clock.runFor(3000);
  assert.match(await activeHarness.textContent(), /Claude Code/, 'Pointing at the title holds the name');
  await rotation.mouse.move(0, 0);
  for (const name of ['Cursor', 'Copilot', 'Gemini CLI', 'OpenCode', 'Codex']) {
    await rotation.clock.runFor(2800);
    assert.match(await activeHarness.textContent(), new RegExp(name));
    const bounds = await activeHarness.boundingBox();
    assert.ok(bounds.x >= 0 && bounds.x + bounds.width <= 320, `${name} fits the phone`);
  }
  assert.equal((await rotation.locator('.hero-heading').boundingBox()).height, heroBefore.height);
  const example = rotation.locator('.dash-checkout[data-name="search-fix"]');
  await example.getByRole('button', { name: 'Start search-fix' }).click();
  await example.getByText('Starting').waitFor();
  await rotation.clock.runFor(1200);
  assert.ok(await example.getByText('search-fix-shop-b5w3mg36n4.localhost:1443').isVisible());
  await example.getByRole('button', { name: 'Stop search-fix' }).click();
  assert.ok(await example.getByText('No live URL').isVisible());
  await rotation.close();

  const plain = await browser.newPage({ javaScriptEnabled: false, viewport: { width: 320, height: 720 } });
  await plain.route('**/*', serveBuild);
  await plain.goto('https://parcela.run/');
  assert.ok(await plain.getByRole('link', { name: 'Set up with a coding agent' }).isVisible());
  assert.equal(await plain.locator('.agent-install button:visible').count(), 0);
  assert.match(await plain.locator('.hero-harness[data-state="current"]').textContent(), /Codex/);
  assert.ok(await plain.getByRole('link', { name: 'Get started', exact: true }).first().isVisible());
  const landscape = plain.locator('footer .footer-landscape img');
  await landscape.scrollIntoViewIfNeeded();
  assert.ok(await landscape.evaluate(async img => { await img.decode(); return img.naturalWidth > 0; }));
});
