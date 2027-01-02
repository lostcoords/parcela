(() => {
  'use strict';

  const privateDevice = document.documentElement.hasAttribute('data-device');
  const autoOpen = 'parcela:auto-open';
  const pauseCookie = '__Host-parcela-paused=1';
  let pauseFailed = false;
  let ticket = privateDevice ? null : window.parcelaTicket;
  delete window.parcelaTicket;

  const $ = selector => document.querySelector(selector);
  // The owner can give a project any of these. style.css has the values.
  const tones = ['Orange', 'Teal', 'Blue', 'Violet', 'Pink', 'Gold', 'Green', 'Slate'];
  const views = {
    projects: 'Projects',
    services: 'Services',
    access: 'Sharing',
    pulls: 'Pull requests',
    settings: 'Settings'
  };
  const dialog = $('dialog');
  const panel = $('#panel');
  const footer = $('footer');
  const network = $('#network');
  const session = new AbortController();
  let state = null;
  let view = 'projects';
  let query = '';
  let filter = 'all';
  let project = null;
  let checkout = null;
  let tab = 'services';
  let routes = [];
  let step = -1;
  let planView = null;
  let openPanels = new Set();
  let polling = null;
  let reservations = null;
  let nextExpiry = Infinity;
  let revision = 0;
  let saving = false;
  let modal = 0;
  let openerKey;
  let syncLogs;
  let noticeTimer;

  const icon = name => control('icon-' + name);

  function element(tag, classes, ...children) {
    const node = document.createElement(tag);
    if (classes) node.className = classes;
    node.append(...children.filter(item => item != null));
    return node;
  }

  const div = (classes, ...items) => element('div', classes, ...items);
  const text = (value, classes) => element('span', classes, value);
  // Let a long path wrap before its final component, including in review dialogs.
  function code(value) {
    if (typeof value !== 'string' || !value.startsWith('/')) return element('code', '', value);
    const name = value.lastIndexOf('/') + 1;
    return element('code', '', value.slice(0, name), element('wbr'), value.slice(name));
  }

  const note = value => element('p', 'muted', value);
  const count = n => text(n, 'count');
  const noun = (n, singular) => `${n} ${singular}${n === 1 ? '' : 's'}`;
  const label = str => str ? str.charAt(0).toUpperCase() + str.slice(1).replaceAll('_', ' ') : 'Unknown';
  const clean = str => String(str).replace(/[\x00-\x08\x0b-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]/g, '�');

  function control(name) {
    return $('#ui-' + name).content.firstElementChild.cloneNode(true);
  }

  function searchField(label) {
    const input = control('search');
    input.placeholder = label;
    input.setAttribute('aria-label', label);
    return input;
  }

  function button(title, handler, { variant = 'soft', glyph, classes, only, tooltip, key } = {}) {
    const node = control(variant);
    if (classes) node.classList.add(classes);
    if (glyph) node.append(icon(glyph));
    if (!only) node.append(title);
    if (only) {
      node.classList.add('icon-only');
      node.setAttribute('aria-label', title);
      node.title = tooltip || title;
      if (tooltip) node.setAttribute('aria-description', tooltip);
      const hint = text(node.title, 'icon-hint');
      hint.setAttribute('aria-hidden', 'true');
      node.append(hint);
    }
    if (key) node.dataset.key = key;
    if (handler) node.addEventListener('click', handler);
    return node;
  }

  function fields(entries) {
    const list = element('dl');
    for (const [name, value] of Object.entries(entries)) {
      list.append(element('dt', '', name), element('dd', '', value ?? 'Unavailable'));
    }
    return list;
  }

  const sectionIcons = {
    Commands: 'commands', Data: 'data', Checkout: 'folder', 'Reserved names': 'reserved', 'Remove checkout': 'remove',
    'Share a service': 'access', 'This browser': 'monitor', 'Private dashboard': 'lock', 'Paired devices': 'devices',
    Identity: 'identity', 'Account quotas': 'quota', 'Account defaults': 'folder', Health: 'health',
    'Machine policy': 'policy', Certificates: 'certificate', 'Review inbox': 'inbox', 'Review sandbox': 'sandbox',
    'Local PR checkouts': 'branch'
  };

  function section(title, ...items) {
    return element('section', 'card', element('h2', '', sectionIcons[title] ? icon(sectionIcons[title]) : null, title), ...items);
  }

  function badge(status) {
    const good = ['ready', 'running', 'published', 'connected', 'completed', 'trusted', 'verified', 'active'];
    const bad = ['failed', 'uncertain', 'unavailable', 'exited', 'owner_unavailable', 'certificate_unavailable', 'edge_unavailable', 'conflict', 'unverified'];
    const busy = ['starting', 'stopping', 'pending', 'restarting', 'verifying', 'release_pending', 'retirement_pending'];
    const tone = good.includes(status) ? 'good' : bad.includes(status) ? 'bad' : busy.includes(status) ? 'busy' : '';
    return stateBadge(label(status), tone);
  }

  function stateBadge(title, tone) {
    return element('span', `badge ${tone}`, icon(tone || 'idle'), title);
  }

  function notify(message) {
    clearTimeout(noticeTimer);
    $('#notice').textContent = message;
    noticeTimer = setTimeout(() => { $('#notice').textContent = ''; }, 4500);
  }

  // The one-use launch fragment has already been removed by the bootstrap.
  // Keep the session in this document only. Never replay an interrupted write.
  function end(message) {
    if (session.signal.aborted) return;
    session.abort();
    ticket = state = null;
    if (dialog.open) dialog.close();
    $('#dashboard').remove();
    dialog.remove();
    $('#notice').replaceChildren();
    $('#gate').hidden = false;
    const again = privateDevice
      ? button('Open dashboard', () => location.replace('/sign-in'), { variant: 'primary' })
      : div('sign-in', 'Run ', code('parcela ui'), ' on this computer and open the one-use link here.');
    $('#connection').replaceChildren(message, again);
    document.title = 'Sign in · Parcela';
  }

  function signIn(message) {
    if (session.signal.aborted) return;
    if (pauseFailed) return end('This browser could not remember your sign-out. Check site data settings before reopening the dashboard.');
    end(message);
    if (privateDevice) location.replace('/sign-in');
  }

  async function api(path, body) {
    const options = {
      // Default fetch mode preserves Origin on no-referrer POSTs in WebKit.
      // Root-relative URLs, connect-src 'self' and redirect: 'error' keep requests local.
      credentials: 'same-origin', cache: 'no-store',
      referrerPolicy: 'no-referrer', redirect: 'error',
      signal: AbortSignal.any([session.signal, AbortSignal.timeout(body ? 120000 : 15000)])
    };
    if (body) {
      options.method = 'POST';
      options.headers = {
        'Content-Type': 'application/json',
        'X-CSRF-Token': path === '/login' ? 'login' : state.csrf
      };
      options.body = JSON.stringify(body);
    }
    let response;
    try {
      response = await fetch('/api' + path, options);
    } catch {
      throw new Error(body ? 'Lost connection. Check the latest state before trying again.' : 'Cannot reach your user service. Run parcela doctor on the host.');
    }
    if (response.status === 401) {
      signIn('Sign in to manage your projects.');
      throw new Error();
    }
    const data = await response.json().catch(() => null);
    if (!response.ok || !data) {
      const reason = typeof data?.error === 'string' ? data.error : '';
      // Never display arbitrary HTTP error pages, request data or credentials.
      if (path === '/login') throw new Error('This sign-in link could not be used.');
      if (reason === 'plan_changed' || reason.startsWith('plan_changed:')) {
        throw new Error('The project changed. Review the current commands and data settings before trying again.');
      }
      const message = clean(reason).replaceAll(state?.csrf || '\0', '[hidden]').slice(0, 500);
      throw new Error(message || `Request failed (HTTP ${response.status}).`);
    }
    return data;
  }

  function workspacePath(ws, action) {
    if (!/^[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}$/.test(ws.workspace)) {
      throw new Error('Invalid workspace identifier.');
    }
    return `/workspaces/${ws.workspace}/${action}`;
  }

  function changed(a, b) {
    const visible = data => JSON.stringify(data, (key, value) =>
      key === 'observed_ms' || key === 'last_renewal_ms' ? undefined : value);
    return visible(a) !== visible(b);
  }

  async function refresh(reason = 'poll') {
    if (polling === revision || (saving && reason !== 'saved') || session.signal.aborted) return;
    const request = revision;
    polling = request;
    try {
      const data = await api('/state');
      if (request !== revision || session.signal.aborted) return;
      if (!data.csrf || !data.account || !data.health || !Array.isArray(data.workspaces)) {
        throw new Error('Your user service sent an incomplete response.');
      }
      const first = !state;
      if (first && privateDevice) sessionStorage.removeItem('parcela:opening');
      const render = first || !network.hidden || changed(state, data);
      if (view === 'projects' && !first && (reason === 'manual' || reservationsChanged(state, data))) {
        readReservations();
      }
      state = data;
      network.hidden = true;
      $('#gate').hidden = true;
      $('#dashboard').hidden = false;
      if (render) {
        syncLogs?.();
        sidebar();
        if (first) navigate(view);
        else if (gone()) show(routes[step] = gone());
        else renderContent();
      } else {
        document.querySelectorAll('.visitors').forEach(updateVisitors);
        if (view === 'settings') $('#renewal').textContent = renewal();
      }
      if (reason === 'manual') notify('Updated just now');
    } catch (error) {
      if (session.signal.aborted || request !== revision) return;
      if (!state) end(error.message);
      else if (network.hidden) {
        network.replaceChildren(icon('issues'), 'Connection interrupted. Showing the last received state.');
        network.hidden = false;
        renderContent();
      }
    } finally {
      if (polling === request) polling = null;
    }
  }

  async function connect() {
    if (location.protocol !== 'https:' || window.top !== window) return end('Open the secure dashboard in a separate tab.');
    if (privateDevice) {
      try {
        if (localStorage.getItem(autoOpen) !== '1' || document.cookie.split('; ').includes(pauseCookie)) {
          return signIn('Signed out.');
        }
      } catch {
        return signIn('Allow site data to open the dashboard.');
      }
      window.addEventListener('storage', event => {
        if (event.key === null || (event.key === autoOpen && event.newValue !== '1')) signIn('Signed out.');
      }, { signal: session.signal });
    }
    if (ticket) {
      try {
        const login = api('/login', { ticket });
        ticket = null;
        await login;
      } catch (error) {
        if (!session.signal.aborted) end(error.message);
        return;
      }
    }
    await refresh();
    if (!state) return;
    function poll() {
      if (document.hidden || !state) return;
      // Expiry can pass while a background tab is asleep. Drop old links
      // before waiting for a response, even when the catalog is unchanged.
      if (Date.now() >= nextExpiry) renderContent();
      refresh();
    }
    const timer = setInterval(poll, 3000);
    session.signal.addEventListener('abort', () => clearInterval(timer));
    document.addEventListener('visibilitychange', poll, { signal: session.signal });
  }

  function hasLocalIssue(ws) {
    return ws.checkout_state !== 'verified' || ws.release_pending || !!ws.reason || ['uncertain', 'failed', 'unavailable'].includes(ws.state);
  }

  function hasIssue(ws) {
    return hasLocalIssue(ws) || sharingIssues(ws).length > 0;
  }

  function failedService(ws) {
    return ws.services?.find(service => service.status === 'exited' && (service.exit_issue || service.exit_code));
  }

  function exitDetail(service) {
    switch (service.exit_issue) {
      case 'status_unavailable': return 'Exit status unavailable';
      case 'http_stopped': return 'HTTP service stopped with exit code 0';
      case 'probe_incomplete': return 'Exited with code 0 before the readiness check passed';
      default: return service.exit_code == null ? '' : 'Exit code ' + service.exit_code;
    }
  }

  function sidebar() {
    const nav = $('aside nav');
    if (!nav.childElementCount) {
      for (const [id, name] of Object.entries(views)) {
        const item = button('', () => navigate(id), { glyph: id, variant: 'row' });
        if (id !== 'pulls') item.append(icon(id + '-current'));
        item.append(text(name, 'nav-name'));
        item.id = 'nav-' + id;
        if (id === 'projects') item.append(count(0));
        nav.append(item);
      }
    }
    $('#nav-pulls').hidden = !inboxHost();
    const issues = $('#nav-projects .count');
    const total = state.workspaces.filter(hasIssue).length + Number(state.health.edge !== 'connected');
    issues.textContent = total;
    issues.hidden = !total;
    issues.setAttribute('aria-label', noun(total, 'issue'));
    const shortcuts = $('#shortcuts');
    const focused = shortcuts.querySelector(':focus')?.dataset;
    shortcuts.replaceChildren(element('h2', '', 'Your projects'));
    for (const [id, items] of byProject(state.workspaces)) {
      const name = clean(id);
      const link = button('', () => navigate('projects', { project: id }), { variant: 'row' });
      link.append(projectMark(id), text(name, 'nav-name'));
      if (items.some(ws => hasIssue(ws) || failedService(ws))) link.append(text('', 'offline'));
      link.append(count(items.length));
      link.classList.add(projectTone(id));
      link.dataset.project = id;
      link.setAttribute('aria-label', 'View ' + name + ' · ' + noun(items.length, 'checkout'));
      shortcuts.append(link);
      if (focused?.project === id) link.focus({ preventScroll: true });
    }
    const add = button('', () => addCheckout(), { glyph: 'plus', variant: 'row', classes: 'add', key: 'add-checkout' });
    add.append(text('Add checkout', 'nav-name'));
    add.setAttribute('aria-haspopup', 'dialog');
    shortcuts.append(add);
    if (focused?.key === 'add-checkout') add.focus({ preventScroll: true });
    shortcuts.firstChild.hidden = !state.workspaces.length;
    shortcuts.hidden = false;
    markCurrent();
    const { account } = state;
    const logout = button('Sign out', signOut, { glyph: 'logout', only: true, variant: 'ghost' });
    $('#identity').replaceChildren(
      div('profile', text(account.alias.slice(0, 2).toUpperCase(), 'avatar'),
        div('stack', element('strong', '', account.alias), text(privateDevice ? account.login + ' on ' + location.hostname : `${account.login} · UID ${account.uid}`, 'muted')), logout));
  }

  // Motion only decorates a change that has already happened. Nothing waits
  // for it, and it is off when the system asks for less.
  const still = () => getComputedStyle(document.body).getPropertyValue('--motion') !== 'on';
  const ease = 'cubic-bezier(.2, .8, .2, 1)';
  function move(node, frames, options) {
    return still() ? null : node.animate(frames, { duration: 240, easing: ease, ...options });
  }

  // Glide the marker of the current item from where the last one was.
  function glide(item, from, pseudoElement) {
    if (!item || !from?.width) return;
    const to = item.getBoundingClientRect();
    if (!to.width || (from.x === to.x && from.y === to.y)) return;
    move(item, { transform: [`translate(${from.x - to.x}px, ${from.y - to.y}px) scaleX(${from.width / to.width})`, 'none'] },
      { pseudoElement });
  }

  function markCurrent() {
    const before = $('aside [aria-current]');
    const from = before?.getBoundingClientRect();
    for (const item of $('aside').querySelectorAll('nav button, #shortcuts button')) {
      const current = item.dataset.project ? project === item.dataset.project : !project && item.id === 'nav-' + view;
      if (current) item.setAttribute('aria-current', 'page');
      else item.removeAttribute('aria-current');
    }
    const after = $('aside [aria-current]');
    if (before !== after) glide(after, from, '::before');
  }

  // Only the width of the rail is remembered, in this browser.
  function collapseRail(collapsed) {
    document.body.classList.toggle('rail', collapsed);
    const toggle = $('#collapse');
    const title = collapsed ? 'Expand menu' : 'Collapse menu';
    toggle.setAttribute('aria-expanded', String(!collapsed));
    toggle.setAttribute('aria-label', title);
    toggle.title = title;
  }

  function menu(open) {
    $('#menu').setAttribute('aria-expanded', String(open));
  }

  // Back and Forward work inside this tab. The browser only stores a step
  // number, so searches, paths and workspace IDs never reach its history.
  function navigate(next, target = {}) {
    remember();
    routes.length = ++step;
    routes.push({ view: next, ...target });
    if (step) history.pushState({ step }, '');
    else history.replaceState({ step }, '');
    show(routes[step]);
  }

  function remember() {
    if (step < 0 || !routes[step]) return;
    Object.assign(routes[step], { query: $('#search')?.value || '', filter, tab, scroll: window.scrollY,
      focus: document.activeElement?.dataset.key });
  }

  // Leave a page whose project, checkout or inbox no longer exists.
  function gone() {
    if (view === 'pulls' && !inboxHost()) return { view: 'projects' };
    if (project && !state.workspaces.some(ws => ws.project === project)) return { view: 'projects' };
    return checkout && !currentCheckout() ? { view: 'projects', project } : null;
  }

  const currentCheckout = () => state.workspaces.find(ws => ws.workspace === checkout);

  function show(route) {
    menu(false);
    ({ view, project = null, checkout = null } = route);
    tab = route.tab || 'services';
    filter = route.filter || 'all';
    query = route.query?.trim().toLowerCase() || '';
    reservations = null;
    planView = null;
    if (view === 'projects') readReservations();
    markCurrent();
    const ws = currentCheckout();
    const title = ws ? clean(ws.name) : project ? clean(project) : views[view];
    document.title = title + ' · Parcela';
    const heading = $('#heading');
    const firstPage = !heading.hasChildNodes();
    // A page keeps the icon and color it has in the sidebar.
    heading.replaceChildren(ws ? '' : project ? projectMark(project) : icon(view === 'pulls' ? view : view + '-current'), title);
    // The menu already names a section. Only a checkout shows its title.
    heading.classList.toggle('unseen', !ws);
    breadcrumbs(ws);
    const actions = $('#actions');
    actions.replaceChildren(button('Refresh', event => {
      move(event.currentTarget.querySelector('.icon'), { rotate: ['0deg', '360deg'] }, { duration: 600 });
      refresh('manual');
    }, { glyph: 'refresh', only: true, variant: 'ghost' }));
    const toolbar = $('#toolbar');
    toolbar.hidden = true;
    toolbar.replaceChildren();
    $('.page-title').classList.toggle('bare', !ws && !['projects', 'services'].includes(view));
    if ((view === 'projects' && !ws) || view === 'services') {
      const search = searchField(view === 'services' ? 'Find a service or checkout' : 'Find a checkout or URL');
      search.id = 'search';
      search.value = route.query || '';
      search.setAttribute('aria-keyshortcuts', '/');
      search.addEventListener('input', () => {
        query = search.value.trim().toLowerCase();
        renderContent();
      });
      const filters = div('filters');
      filters.id = 'filters';
      filters.setAttribute('role', 'group');
      filters.setAttribute('aria-label', 'Filter by status');
      const summary = text('', 'muted');
      summary.id = 'summary';
      summary.setAttribute('role', 'status');
      toolbar.append(filters, summary, element('label', 'search', icon('search'), search, element('kbd', '', '/')));
    }
    renderContent();
    move($('#content'), { opacity: [0, 1], translate: ['0 8px', '0 0'] });
    move(heading, { opacity: [0, 1], translate: ['-6px 0', '0 0'] });
    if (!firstPage) focusItem(route.focus);
    window.scrollTo(0, route.scroll || 0);
  }

  function breadcrumbs(ws) {
    const crumbs = $('#crumbs');
    crumbs.replaceChildren();
    crumbs.hidden = !ws;
    if (!ws) return;
    // Return to the list as it was, with its search and scroll position.
    const from = routes[step - 1];
    const list = from && !from.project ? from.view : 'projects';
    const crumb = (title, open) => button(title, open, { variant: 'ghost', classes: 'crumb' });
    crumbs.append(crumb(views[list], () => from && !from.project ? history.back() : navigate('projects')));
    crumbs.append(text('/', 'muted'), crumb(clean(project), () => navigate('projects', { project })));
  }

  function setFilters(entries) {
    const list = $('#filters');
    list.replaceChildren();
    for (const [value, [name, n]] of Object.entries(entries)) {
      const item = button(name, () => {
        filter = value;
        renderContent();
      }, { key: 'filter-' + value, variant: 'row' });
      item.append(count(n));
      item.setAttribute('aria-pressed', String(filter === value));
      list.append(item);
    }
  }

  function matches(...fields) {
    return !query || fields.some(field => String(field ?? '').toLowerCase().includes(query));
  }

  function renderContent() {
    const focus = document.activeElement?.dataset.key;
    // LAN and collapsed shares do not always have a clickable link.
    nextExpiry = Infinity;
    for (const ws of state.workspaces) {
      for (const share of currentGrants(ws)) {
        if (shareState(share) === 'published' && Number.isSafeInteger(share.expires_at)) {
          nextExpiry = Math.min(nextExpiry, share.expires_at * 1000);
        }
      }
    }
    openPanels = new Set(Array.from(document.querySelectorAll('#content details[open] > summary[data-key]'),
      summary => summary.dataset.key));
    const ws = currentCheckout();
    const pages = { projects, services, access, pulls, settings };
    $('#content').replaceChildren(ws ? checkoutPage(ws) : pages[view]());
    if (focus) focusItem(focus);
  }

  function focusItem(key) {
    const next = key && Array.from(document.querySelectorAll('[data-key]')).find(node => node.dataset.key === key);
    (next || $('#heading')).focus({ preventScroll: true });
  }

  function empty(title, description, action, glyph = 'search') {
    return div('empty card', icon(glyph), element('h2', '', title), note(description), action);
  }

  function noResults() {
    return empty('No matches', 'Try another search or clear your filters.',
      button('Clear filters', () => navigate(view, project ? { project } : {})));
  }

  function addCheckout(within = project) {
    openDialog('Add a checkout');
    const sources = state.workspaces.filter(ws => (!within || ws.project === within) && canRegisterSibling(ws));
    const instructions = div('instructions',
      note('Open the project folder in a terminal on the host. Review its commands and readiness checks.'),
      element('pre', 'command', 'parcela init'),
      note('If Parcela creates an example, edit parcela.yaml to match your server. Start with the tools on your terminal’s PATH.'),
      element('pre', 'command', 'parcela up'),
      note('Refresh this page to see the checkout. To register it without starting, use this instead of up.'),
      element('pre', 'command', 'parcela init --inputs'),
      note('To list Git worktrees or jj workspaces for the project, run'),
      element('pre', 'command', 'parcela status --worktrees'));
    if (!sources.length) {
      panel.append(instructions);
      footer.replaceChildren(button('Done', closeDialog, { variant: 'primary' }));
      return;
    }
    const choices = div('choices');
    const choice = (glyph, title, description, open) => {
      const item = button('', open, { variant: 'row', classes: 'choice' });
      item.append(icon(glyph), div('stack', element('strong', '', title), text(description, 'muted')));
      item.setAttribute('aria-label', title);
      item.setAttribute('aria-description', description);
      return item;
    };
    const source = sourcePicker(sources, ws => {
      choices.replaceChildren(
        choice('plus', 'New checkout', 'Create a folder from the latest commit.', () => nameWorktree(ws)),
        choice('folder', 'Browse checkouts', 'Register a folder you already have.', () => browseWorktrees(ws)),
        choice('pulls', 'Prepare PR checkout', 'Use the exact commit of your own pull request.', () => pullCheckout(sources)));
    }, within);
    panel.append(source, choices, note('Checkouts stay stopped until you start them.'), element('details', 'terminal',
      element('summary', '', 'Add a different project from the terminal'), instructions));
  }

  function byProject(items) {
    const groups = new Map();
    for (const ws of items) {
      if (!groups.has(ws.project)) groups.set(ws.project, []);
      groups.get(ws.project).push(ws);
    }
    return groups;
  }

  // A project has one color everywhere: its cube, its cards and its buildings.
  // Two projects share a color only when there are more projects than colors.
  function projectTone(id) {
    const { colors } = state.preferences;
    if (Object.hasOwn(colors, id)) return 'tone-' + colors[id];
    // Without a choice, give each project a different one of the first five.
    const common = 5;
    const used = new Map();
    for (const name of Array.from(byProject(state.workspaces).keys()).sort()) {
      let tone = Math.abs(Array.from(name).reduce((n, c) => n * 31 + c.codePointAt(0) | 0, 0) % common);
      while (used.size < common && Array.from(used.values()).includes(tone)) tone = (tone + 1) % common;
      used.set(name, tone);
    }
    return 'tone-' + (used.get(id) ?? 0);
  }

  function colorButton(id) {
    const mark = button('Change color of ' + clean(id), () => chooseColor(id), { variant: 'ghost', only: true, key: 'color-' + id });
    mark.classList.add('color-button');
    mark.setAttribute('aria-haspopup', 'dialog');
    mark.prepend(projectMark(id));
    return mark;
  }

  function chooseColor(id) {
    openDialog('Color of ' + clean(id));
    const swatches = div('swatches');
    swatches.setAttribute('role', 'group');
    swatches.setAttribute('aria-label', 'Colors');
    tones.forEach((name, tone) => {
      const swatch = button('', () => save('/preferences',
        { ...state.preferences, colors: { ...state.preferences.colors, [id]: tone } }, 'Color saved'), { variant: 'row', classes: 'swatch' });
      swatch.classList.add('tone-' + tone);
      swatch.append(element('span', 'mark', icon('project')), name);
      swatch.setAttribute('aria-pressed', String(projectTone(id) === 'tone-' + tone));
      swatches.append(swatch);
    });
    panel.append(swatches);
  }

  function projectMark(id) {
    return element('span', 'mark ' + projectTone(id), icon('project'));
  }

  function pathLabel(path) {
    const label = code(path);
    label.className = 'path';
    return label;
  }

  function localUrl(hostname) {
    if (typeof hostname !== 'string' || !/^[a-z0-9][a-z0-9-]{0,61}[a-z0-9]\.localhost$/.test(hostname)) return null;
    const portNumber = state.health.port;
    if (!Number.isInteger(portNumber) || portNumber < 1 || portNumber > 65535) return null;
    const port = portNumber === 443 ? '' : ':' + portNumber;
    const expected = 'https://' + hostname + port;
    return expected === location.origin ? null : expected;
  }

  function endpointUrl({ hostname, url }) {
    const expected = localUrl(hostname);
    return expected && (url === expected || url === expected + '/') ? expected : null;
  }

  function currentEndpointUrl(ws, endpoint) {
    if (!network.hidden || ws.account !== state.account.alias || ws.checkout_state !== 'verified' ||
        !ws.active || !ws.run || !ws.owner_pid || !['ready', 'unavailable'].includes(ws.state)) return null;
    if (endpoint.transport !== 'loopback' || endpoint.admission !== 'local') return null;
    return endpointUrl(endpoint);
  }

  const publishedOnHost = endpoint => state.health.edge === 'connected' && endpoint.route === 'published';

  // On a paired device localhost would open a different machine.
  function address(ws, endpoint) {
    return !privateDevice && publishedOnHost(endpoint) ? currentEndpointUrl(ws, endpoint) : null;
  }

  function applicationReady(ws, endpoint) {
    if (!currentEndpointUrl(ws, endpoint)) return false;
    // All probes may have passed before the edge confirms publication.
    if (ws.application_ready === true) return true;
    // During a sibling failure or restart, only a published listener proves
    // that the running HTTP service passed its own readiness check.
    const service = ws.services?.find(s => s.name === endpoint.service);
    return publishedOnHost(endpoint) && service?.status === 'running' &&
      Number.isSafeInteger(service.pid) && service.pid > 0;
  }

  function appLink(href, key, action, url) {
    const link = element('a', url ? 'address-link' : 'url');
    link.title = link.href = href;
    link.dataset.key = key;
    link.target = '_blank';
    link.rel = 'noopener noreferrer';
    if (url) {
      link.setAttribute('aria-label', action);
      link.append(url, element('span', 'url', action, icon('open')));
    } else {
      link.append(text(action), icon('open'));
    }
    return link;
  }

  function urlLabel(ws, endpoint) {
    if (!endpoint) return text('No URL', 'muted');
    const href = address(ws, endpoint);
    const title = href || endpointUrl(endpoint);
    if (!title) return text('Invalid local URL', 'muted');
    if (!href) return text('No live URL', 'muted');
    const link = appLink(href, 'open-' + endpoint.hostname, href.replace('https://', ''));
    link.setAttribute('aria-label', 'Open ' + href + ' in a new tab');
    return link;
  }

  // One place a service can be opened from: what it is, its link and what
  // the owner can do about it. Every address shown here opens.
  function reach(glyph, title, main, ...actions) {
    return div('address', icon(glyph), div('reach-name', element('strong', '', title), main), div('actions', ...actions.filter(Boolean)));
  }

  // A paired device gets a local address to copy, never a link. The link
  // would open this device's own localhost.
  function hostAddress(ep, url, label) {
    const copy = copyButton('Copy URL', url, 'Copied. Open it on the computer that runs the app.', 'copy-' + ep.hostname, true);
    const shown = code(label);
    shown.id = 'local-' + ep.hostname;
    copy.prepend(shown);
    copy.classList.replace('icon-only', 'address-action');
    copy.querySelector('.icon-hint').remove();
    copy.setAttribute('aria-describedby', shown.id);
    return copy;
  }

  function localReach(ws, ep) {
    const href = address(ws, ep);
    const state = ep.route === 'published' ? null : text(label(ep.route), 'route-state');
    const hostUrl = privateDevice && publishedOnHost(ep) && currentEndpointUrl(ws, ep);
    if (hostUrl) {
      return reach('monitor', 'On the host', div('reach-state', hostAddress(ep, hostUrl, hostUrl), text('Opens only on the computer that runs the app.', 'muted')));
    }
    if (!href) {
      return reach('monitor', privateDevice ? 'On the host' : 'On this computer', div('reach-state',
        text(privateDevice ? 'The address appears when the app is ready.'
          : ws.active ? 'The link appears when the app is ready.' : 'Start this checkout to open it.', 'muted'), state));
    }
    const url = code(href);
    const link = appLink(href, 'open-' + ep.hostname, url);
    link.classList.add('local-url');
    link.setAttribute('aria-label', 'Open');
    url.id = 'local-' + ep.hostname;
    const copy = copyButton('Copy URL', href, 'Local URL copied', 'copy-' + ep.hostname, true);
    link.setAttribute('aria-describedby', url.id);
    copy.setAttribute('aria-describedby', url.id);
    return reach('monitor', 'On this computer', link, copy);
  }

  const networks = {
    tailnet: ['devices', 'Tailscale', 'Your phone, another computer or a teammate on your tailnet.'],
    lan: ['wifi', 'LAN', 'Any device on the same local network.']
  };

  // The networks this account may share on. Only one can be on at a time.
  function networkReach(ws, ep) {
    const [grant] = grantsFor(ws, ep);
    return Object.keys(networks).filter(id => grant ? grant.audience === id : state.capabilities[id]).flatMap(id => {
      if (grant) return sharedReach(ws, grant);
      const [glyph, title, hint] = networks[id];
      const offer = shareOffer(ws, ep, id);
      const button = offer?.matches('button');
      // The address is fixed before sharing. Choosing it offers to share.
      let link = null;
      if (button && id === 'tailnet') {
        link = control('row');
        link.classList.add('address-action');
        link.append(code(clean(ep.tailnet_candidate)));
        link.setAttribute('aria-description', 'Not shared yet. Review sharing to turn on this address.');
        link.dataset.key = 'address-' + ep.hostname;
        link.addEventListener('click', () => offer.click());
      }
      return [reach(glyph, title, div('reach-state', link, text(link ? 'Not shared yet. ' + hint : hint, 'muted'),
        id === 'tailnet' && state.preferences.share_on_start ? text('Shared once each time the app starts.', 'muted') : null,
        offer ? button ? null : offer : text('Start this checkout to share it.', 'muted')), button ? offer : null)];
    });
  }

  // A share with its link, its problem if it has one, and its visitors.
  function sharedReach(ws, share) {
    const [glyph, title] = networks[share.audience];
    const status = shareState(share);
    const link = sharedApp(ws, share, true);
    const short = link && shortApp(share);
    // The advice refers to this name even when it cannot be opened.
    const main = div('reach-state', link || (needsAttention(share) ? code(clean(share.url)) : null), short, link ? text('Ends: ' + shareEnd(share), 'muted')
      : needsAttention(share) ? null : text(status === 'published' ? 'The edge has not reported a valid link.' : shareAdvice(share), 'muted'));
    const nodes = [reach(glyph, title, main, status === 'published' ? null : badge(status),
      link ? copyButton('Copy link', new URL(link.href).origin, 'Link copied', 'copy-share-' + share.id, true) : null, endSharing(ws, share))];
    if (needsAttention(share)) {
      nodes.push(div('warning', icon('issues'), div('', element('strong', '', shareProblem(share)), element('p', '', shareAdvice(share)))));
    }
    if (status !== 'published') return nodes;
    const requests = div('visitors', note('Checking visitors…'));
    requests.grant = { ws, share };
    queueMicrotask(() => updateVisitors(requests));
    nodes.push(div('guests', element('h3', '', 'Who can open it'), requests));
    if (share.audience === 'lan' && state.health.trust_fingerprint) {
      const trust = more('trust-' + share.id, 'Certificate for visitors');
      trust.append(fields({ 'Root SHA-256': code(state.health.trust_fingerprint) }),
        note('Send this fingerprint separately over a trusted channel so the visitor can verify the certificate.'));
      nodes.push(trust);
    }
    return nodes;
  }

  // On a paired device a card offers the share that makes its app openable.
  function shareHere(ws, ep) {
    if (grantsFor(ws, ep).length) return text('Sharing is not ready yet', 'muted');
    const offer = ['tailnet', 'lan'].map(id => state.capabilities[id] && shareOffer(ws, ep, id)).find(node => node && node.matches('button'));
    const url = publishedOnHost(ep) && currentEndpointUrl(ws, ep);
    if (!offer) return url ? hostAddress(ep, url, url.replace('https://', '')) : text('No live URL', 'muted');
    offer.replaceChildren(element('span', '', offer.firstChild, 'Share to open here'),
      ep.tailnet_candidate ? code(clean(ep.tailnet_candidate.replace('https://', ''))) : '');
    offer.setAttribute('aria-label', 'Share to open here');
    offer.classList.add('share-here', 'address-action');
    offer.dataset.key = 'here-' + ep.hostname;
    return offer;
  }

  function copyButton(label, value, message, key, iconOnly = false) {
    return button(label, async event => {
      if (!event.currentTarget.isConnected) return;
      try {
        await navigator.clipboard.writeText(value);
        if (!session.signal.aborted) notify(message);
      } catch {
        if (!session.signal.aborted) notify('Could not copy. Select the text and copy it manually.');
      }
    }, { key, glyph: 'copy', only: iconOnly });
  }

  function terminalStart(ws) {
    if (!ws.path.startsWith('/') || /[\x00-\x1f\x7f]/.test(ws.path)) {
      return note('On the host, enter this checkout with your project tools active and run parcela up.');
    }
    const command = "cd '" + ws.path.replaceAll("'", "'\\''") + "' && parcela up";
    return div('terminal',
      note('To use your terminal’s project tools, run this on the host after reviewing the start plan.'),
      element('pre', 'command', command),
      copyButton('Copy start command', command, 'Start command copied', 'copy-start-' + ws.workspace));
  }

  function checkoutType(ws) {
    const source = ws.vcs === 'git' ? 'Git' : ws.vcs === 'jj' ? 'jj' : 'Directory';
    return label(ws.role) + ' · ' + source;
  }

  function checkoutFields(ws) {
    return [ws.name, ws.path, ws.project, ws.workspace, ws.run, checkoutType(ws)];
  }

  function projects() {
    const { names, loading } = reservations;
    const reserved = new Map();
    let checked = 0;
    for (const ws of state.workspaces) {
      const current = new Set(endpoints(ws).map(ep => ep.hostname));
      const inactive = [];
      for (const host of names?.[ws.workspace] || []) {
        const url = localUrl(host);
        if (!url) continue;
        checked++;
        if (!current.has(host)) inactive.push(url);
      }
      reserved.set(ws.workspace, inactive);
    }

    // Show the address or service that matched when the card would hide it.
    const hits = new Map();
    const entries = state.workspaces.filter(ws => {
      if (project && ws.project !== project) return false;
      if (!query || matches(...checkoutFields(ws))) return true;
      const found = [...endpoints(ws).flatMap(e => [e.url, e.service, e.backend_port]),
        ...currentGrants(ws).flatMap(g => [g.url, audience(g), networkName(g)]), ...reserved.get(ws.workspace),
        ...Object.values(ws.ports || {}), ...(ws.services || []).map(s => s.name)].filter(field => matches(field));
      hits.set(ws.workspace, new Set(found.map(field => clean(field))));
      return found.length;
    });
    const groups = {
      all: entries,
      ready: entries.filter(ws => ws.ready),
      stopped: entries.filter(ws => ws.state === 'stopped'),
      issues: entries.filter(hasIssue)
    };
    if (state.capabilities.lan || state.capabilities.tailnet || entries.some(ws => currentGrants(ws).length)) {
      groups.shared = entries.filter(ws => currentGrants(ws).some(g =>
        shareState(g) === 'published' &&
        endpoints(ws).some(ep => ep.service === g.service && publishedOnHost(ep))));
    }
    if (!groups[filter]) filter = 'all';
    setFilters(Object.fromEntries(Object.entries(groups).map(([id, items]) => [id, [label(id), items.length]])));
    const grouped = byProject(groups[filter]);
    $('#summary').textContent = (project ? '' : noun(grouped.size, 'project') + ' · ') +
      noun(groups[filter].length, 'checkout');
    $('#toolbar').hidden = !state.workspaces.length;
    if (!state.workspaces.length) return div('sections', attention(),
      empty('No projects yet', 'Add a checkout to review its commands before the first run.',
        button('View instructions', () => addCheckout()), 'projects'));

    const body = div('sections');
    const problems = !query && filter === 'all' && attention();
    if (problems) body.append(problems);
    if (!loading && (!names || checked !== state.health.usage?.names)) {
      body.append(div('warning', icon('issues'), 'Some reserved names could not be checked. Refresh to try again.'));
    }
    if (!grouped.size) body.append(loading ? note('Checking reserved names…') : noResults());
    for (const [id, items] of grouped) {
      const plots = div('parcels', ...items.map(ws => parcel(ws, hits.get(ws.workspace))));
      const siblings = state.workspaces.filter(ws => ws.project === id);
      if (!query && filter === 'all' && siblings.some(canRegisterSibling)) {
        const free = button('New checkout', () => addCheckout(id), { variant: 'row', glyph: 'plus', classes: 'free-parcel', key: 'free-' + id });
        free.setAttribute('aria-description', 'In ' + clean(id));
        free.setAttribute('aria-haspopup', 'dialog');
        plots.append(free);
      }
      const title = element('h2', '', colorButton(id),
        button(clean(id), () => navigate('projects', { project: id }), { variant: 'ghost', classes: 'project-link', key: 'project-' + id }));
      body.append(element('section', 'project-group', project ? null : title, plots));
    }
    return body;
  }

  // One line per problem. The checkout page has the full report.
  function attention() {
    const list = div('attention');
    const row = (title, problem, ...actions) => list.append(
      div('attention-row', icon('issues'), div('', element('strong', '', title), element('p', '', problem)), div('actions', ...actions)));
    if (state.health.edge !== 'connected' && !project) {
      row('HTTPS edge unavailable', 'Your user service cannot confirm its connection to the HTTPS edge.',
        button('View sharing', () => navigate('access'), { key: 'issue-edge' }));
    }
    for (const ws of state.workspaces) {
      if (!hasIssue(ws) || (project && ws.project !== project)) continue;
      const problems = [...(hasLocalIssue(ws) ? [remedy(ws)] : []),
        ...sharingIssues(ws).map(share => shareProblem(share) + '. ' + shareAdvice(share))];
      row(clean(ws.project) + ' / ' + clean(ws.name), problems.join(' '),
        button('Inspect', () => openCheckout(ws), { key: 'issue-' + ws.workspace }));
    }
    if (!list.childElementCount) return null;
    return element('section', 'needs-attention', element('h2', '', 'Needs attention'), list);
  }

  const openCheckout = (ws, tab) => navigate('projects', { project: ws.project, checkout: ws.workspace, tab });

  function parcel(ws, hits) {
    const key = ws.workspace;
    const open = button(clean(ws.name), () => openCheckout(ws), { variant: 'row', classes: 'parcel-open', key: 'checkout-' + key });
    open.title = clean(ws.path);
    open.setAttribute('aria-description', clean(ws.path));
    const local = endpoints(ws);
    const primary = local.find(ep => address(ws, ep)) || local[0];
    const shared = privateDevice && currentGrants(ws).map(share => sharedApp(ws, share)).find(Boolean);
    const urls = ws.active && primary ? div('urls', shared || (privateDevice ? shareHere(ws, primary) : urlLabel(ws, primary))) : null;
    if (urls && local.length > 1) urls.append(count('+' + (local.length - 1)));
    const services = serviceEntries(ws, local).length;
    const size = hasLiveRun(ws) && services ? noun(services, 'service') : checkoutType(ws);
    const item = element('article', 'parcel ' + projectTone(ws.project),
      div('parcel-head', plot(ws), div('parcel-name', open, pathLabel(clean(ws.path)), checkoutStatus(ws))), urls,
      hits?.size ? div('hits', ...Array.from(hits, hit => code(hit))) : null,
      div('parcel-foot', text(size, 'muted'), checkoutActions(ws, true)));
    item.id = 'checkout-' + key;
    return item;
  }

  function checkoutStatus(ws) {
    const shared = currentGrants(ws).some(share => shareState(share) === 'published');
    return div('checkout-status', workspaceBadge(ws),
      sharingIssues(ws).length ? stateBadge('Sharing issue', 'busy') : shared ? stateBadge('Shared', 'shared') : null);
  }

  // A checkout drawn as a plot of land with one building per service.
  // Height and color follow the reported state of that service.
  function plot(ws) {
    const shape = (tag, attributes, ...children) => {
      const node = document.createElementNS('http://www.w3.org/2000/svg', tag);
      for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
      node.append(...children);
      return node;
    };
    const points = corners => corners.map(([x, y, z]) => [48 + (x - y) * 42, 34 + (x + y) * 21 - z]
      .map(n => n.toFixed(1)).join()).join(' ');
    const face = (name, ...corners) => shape('polygon', { class: name, points: points(corners) });
    const box = (x0, y0, x1, y1, base, top) => [
      face('left', [x0, y1, top], [x1, y1, top], [x1, y1, base], [x0, y1, base]),
      face('right', [x1, y0, top], [x1, y1, top], [x1, y1, base], [x1, y0, base]),
      face('top', [x0, y0, top], [x1, y0, top], [x1, y1, top], [x0, y1, top])];

    const entries = serviceEntries(ws, endpoints(ws)).slice(0, 9);
    const side = Math.max(1, Math.ceil(Math.sqrt(entries.length)));
    const drawing = shape('svg', { class: 'plot', viewBox: '4 10 88 74', 'aria-hidden': 'true' },
      shape('g', { class: 'ground' }, ...box(0, 0, 1, 1, -6, 0)));
    entries.forEach(({ service }, index) => {
      const status = ws.active ? service?.status || 'pending' : 'stopped';
      const tone = status === 'running' ? 'good' : ['exited', 'failed', 'unavailable'].includes(status) ? 'bad' : status === 'stopped' ? 'idle' : 'busy';
      const height = { good: 22, busy: 10, bad: 5, idle: 0 }[tone];
      const size = 0.84 / side;
      const gap = size * 0.14;
      const x = 0.08 + (index % side) * size;
      const y = 0.08 + Math.floor(index / side) * size;
      drawing.append(shape('g', { class: 'building ' + tone }, ...box(x + gap, y + gap, x + size - gap, y + size - gap, 0, height)));
    });
    return drawing;
  }

  function checkoutActions(ws, compact = false) {
    const key = ws.workspace;
    const actions = div('actions');
    if (ws.run && !preparationPending(ws)) actions.append(logButton(ws, compact));
    if (retirementPending(ws)) {
      actions.append(button('Finish retirement', () => review(ws, 'retire'), { variant: 'danger', key: 'retire-' + key }));
    } else if (preparationPending(ws)) {
      actions.append(button('View settings', () => navigate('settings'), { glyph: 'settings', key: 'settings-' + key }));
    } else if (canStart(ws)) {
      actions.append(button('Start', () => review(ws, 'up'), { glyph: 'start', variant: compact ? 'soft' : 'primary', key: 'start-' + key }));
    } else if (canStop(ws)) {
      actions.append(button(ws.release_pending ? 'Finish stop' : 'Stop', () => stop(ws), { glyph: 'stop', key: 'stop-' + ws.run }));
    }
    return actions;
  }

  const tabIcons = { services: 'services', plan: 'commands', details: 'details' };
  const checkoutTabs = { services: 'Services', plan: 'Commands & data', details: 'Details' };

  function checkoutPage(ws) {
    const local = endpoints(ws);
    const entries = serviceEntries(ws, local);
    const primary = local.find(ep => address(ws, ep));
    const actions = checkoutActions(ws);
    if (primary) {
      const open = appLink(address(ws, primary), 'open-app-' + ws.workspace, 'Open app');
      open.classList.add('open-app');
      actions.append(open);
    }
    const head = div('checkout-head', plot(ws), div('checkout-identity',
      div('actions', checkoutStatus(ws), text(checkoutType(ws), 'muted')), pathLabel(clean(ws.path))), actions);

    const tabs = element('nav', 'tabs');
    tabs.setAttribute('aria-label', 'Checkout');
    for (const [id, name] of Object.entries(checkoutTabs)) {
      const item = button(name, () => {
        const from = $('.tabs [aria-current]').getBoundingClientRect();
        tab = id;
        renderContent();
        glide($('.tabs [aria-current]'), from, '::after');
        move($('.tab-body'), { opacity: [0, 1], translate: ['0 6px', '0 0'] });
      }, { variant: 'row', key: 'tab-' + id, glyph: tabIcons[id] });
      if (id === tab) item.setAttribute('aria-current', 'true');
      tabs.append(item);
    }
    const bodies = { services: servicesTab, plan: planTab, details: detailsTab };
    const body = element('article', 'checkout-page ' + projectTone(ws.project), head, tabs, div('tab-body', ...bodies[tab](ws, entries).filter(Boolean)));
    body.id = 'checkout-' + ws.workspace;
    return body;
  }

  function servicesTab(ws, entries) {
    const body = [];
    if (hasLocalIssue(ws)) body.push(div('warning', icon('issues'), div('', element('p', '', remedy(ws)),
      ws.reason ? code(clean(ws.reason)) : null)));
    // A service shows its own share. Keep the ones whose service is gone.
    body.push(...currentGrants(ws).filter(share => !entries.some(({ ep }) => ep?.service === share.service)).map(share => grantCard(ws, share)));
    if (ws.teardown || ws.teardown_error) body.push(fields({
      ...(ws.teardown ? { 'Final teardown': label(ws.teardown) } : {}),
      ...(ws.teardown_error ? { 'Teardown detail': clean(ws.teardown_error) } : {})
    }));
    if (ws.waiting?.length) body.push(note('Waiting for ' + ws.waiting.join(', ')));
    if (!ws.run && canStart(ws)) {
      body.push(note('This checkout has not run yet. Choose Start to review its commands and data.'), terminalStart(ws));
    }
    if (entries.length) body.push(processGroup(!ws.active && !retirementPending(ws) ? 'Last run' : 'Running now', 'services', entries));
    const hooks = (ws.services || []).filter(service => hookLabel(ws, service.name));
    if (hooks.length) {
      body.push(processGroup(ws.teardown ? 'Run hooks' : 'Startup hooks', 'run-hooks',
        hooks.map(service => ({ ws, name: service.name, service }))));
    }
    return body.length ? body : [note('No services reported for this checkout.')];
  }



  // Keep the loaded plan through ordinary polls. Read it again when the
  // workspace changes, because every action here is bound to its revision.
  function planTab(ws) {
    const key = JSON.stringify([ws.workspace, ws.revision, ws.state, ws.active, ws.reason, ws.checkout_state]);
    if (planView?.key === key) return [planView.node];
    const node = div('plan-view');
    const load = planView = { key, node };
    const message = retirementPending(ws) ? 'Finish retirement before reviewing another start.'
      : ws.checkout_state !== 'verified' || ws.state === 'uncertain' ? remedy(ws) : null;
    node.append(note(message || 'Reading the current plan…'));
    if (!message) readPlan(ws).then(plan => {
      if (planView !== load) return;
      const run = section('Commands');
      commands(plan, run);
      if (ws.environment_file) {
        run.append(element('h3', '', 'Private environment'), code(clean(ws.environment_file)),
          note('Optional. Save a JSON object here with permissions 600. Strings set variables and null removes them. Trusted commands can read every value. Stop and start to apply edits.'));
      }
      const data = section('Data');
      dataReview(ws, plan, data);
      teardownReview(ws, plan, data, true);
      node.replaceChildren(run, data);
    }).catch(error => {
      if (planView !== load) return;
      node.replaceChildren(div('warning', icon('issues'), error.message || 'The current plan could not be verified.'),
        button('Try again', () => { planView = null; renderContent(); }, { key: 'retry-plan' }));
    });
    return [node];
  }

  function detailsTab(ws, entries) {
    const processes = entries.map(entry => entry.service).filter(s => ws.active && s?.pid);
    const about = section('Checkout', fields({
      Folder: code(clean(ws.path)),
      ...(ws.data_location ? { 'Data location': dataLocation(ws.data_location) } : {}),
      'Workspace ID': code(ws.workspace),
      'Run ID': ws.run ? code(ws.run) : ws.state === 'uncertain' ? 'Unknown' : 'Never started',
      'Run supervisor': ws.owner_pid ? `PID ${ws.owner_pid}` : 'No live run supervisor reported',
      ...(processes.length ? { 'Service PIDs': code(processes.map(s => clean(s.name) + ' ' + s.pid).join(' · ')) } : {}),
      ...(Object.keys(ws.ports || {}).length ? { [ws.active ? 'Allocated ports' : 'Last allocated ports']:
        code(Object.entries(ws.ports).map(([name, port]) => name + ' ' + port).join(' · ')) } : {})
    }));
    const versioned = ws.checkout_state === 'verified' && ['git', 'jj'].includes(ws.vcs);
    if (versioned) {
      const title = ws.vcs === 'git' ? 'List Git worktrees' : 'List jj workspaces';
      about.append(fields({ [privateDevice ? title + ' on the host' : title]: code('parcela -w ' + ws.workspace + ' status --worktrees') }),
        button('Inspect checkout', () => {
          openDialog('Checkout status', true);
          panel.append(fields({ Checkout: code(clean(ws.path)), 'Workspace ID': code(ws.workspace) }));
          checkoutInspection(ws, true);
          footer.replaceChildren(button('Done', closeDialog, { variant: 'ghost' }));
        }, { glyph: 'branch', key: 'inspect-checkout-' + ws.workspace }));
    }
    const { names, loading } = reservations;
    const current = new Set(endpoints(ws).map(ep => ep.hostname));
    const reserved = (names?.[ws.workspace] || []).filter(host => !current.has(host)).map(localUrl).filter(Boolean);
    const inactive = section('Reserved names');
    inactive.classList.add('reserved');
    if (loading) inactive.append(note('Checking reserved names…'));
    else if (!names) inactive.append(note('Some reserved names could not be checked. Refresh to try again.'));
    else if (reserved.length) inactive.append(
      note('These addresses are inactive. They count toward your quota until you retire this checkout.'), ...reserved.map(url => code(url.replace('https://', ''))));
    else inactive.append(note('This checkout has no inactive addresses.'));
    const remove = canRetire(ws) && !retirementPending(ws)
      ? section('Remove checkout', note('Give up its registration and addresses. Your folder and data stay in place.'),
        button('Remove checkout', () => review(ws, 'retire'), { variant: 'danger', key: 'retire-' + ws.workspace }))
      : section('Remove checkout', note(retirementPending(ws) ? 'Finish the interrupted retirement first.' : 'Stop this checkout before you remove it.'));
    return [about, inactive, remove];
  }

  function logButton(ws, compact) {
    const open = button('Logs', () => logs(ws), {
      glyph: 'logs', only: compact, tooltip: 'Logs for ' + clean(ws.name), variant: compact ? 'ghost' : 'soft', key: 'logs-' + ws.workspace
    });
    open.setAttribute('aria-haspopup', 'dialog');
    return open;
  }

  function preparationPending(ws) {
    return ws.reason === 'preparation_pending';
  }

  function canStop(ws) {
    return ws.active && ws.run && ws.state !== 'uncertain' && ws.reason !== 'owner_unavailable' && !preparationPending(ws);
  }

  function canRetire(ws) {
    return ws.active === false && ['stopped', 'failed'].includes(ws.state);
  }

  function retirementPending(ws) {
    return ws.reason === 'retirement_pending';
  }

  function canStart(ws) {
    return canRetire(ws) && !retirementPending(ws) && ws.checkout_state === 'verified';
  }

  function workspaceBadge(ws) {
    if (retirementPending(ws)) return badge('retirement_pending');
    if (ws.release_pending) return badge('release_pending');
    if (ws.teardown === 'running') return badge('teardown');
    if (canRetire(ws) && ws.checkout_state !== 'verified') return badge(ws.checkout_state);
    return badge(ws.state);
  }

  // A retiring checkout may have already released its last endpoint.
  const endpoints = ws => retirementPending(ws) ? [] : ws.endpoints;

  function dataLocation(location) {
    return { home: 'Home directory', installation: 'Installation state' }[location];
  }

  function routeHelp(ws, ep) {
    if (privateDevice && ep.route === 'published') {
      if (grantsFor(ws, ep).length) return 'Local URLs open only on the host. Choose Manage access to check visitor approvals.';
      return state.capabilities.tailnet
        ? 'This URL opens only on the host. Share this service on the tailnet to request access here.'
        : 'Open this URL in a browser on the host. Tailnet sharing is unavailable for this account.';
    }
    switch (ep.route) {
      case 'published': return address(ws, ep) ? 'Open the local URL on this machine.' : 'Inspect this URL in the terminal.';
      case 'stopped': return 'Review the checkout and start its environment.';
      case 'verifying': return 'Waiting for the edge to confirm this route.';
      case 'certificate_unavailable': return 'Ask the administrator to check the local issuer and certificate.';
      case 'owner_unavailable': return 'Inspect the run supervisor and service logs before taking any action.';
      case 'edge_unavailable': return 'Check edge connectivity in Settings.';
      default: return 'Review the service status and logs.';
    }
  }

  // A retirement and another checkout's allocation between polls can
  // leave the total unchanged. Ignore ordinary heartbeat and health churn.
  function reservationsChanged(previous, next) {
    return previous.health.usage?.names !== next.health.usage?.names ||
      previous.workspaces.length !== next.workspaces.length ||
      previous.workspaces.some((before, i) => {
        const after = next.workspaces[i];
        return before.workspace !== after.workspace || before.run !== after.run ||
          retirementPending(before) !== retirementPending(after);
      });
  }

  // Read on entry, manual refresh or a change to the workspace inventory.
  // A late response must not replace a newer inventory.
  async function readReservations() {
    const request = reservations = { loading: true };
    try {
      request.names = (await api('/reservations')).hostnames;
    } catch {
      // Keep current endpoints visible even when the edge is unavailable.
    }
    request.loading = false;
    if (reservations === request && !session.signal.aborted) renderContent();
  }

  function more(key, title) {
    const summary = element('summary', '', icon('expand'), title);
    summary.dataset.key = key;
    const panel = element('details', 'terminal', summary);
    panel.open = openPanels.has(key);
    return panel;
  }

  // An endpoint can arrive before its process report. Both views must present
  // the same address and apply the same checks to every action.
  function serviceEntries(ws, local) {
    const entries = new Map((ws.services || []).filter(service => !hookLabel(ws, service.name))
      .map(service => [service.name, { ws, name: service.name, service }]));
    for (const ep of local) {
      const entry = entries.get(ep.service) || { ws, name: ep.service };
      entry.ep = ep;
      entries.set(entry.name, entry);
    }
    return [...entries.values()];
  }

  function processGroup(title, classes, entries) {
    const heading = element('h2', '', title);
    const rows = entries.map(({ ws, name, service, ep }) => serviceRow(ws, name, service, ep));
    return element('section', 'service-group', heading, div(classes, ...rows));
  }

  function hasLiveRun(ws) {
    return ws.active && ws.run && !retirementPending(ws);
  }

  function services() {
    const entries = state.workspaces.filter(hasLiveRun).flatMap(ws => serviceEntries(ws, endpoints(ws)));
    $('#toolbar').hidden = !entries.length;
    if (!entries.length) {
      return empty('No active services', 'Start a checkout to see its services here.',
        button('Browse projects', () => navigate('projects'), { glyph: 'projects' }), 'services');
    }

    const status = entry => entry.service?.status || 'pending';
    const results = query ? entries.filter(({ ws, name, ep, service }) => matches(
      ...checkoutFields(ws), name, ep?.url, ep?.backend_port, service?.pid, ws.ports?.[name],
      ...(ep ? grantsFor(ws, ep).map(share => share.url) : []))) : entries;
    const counts = new Map(entries.map(entry => [status(entry), 0]));
    for (const entry of results) counts.set(status(entry), counts.get(status(entry)) + 1);
    if (!counts.has(filter)) filter = 'all';
    setFilters({ all: ['All', results.length],
      ...Object.fromEntries(Array.from(counts, ([key, n]) => [key, [label(key), n]])) });
    const selected = results.filter(entry => filter === 'all' || status(entry) === filter);
    const checkouts = new Set(selected.map(entry => entry.ws));
    $('#summary').textContent = noun(selected.length, 'service') + ' · ' + noun(checkouts.size, 'checkout');
    if (!selected.length) return noResults();

    // A stable sort preserves catalog order within each status group.
    const problem = entry => ['exited', 'failed', 'unavailable'].includes(status(entry));
    selected.sort((a, b) => Number(problem(b)) - Number(problem(a)));
    const body = div('service-index');
    const columns = div('columns', ...['Project', 'Checkout', 'Service', 'Status', 'Port / HTTPS'].map(name => text(name)));
    columns.setAttribute('aria-hidden', 'true');
    body.append(columns);
    for (const { ws, name, service, ep } of selected) {
      const open = button('', () => openCheckout(ws),
        { variant: 'ghost', classes: 'project-link', key: 'checkout-link-' + ws.workspace + '-' + name });
      open.append(projectMark(ws.project), text(clean(ws.project)));
      const branch = div('branch', icon('branch'), code(clean(ws.name)));
      open.title = branch.title = clean(ws.path);
      open.setAttribute('aria-label', 'View checkout ' + clean(ws.project) + ' / ' + clean(ws.name));
      body.append(element('article', 'service-entry', open, branch, serviceRow(ws, name, service, ep)));
    }
    return body;
  }

  // A previous run can also have an ordinary service named teardown.
  function logStream(ws, name) {
    return ws.teardown && name === 'teardown' ? 'hooks_teardown' : name;
  }

  function hookLabel(ws, name) {
    // The manifest reserves setup and prestart for hooks. A final teardown
    // has its own run and log stream even when a service uses that name.
    if (name === 'setup') return 'Setup';
    if (name === 'prestart') return 'Before start';
    if (logStream(ws, name) === 'hooks_teardown') return 'Final teardown';
    return null;
  }

  function canRestart(ws, service) {
    return canStop(ws) && ws.checkout_state === 'verified' && !ws.release_pending && service?.restartable;
  }

  function serviceRow(ws, name, service, ep) {
    const indexed = view === 'services';
    const title = hookLabel(ws, name) || clean(name);
    const identity = div('service-name', element('strong', '', title));
    const status = div('process-state');
    const header = div('service-head', div('service-summary', identity, status));
    if (!service && hasLiveRun(ws)) status.append(badge('pending'));
    if (service) {
      const detail = exitDetail(service);
      status.append(badge(service.status));
      if (detail) status.append(text(detail, 'muted'));
      if (ws.run && !preparationPending(ws)) {
        const stream = logStream(ws, name);
        const show = button('View ' + title + ' logs', () => logs(ws, stream),
          { variant: 'ghost', glyph: 'logs', only: true, classes: 'service-logs', key: 'service-logs-' + ws.run + '-' + name });
        const actions = div('actions', show);
        if (canRestart(ws, service)) {
          actions.append(button('Restart', () => restart(ws, service), {
            variant: 'ghost', glyph: 'refresh', only: true, tooltip: 'Restart ' + title, key: 'restart-' + ws.run + '-' + name
          }));
        }
        header.append(actions);
      }
    }
    const row = div('service', header);
    if (indexed) {
      const port = ep?.backend_port ?? ws.ports?.[name];
      const url = ep && address(ws, ep);
      const shared = privateDevice && ep && grantsFor(ws, ep).map(share => sharedApp(ws, share)).find(Boolean);
      const target = url ? appLink(url, 'visit-' + ep.hostname, port ?? 'Open') : shared || code(port ?? '—');
      if (url) target.setAttribute('aria-label', 'Open ' + url + ' in a new tab');
      row.append(div('port', target, ep && ep.route !== 'published' ? text(label(ep.route), 'route-state') : null));
    }
    if (!ep) return row;

    const [share] = grantsFor(ws, ep);
    const controls = serviceControls(ws, ep);
    // A paired device needs a share before it can open the app, so offer
    // that in the list. Everything else is in Connection details.
    const offerShare = privateDevice && indexed && !share && controls.querySelector('button');
    if (offerShare) {
      controls.classList.add('port-sharing');
      row.append(controls);
    }
    const connection = more('route-' + ep.hostname, indexed ? null : 'Connection details');
    const info = div(indexed ? 'route-info' : 'reach');
    if (indexed) {
      const summary = connection.querySelector('summary');
      summary.title = 'Connection details';
      summary.setAttribute('aria-label', 'Connection details for ' + clean(name));
      connection.append(info);
    }
    if (indexed) {
      info.append(localReach(ws, ep));
      if (controls.childElementCount && !offerShare) info.append(controls);
    } else info.append(localReach(ws, ep), ...networkReach(ws, ep));

    connection.append(fields({
      Owner: clean(ws.account) + ' · ' + clean(ws.path),
      Application: applicationReady(ws, ep) ? 'Ready' : 'Readiness unconfirmed',
      'Local name': code(endpointUrl(ep) ? ep.hostname : 'Invalid local URL'),
      ...(ep.route === 'published' ? { Route: 'Published' } : {}),
      'Backend port': ep.backend_port ?? 'Unavailable',
      Transport: ep.transport === 'loopback' ? 'HTTPS · Loopback only' : 'Unsupported',
      Authentication: ep.admission === 'local' ? 'Local access · No Parcela sign-in' : 'Unknown',
      Sharing: share ? audience(share) + ' · ' + clean(shareState(share)) : 'Private to this machine',
      ...(share ? {
        'Browser access': 'Separate approval for each browser. The app may also require sign-in.',
        'Sharing ends': shareEnd(share)
      } : {}),
      'Next step': routeHelp(ws, ep)
    }));
    if (ep.route === 'published') {
      connection.append(ep.local_timings ? localTimings(ep.local_timings)
        : note('Local request timings appear after the first app response.'));
    }
    if (indexed) row.append(connection);
    else {
      info.append(connection);
      row.append(info);
    }
    return row;
  }

  function localTimings(timing) {
    const table = element('table', 'timings');
    const duration = us => us < 1000 ? us + ' µs' :
      us < 1000000 ? Number((us / 1000).toFixed(1)) + ' ms' : (us / 1000000).toFixed(2) + ' s';
    const pending = timing.waiting ? note(noun(timing.waiting, 'request') +
      ' awaiting the first byte · Longest wait ' + duration(timing.oldest_us)) : null;
    if (!timing.count) return pending;
    const heading = (label, scope) => {
      const th = element('th', '', label);
      th.scope = scope;
      return th;
    };
    table.append(element('caption', '', 'Local request timings'),
      element('thead', '', element('tr', '', ...['Stage', 'Latest', 'P95', 'Slowest'].map(label => heading(label, 'col')))));
    const body = element('tbody', '');
    for (const [name, values] of [
      ['Queue and dispatch', timing.queue_us],
      ['Connect and verify', timing.connect_us],
      ['Wait for app', timing.wait_us],
      ['Time to first byte', timing.ttfb_us]
    ]) {
      body.append(element('tr', '', heading(name, 'row'),
        ...[values.last, values.p95, values.slowest].map(us => element('td', '', duration(us)))));
    }
    table.append(body);
    return div('local-timings', pending, table,
      note('Last ' + noun(timing.count, 'response') + ' · ' + timing.reused + ' reused an app connection. ' +
        (timing.last_reused ? 'The latest request reused its connection.' : 'The latest request opened a new connection.')),
      note('From HTTPS request headers to the first byte from the app. Queue includes dispatch to the user service. ' +
        'App wait includes the upload. P95 is per row. Slowest shows one request.'));
  }

  function unsupported(title, description) {
    return section(title, badge('unavailable'), note(description));
  }

  const expiry = seconds => new Date(seconds * 1000).toLocaleString();
  const live = share => share && ['announcing', 'verifying', 'published'].includes(share.state);
  const runBound = share => share.audience === 'tailnet' && share.expires_at === null;
  const shareEnd = share => runBound(share) ? 'When the run stops or sharing ends' : expiry(share.expires_at);
  const shareState = share => share.state === 'published' &&
    !runBound(share) && !(Number.isSafeInteger(share.expires_at) && share.expires_at * 1000 > Date.now()) ? 'expired' : share.state;
  const currentGrants = ws => (ws.shares || []).filter(s => ws.active && s.run === ws.run);
  const grantsFor = (ws, ep) => currentGrants(ws).filter(s => s.service === ep.service);
  const networkName = share => share.audience === 'lan' ? 'LAN' : 'Tailscale';
  const audience = grant => grant.audience === 'tailnet' ? 'Private tailnet' : 'Private LAN';

  // The edge reports clean expiry or completed withdrawal as "ended".
  // A pending withdrawal still needs attention after its deadline.
  const renewalPending = share => share.certificate?.state === 'renewal_pending';
  const needsAttention = share => renewalPending(share) || (!live(share) && !['ended', 'expired'].includes(share.state));
  const sharingIssues = ws => currentGrants(ws).filter(needsAttention);

  function manageAccess(share) {
    const ws = state.workspaces.find(item => currentGrants(item).includes(share));
    return button('Manage access', () => openCheckout(ws), { glyph: 'access', key: 'access-' + share.id });
  }

  function shareProblem(share) {
    const problem = renewalPending(share) ? 'Certificate renewal pending'
      : label(clean(share.state)).replace(/^Mdns /, 'mDNS ').replace(/^Lan /, 'LAN ');
    return clean(share.service) + ' · ' + audience(share) + ' · ' + problem;
  }

  // The button that shares a service on one network, or what is missing.
  function shareOffer(ws, ep, network) {
    if (!ws.ready || !publishedOnHost(ep) || !currentEndpointUrl(ws, ep)) return null;
    const lan = network === 'lan';
    const name = lan ? 'LAN' : 'tailnet';
    const title = lan ? 'Share on LAN' : 'Share on Tailscale';
    if (lan ? !ep.lan_candidate : !ep.tailnet_candidate) {
      return note('Stop and start this checkout to enable sharing on the ' + name + '.');
    }
    if (!lan && state.health.tailnet_apps === 'services' &&
        !state.health.service_approvals?.includes(ep.tailnet_candidate)) {
      return div('stack', element('strong', '', 'Service approval needed'), code(clean(ep.tailnet_candidate.replace('https://', ''))),
        note('Ask the administrator to assign TCP 443 to ' + clean(state.health.service_host) + ' as the sole host.'));
    }
    const message = lan
      ? 'This advertises one name on the approved private network. Visitors must trust the installation certificate and receive your approval. Other services stay local.'
      : 'This makes the service reachable on the private tailnet. Approve each browser separately, including paired dashboard devices.';
    return button(title, () => confirmAction(ws, 'Share this service on the ' + name + '?',
      message, title, 'share', { run: ws.run, service: ep.service, audience: network }, name + ' sharing requested'),
    { glyph: 'access', key: 'share-' + network + '-' + ep.hostname });
  }

  function serviceControls(ws, ep) {
    const [grant] = grantsFor(ws, ep);
    if (grant) return div('actions', manageAccess(grant), endSharing(ws, grant));
    const offers = Object.keys(networks).map(id => state.capabilities[id] && shareOffer(ws, ep, id)).filter(Boolean);
    const buttons = offers.filter(offer => offer.matches('button'));
    // Without anything to share on, one reason is enough.
    return div('actions', ...(buttons.length ? buttons : offers.slice(0, 1)));
  }



  function grantFields(share) {
    return fields({
      Service: code(clean(share.service)), Audience: audience(share),
      Address: code(clean(share.url)), 'Sharing ends': shareEnd(share)
    });
  }

  function appResponse(result) {
    const status = result?.status;
    if (!Number.isInteger(status) || status < 200 || status > 599 || !Number.isSafeInteger(result.at_unix)) {
      return 'No app response observed yet';
    }
    const message = status === 403
      ? 'The app denied a request. Check its allowed hosts and sign-in rules for this exact address.'
      : status >= 500 ? 'Check the service logs for an application error.' : null;
    return div('', code('HTTP ' + status), ' · ' + expiry(result.at_unix), message && note(message));
  }

  function requestDetails(visitor) {
    const values = { Peer: code(clean(visitor.peer)), Status: badge(visitor.state) };
    if (visitor.code) values['Comparison code'] = element('code', 'comparison', clean(visitor.code));
    if (visitor.request_expires_in != null) values['Request ends'] = expiry(Date.now() / 1000 + visitor.request_expires_in);
    if (visitor.access_expires_in != null) values['Access ends'] = expiry(Date.now() / 1000 + visitor.access_expires_in);
    if (visitor.state === 'active') {
      const response = div('', appResponse(visitor.last_app_response));
      response.dataset.response = '';
      values['Last app response'] = response;
    }
    return fields(values);
  }

  function visitorControls(ws, share, visitor) {
    const actions = div('actions');
    const add = (decision, title, message, result) => {
      const params = { run: ws.run, share: share.id, visitor: visitor.id, decision };
      actions.append(button(title, () => confirmAction(ws, title + '?', message, title, 'visitor',
        params, result, decision !== 'approve'),
      { variant: decision === 'approve' ? 'primary' : 'danger', key: decision + visitor.id }));
    };
    if (visitor.state === 'requested') {
      add('approve', 'Approve browser', 'Compare the code with the person requesting access. Approve only if both codes and the intended service match.', 'Browser approved');
      add('deny', 'Deny request', 'This browser will need to request access again.', 'Request denied');
    } else if (['active', 'approved'].includes(visitor.state)) {
      add('revoke', 'Revoke access', 'This closes the browser’s access to this service, including active connections.', 'Browser access revoked');
    }
    return div('visitor', requestDetails(visitor), actions);
  }

  // Never put visitor codes in the general status, history or browser storage.
  // A late response cannot replace a different card or a newer decision.
  async function updateVisitors(card) {
    if (!card.isConnected || card.loading || saving || !state) return;
    const { ws, share } = card.grant;
    const request = revision;
    card.loading = true;
    try {
      const data = await api(workspacePath(ws, 'visitors/' + share.id));
      if (request !== revision || !card.isConnected || !state) return;
      if (data.workspace !== ws.workspace || data.share.id !== share.id || data.share.run !== ws.run ||
          !Array.isArray(data.visitors)) throw new Error('Access changed');
      const signature = JSON.stringify(data.visitors.map(v => [v.id, v.peer, v.code, v.state]));
      // A busy browser can receive a response on every poll. Keep decision
      // controls in place so a live update cannot interrupt a revocation.
      if (card.signature === signature) {
        data.visitors.forEach((visitor, index) => {
          const cell = card.children[index]?.querySelector('[data-response]');
          if (cell) cell.replaceChildren(appResponse(visitor.last_app_response));
        });
        return;
      }
      card.signature = signature;
      const rows = data.visitors.map(v => visitorControls(ws, share, v));
      card.replaceChildren(...(rows.length ? rows : [note('Nobody yet. Open the link in another browser, then approve it here.')]));
    } catch {
      if (request !== revision || !card.isConnected || !state) return;
      card.signature = null;
      card.replaceChildren(note('Cannot verify visitors. Refresh to check this share.'));
    } finally {
      card.loading = false;
    }
  }

  // Only the current published origin can become a link. A LAN name uses the
  // edge port, and its visitors also need to trust the certificate.
  function sharedApp(ws, share, full = false) {
    if (!ws.ready || share.run !== ws.run || shareState(share) !== 'published') return null;
    const ep = endpoints(ws).find(entry => entry.service === share.service);
    const lan = share.audience === 'lan';
    if (!ep || !publishedOnHost(ep) || !currentEndpointUrl(ws, ep) || (lan ? !ep.lan_candidate : ep.tailnet_candidate !== share.url)) return null;
    let url;
    try { url = new URL(share.url); } catch { return null; }
    if (url.protocol !== 'https:' || url.origin !== share.url || url.hostname === location.hostname) return null;
    if (lan ? Number(url.port || 443) !== state.health.port || !/^[a-z0-9][a-z0-9-]{0,61}[a-z0-9]\.local$/.test(url.hostname)
      : url.port || /\.(localhost|local)$/.test(url.hostname) ||
        !/^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]{0,61}[a-z0-9]$/.test(url.hostname)) return null;
    const link = appLink(url.origin, 'open-shared-' + share.id, 'Open shared app', full ? code(url.origin) : null);
    link.setAttribute('aria-description', clean(ws.name) + ' · ' + clean(share.service) + ' · ' + url.origin);
    if (!runBound(share)) {
      link.dataset.expires = share.expires_at * 1000;
      link.addEventListener('click', event => {
        if (shareState(share) !== 'published') {
          event.preventDefault();
          renderContent();
        }
      });
    }
    return link;
  }

  function shortApp(share) {
    if (!share.short_url) return null;
    let url;
    try { url = new URL(share.short_url); } catch { return null; }
    const canonical = new URL(share.url).hostname.split('.').slice(1).join('.');
    const [label, ...zone] = url.hostname.split('.');
    if (url.origin !== share.short_url || url.protocol !== 'https:' || url.port ||
        zone.join('.') !== canonical || !/^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(label)) return null;
    return appLink(url.origin, 'open-short-' + share.id, 'Open short address', code(url.origin));
  }

  function shareAdvice(share) {
    if (shareState(share) === 'expired') return 'This address has expired. Review access before sharing again.';
    if (renewalPending(share)) {
      return 'The current certificate works until ' + expiry(share.certificate.expires_at) +
        '. Ask the administrator to check the replacement certificate and key before then.';
    }
    switch (share.state) {
      case 'announcing': return 'Waiting for the local network to confirm this name.';
      case 'verifying': return 'Checking the device, route and certificate. Wait for publication before sending the link.';
      case 'service_approval_required':
        return 'Ask the administrator to confirm TCP 443, the assigned addresses and ' +
          clean(state.health.service_host) + ' as the sole host for this Service. The local app is unchanged.';
      case 'private_certificate_unavailable':
        return 'Ask the administrator to check the private certificate chain, hostname and expiry.';
      case 'private_dns_unavailable':
        return 'Ask the administrator to check that this name resolves only to the embedded device. Then share again.';
      case 'private_route_timeout':
      case 'private_route_lost':
      case 'private_route_unavailable':
      case 'device_unavailable':
        return 'Check the private device and DNS assignment with the administrator before sharing again.';
      case 'tailnet_withdrawal_failed':
        return 'Admission has closed. The device could not confirm withdrawal. Check the device before sharing again.';
      case 'drain_pending':
      case 'mdns_withdrawal_pending':
      case 'tailnet_withdrawal_pending':
        return 'Admission has closed. The network has not confirmed withdrawal yet.';
      case 'mdns_conflict':
        return 'This name is already in use on the network. Resolve the conflict before sharing again.';
      case 'lan_interface_lost': return 'Check the configured LAN address before sharing again.';
      default: return share.state.startsWith('mdns_') ? 'Check Avahi on the configured network before trying again.'
        : 'Access has ended. Check the network and local route before sharing again.';
    }
  }

  function grantCard(ws, share) {
    return section(clean(ws.name) + ' · ' + clean(share.service), div('reach', ...sharedReach(ws, share)));
  }

  function endSharing(ws, share) {
    const end = live(share) ? 'End sharing' : 'Clear notice';
    return button(end, () => confirmAction(ws, end + '?',
      'Remove this address and any browser approvals. The local service keeps running.',
      end, 'unshare', { run: ws.run, share: share.id }, 'Access ended', true),
    { variant: 'danger', key: 'end-' + share.id });
  }

  function deviceStatus(device) {
    return device.active ? stateBadge('Active', 'good') : stateBadge('Suspended', 'busy');
  }

  async function reviewDevice(device) {
    const view = openDialog('Revoke device access?');
    panel.append(fields({
      Device: code(clean(device.node)),
      'Tailscale user': code(clean(device.user)),
      Approval: deviceStatus(device)
    }), note('This ends access to your dashboard on that device. To reconnect, pair it again from your terminal.'));
    try {
      const review = await api('/devices/prepare', { device: device.id });
      if (view !== modal || !state) return;
      if (!review.approval || review.device?.id !== device.id) {
        throw new Error('Device approval changed. Refresh and review again.');
      }
      if (review.current) {
        panel.append(div('warning', icon('issues'), 'You are using this device. Revoking it will sign you out.'));
      }
      footer.append(button('Revoke device', () => save('/devices/revoke',
        { approval: review.approval }, 'Device access revoked'), { variant: 'destructive' }));
    } catch (error) {
      if (view === modal && state) fail(error);
    }
  }

  function privateDashboard(remote) {
    const certificate = remote.certificate;
    const status = badge(certificate?.state || 'unavailable');
    if (certificate?.state === 'renewal_pending') status.classList.add('busy');
    const rows = [setting('Private address', remote.ready ? 'Opens this dashboard from a paired browser.' : ({
      edge_unavailable: 'The HTTPS edge is unavailable. Run parcela doctor on the host.',
      private_device_unavailable: 'The embedded Tailscale device is offline. Check its connection.',
      private_agent_unavailable: 'Your user service is waiting for a private connection.',
      certificate_unavailable: 'The certificate cannot be verified. Check its renewal on the host.'
    }[remote.reason] || 'Check private access with parcela doctor on the host.'),
    div('stack end', code(clean(remote.hostname)), div('actions', remote.ready && certificate?.state === 'ready' ? null
      : badge(remote.ready ? 'ready' : 'unavailable'), status)))];
    if (!Array.isArray(remote.devices)) {
      rows.push(note('Device records are unavailable. Refresh after the account reconnects.'));
    } else if (!remote.devices.length) {
      rows.push(note('No devices are paired with your account.'));
    } else {
      for (const device of remote.devices) {
        const row = div('setting',
          div('device-name', code(clean(device.node)), text('Tailscale user ' + clean(device.user), 'muted')),
          div('actions', deviceStatus(device), button('Revoke', () => reviewDevice(device),
            { variant: 'danger', key: 'revoke-' + device.node })));
        row.setAttribute('role', 'group');
        row.setAttribute('aria-label', 'Device ' + clean(device.node));
        rows.push(row);
      }
    }
    if (remote.ready) rows.push(setting('Pair another browser', 'Run this on the host, then open its one-use link in that browser.', code('parcela ui --pair')));
    return rows;
  }

  // Three ways in, each with who can use it, what answers and what it opens.
  function connections() {
    const { health, capabilities } = state;
    const running = state.workspaces.filter(hasLiveRun).flatMap(ws => endpoints(ws).map(ep => ({ ws, ep })));
    const shared = state.workspaces.flatMap(ws => currentGrants(ws).map(share => ({ ws, share })));
    const app = (ws, service, url) => {
      const item = button('', () => openCheckout(ws), { variant: 'row', classes: 'map-app', key: 'map-' + url });
      item.append(projectMark(ws.project), div('stack', element('strong', '', clean(ws.name) + ' · ' + clean(service)),
        code(clean(url.replace('https://', '')))));
      return item;
    };
    const lane = (glyph, who, people, entry, status, details, apps, none) => {
      const row = div('lane', div('map-who', icon(glyph), div('stack', element('strong', '', who), text(people, 'muted'))),
        div('map-entry', div('stack', element('strong', '', entry), ...details.filter(Boolean).map(line => text(line, 'muted'))), status),
        div('map-apps', ...(apps.length ? apps : [text(none, 'muted')])));
      row.classList.toggle('live', apps.length > 0);
      return row;
    };
    const local = running.filter(({ ep }) => publishedOnHost(ep) && ep.url);
    const on = audience => shared.filter(({ share }) => share.audience === audience && shareState(share) === 'published');
    const remote = health.remote_dashboard;
    const names = health.tailnet_zone ? 'Your domain: *.' + clean(health.tailnet_zone)
      : Array.isArray(health.service_approvals) ? noun(health.service_approvals.length, 'app') + ' approved in Tailscale' : null;
    return div('map',
      lane('monitor', privateDevice ? 'The host' : 'This computer', 'Anyone signed in to it', 'HTTPS edge', badge(health.edge),
        ['localhost, port ' + health.port], local.map(({ ws, ep }) => app(ws, ep.service, ep.url)), 'No web service is running.'),
      capabilities.tailnet
        ? lane('devices', 'Your Tailscale devices', Array.isArray(remote?.devices) ? noun(remote.devices.length, 'browser') + ' paired with this dashboard' : 'Approved one browser at a time',
          'Tailscale device', remote ? badge(remote.ready ? 'ready' : 'unavailable') : null,
          [clean(health.tailnet_device || remote?.hostname || ''), names], on('tailnet').map(({ ws, share }) => app(ws, share.service, share.url)), 'Nothing shared.')
        : lane('devices', 'Your Tailscale devices', 'Off', 'Not set up', null, ['The administrator can enable it'], [], 'Nothing shared.'),
      capabilities.lan
        ? lane('wifi', 'Your local network', 'Approved one browser at a time', clean(health.lan?.interface || 'Private network'), null, [clean(health.lan?.address || '')],
          on('lan').map(({ ws, share }) => app(ws, share.service, share.url)), 'Nothing shared.')
        : lane('wifi', 'Your local network', 'Off', 'Not set up', null, ['The administrator can enable it'], [], 'Nothing shared.'));
  }

  function access() {
    const shared = state.workspaces.flatMap(ws => currentGrants(ws).map(share => ({ ws, share })));
    const offers = state.workspaces.filter(hasLiveRun).flatMap(ws => endpoints(ws).filter(ep => !grantsFor(ws, ep).length)
      .map(ep => ({ ws, ep, controls: serviceControls(ws, ep) }))).filter(({ controls }) => controls.childElementCount);
    const body = div('sections', element('section', 'settings-group', element('h2', '', 'What can be opened, and from where'), connections()));
    if (shared.length) {
      body.append(element('section', 'settings-group', element('h2', '', 'Shared now'),
        div('cards', ...shared.map(({ ws, share }) => grantCard(ws, share)))));
    }
    if (offers.length) {
      body.append(element('section', 'settings-group', element('h2', '', 'Ready to share'), div('reach offers',
        ...offers.map(({ ws, ep, controls }) => div('address', projectMark(ws.project), div('reach-name',
          element('strong', '', clean(ws.name) + ' · ' + clean(ep.service)), text('Only on the host for now', 'muted')), controls)))));
    }
    if (state.capabilities.tailnet) {
      body.append(settingsGroup('How apps are shared',
        setting('Share apps on Tailscale when they start', 'Otherwise each app starts private and you share it yourself.', shareOnStart()),
        state.health.tailnet_zone
          ? setting('Your domain', 'Every app gets a name under it. No approval in Tailscale is needed.', code('*.' + clean(state.health.tailnet_zone)))
          : setting('Your domain', 'Without one, a Tailscale administrator approves each app. With one, no app needs that. Set it during installation.', text('None', 'muted'))));
    }
    if (state.capabilities.tailnet || state.capabilities.lan) {
      body.append(element('section', 'settings-group', element('h2', '', 'How sharing works'), element('ol', 'how',
        element('li', '', element('strong', '', 'Share a service'), note('It gets one private link. Everything else stays closed.')),
        element('li', '', element('strong', '', 'Open the link on the other device'), note('That browser shows a code and waits for you.')),
        element('li', '', element('strong', '', 'Approve it here'), note('Check that both codes match. Each browser is approved once per share.')))));
    }
    return body;
  }

  function inboxHost() {
    const site = state.health.review_inbox;
    const host = site?.host;
    return state.capabilities.review_inbox && site?.read_only === true &&
        typeof host === 'string' && host.length <= 253 &&
        /^(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z][a-z0-9-]*$/.test(host) &&
        !/(^|\.)(localhost|local|ts\.net)$/.test(host) && host !== location.hostname ? host : null;
  }

  function pulls() {
    const host = inboxHost();
    const inbox = section('Review inbox');
    const open = element('a', 'url', text('Open ' + host), icon('open'));
    open.href = 'https://' + host + '/';
    open.target = '_blank';
    open.rel = 'noopener noreferrer';
    inbox.append(badge('read_only'), note('Sign in with GitHub on the review site to see incoming changes and open the diff.'), open);
    const sandbox = section('Review sandbox');
    if (state.capabilities.review_guests === true) {
      sandbox.append(note('Check the VM slot, review the exact commit and manage your preview on the review site. Closing the app tab leaves the VM running.'),
        open.cloneNode(true));
    } else {
      sandbox.append(badge('disabled'), note('VM previews are disabled. Only the review site can launch, reopen or stop an approved preview.'));
    }
    const page = div('sections', div('cards', inbox, sandbox));
    // A folder name is only a search hint. It never identifies a GitHub review.
    const named = state.workspaces.filter(ws => /^pr-[1-9][0-9]*$/.test(ws.name));
    if (named.length) {
      const local = section('Local PR checkouts', note('Matched by checkout name only. Open a checkout to verify its current revision.'));
      for (const ws of named) {
        local.append(div('actions', button(clean(ws.project + ' / ' + ws.name), () => showCheckout(ws.workspace),
          { glyph: 'branch', key: 'pr-' + ws.workspace }), workspaceBadge(ws), code(clean(ws.path))));
      }
      page.prepend(local);
    }
    return page;
  }

  function pullCheckout(sources) {
    openDialog('Prepare PR checkout');
    let source;
    const inspection = div('inspection');
    inspection.setAttribute('aria-live', 'polite');
    const picker = sourcePicker(sources, ws => {
      source = ws;
      inspection.replaceChildren();
    });
    const check = button('Read local commit', async () => {
      const selected = source;
      check.disabled = true;
      try {
        const info = await inspect(selected, 'inspect-checkout');
        if (source === selected) inspection.replaceChildren(fields({
          [selected.vcs === 'jj' ? 'Recorded commit' : 'Local HEAD']: info.commit ? code(clean(info.commit)) : 'No commits'
        }));
      } catch (error) {
        if (source === selected) inspection.replaceChildren(note(error.message));
      } finally {
        check.disabled = false;
      }
    }, { glyph: 'branch' });
    const number = control('number');
    const commit = control('commit');
    const next = button('Continue', () => {
      nameWorktree(source, { number: number.value, commit: commit.value.toLowerCase() });
    }, { variant: 'primary' });
    function validate() {
      next.disabled = !/^[1-9][0-9]{0,14}$/.test(number.value) || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(commit.value);
    }
    for (const field of [number, commit]) field.addEventListener('input', validate);
    validate();
    panel.append(picker, check, inspection,
      div('source-picker', element('label', '', 'PR number', number), element('label', '', 'Your PR head commit', commit)),
      note('Use a checkout already at your trusted commit. The number suggests a folder name. Parcela does not verify the PR on GitHub. Use the review inbox for unfamiliar code.'));
    footer.append(next);
    number.focus();
  }

  function remedy(ws) {
    if (ws.reason?.startsWith('previous_stop_pending')) return ws.next;
    if (ws.state === 'uncertain') {
      const inspect = 'Process ownership is uncertain. Inspect the run supervisor and logs on the host before retrying.';
      return ws.active && ws.run && (state.capabilities.lan || state.capabilities.tailnet)
        ? inspect + ' To withdraw any sharing, run parcela -w ' + ws.workspace + ' unshare --if-run ' + ws.run + ' on the host.'
        : inspect;
    }
    if (retirementPending(ws) && ws.teardown) {
      return 'Teardown ' + clean(ws.teardown) + '. Inspect the log and external data before finishing retirement. This checkout cannot start again under this registration.';
    }
    if (retirementPending(ws)) return 'Retirement was interrupted. The edge may already have retired the URLs. Finish retirement before registering this checkout again.';
    if (preparationPending(ws)) return 'Waiting for the run supervisor to start. Check the HTTPS edge in Settings. Your user service checks the reservation again when it reconnects.';
    if (ws.reason?.startsWith('status_details_omitted')) return 'This report is too large to display. Inspect the workspace logs for service details.';
    if (ws.release_pending) return 'The run supervisor finished, but this run still reserves a slot. Check logs before finishing the stop.';
    if (ws.reason === 'owner_unavailable') return 'The run supervisor is unreachable. Check your user service and inspect the logs before retrying.';
    if (ws.checkout_state === 'unavailable') return 'The host cannot read this checkout. Check permissions and try again.';
    if (['missing', 'replaced'].includes(ws.checkout_state)) {
      const problem = ws.checkout_state === 'missing' ? 'The checkout is missing.' : 'This path no longer matches the registered checkout.';
      const next = canRetire(ws)
        ? 'If you moved it, reconnect the original checkout on the host with parcela -w ' + ws.workspace + ' reconnect PATH. Otherwise, review retirement.'
        : 'Check the run and stop it before reconnecting the original checkout.';
      return problem + ' ' + next;
    }
    if (ws.reason?.startsWith('setup_uncertain')) return 'Setup was interrupted. Inspect the data and setup commands before deciding how to continue.';
    const service = failedService(ws);
    if (service) return `Check the ${service.name} logs before restarting.`;
    if (ws.reason === 'service_restarting') return 'A service is restarting. Check its logs if it does not return.';
    if (ws.state === 'unavailable') return 'At least one route is unavailable. Inspect its publication status and the service logs.';
    return 'Inspect the service logs and review commands before restarting.';
  }

  function renewal() {
    const { last_renewal_ms, observed_ms } = state.health;
    if (!last_renewal_ms || observed_ms < last_renewal_ms) return 'Not reported';
    const s = Math.floor((observed_ms - last_renewal_ms) / 1000);
    if (s < 1) return 'Just now';
    if (s < 60) return noun(s, 'second') + ' ago';
    if (s < 3600) return noun(Math.floor(s / 60), 'minute') + ' ago';
    return noun(Math.floor(s / 3600), 'hour') + ' ago';
  }

  // One setting: what it does on the left, its control on the right.
  function setting(title, description, control) {
    return div('setting', div('stack', element('strong', '', title), description && text(description, 'muted')), control);
  }

  function settingsGroup(title, ...rows) {
    return element('section', 'settings-group', element('h2', '', title), div('rows', ...rows.filter(Boolean)));
  }

  // Standing consent covers every project, so turning it on needs a review.
  // Turning it off takes effect at once and leaves current shares alone.
  function shareOnStart() {
    const on = state.preferences.share_on_start;
    const change = () => save('/preferences', { ...state.preferences, share_on_start: !on },
      on ? 'Apps now start private' : 'Apps are shared when they start');
    const toggle = button('', () => {
      if (on) return change();
      openDialog('Share every app on Tailscale?');
      panel.append(note('Each web service you run gets its Tailscale link when it starts, including the ones running now.'),
        note('A new browser still has to ask, and you approve it here. If you end a share, it stays ended until the next start.'));
      footer.append(button('Share when apps start', change, { variant: 'primary' }));
    }, { variant: 'ghost', key: 'share-on-start' });
    toggle.classList.add('switch');
    toggle.setAttribute('role', 'switch');
    toggle.setAttribute('aria-checked', String(on));
    toggle.setAttribute('aria-label', 'Share apps on Tailscale when they start');
    return toggle;
  }

  function settings() {
    const { account, health } = state;
    const renewalTime = text(renewal());
    renewalTime.id = 'renewal';
    const trust = health.trusted === true ? 'Trusted' : health.trusted === false ? 'Not trusted' : 'Unknown';
    const expiry = time => time ? new Date(time * 1000).toLocaleString() : 'Unknown';
    const quota = (key, limit) => text(`${health.usage?.[key] ?? 'Unknown'} / ${limit}`, 'figure');
    const personal = health.account_settings;
    const certificate = health.dashboard_certificate;
    const issuer = health.issuer === 'reachable' ? 'connected' : health.issuer;
    const issuerNote = {
      unavailable: 'Ask the administrator to check the issuer. Existing certificates may work until they expire.',
      certificate_invalid: 'Ask the administrator to check the system clock and issuer certificate.',
      unknown: 'Run parcela doctor in a terminal to check the edge and issuer.'
    }[issuer];
    const defaults = [];
    if (personal && personal.status !== 'default') {
      const full = personal.personal_limit != null && personal.reserved_runs >= personal.personal_limit;
      const broken = { invalid: 'Fix the account file before starting new runs.', unavailable: 'Cannot read account settings.' }[personal.status];
      if (broken) defaults.push(setting('Account file', broken, code(clean(personal.path))));
      else {
        if (personal.personal_limit != null) {
          defaults.push(setting('Personal run slots', full ? 'All personal slots are reserved. Check pending, active and closing runs.' : 'Your own limit, from ' + clean(personal.path) + '.',
            text(`${personal.reserved_runs ?? 'Unknown'} / ${personal.personal_limit}`, 'figure')));
        }
        defaults.push(setting('New checkout data', 'Checkouts you already have keep their data where it is.', text(dataLocation(personal.data_location))));
      }
    }
    const technical = more('technical', 'Technical details');
    technical.append(fields({
      'User ID': account.uid,
      'User service PID': code(health.agent_pid),
      'User service version': health.version,
      'Edge version': health.edge_version,
      'Issuer version': health.issuer_version,
      Protocol: health.protocol,
      'Policy revision': health.revision,
      'Last renewal': renewalTime,
      'Backend ports': health.backend ? `${health.backend.first}–${health.backend.last}` : null,
      'App streams': `${health.usage?.streams ?? 'Unknown'} / ${health.streams}`,
      'Dashboard streams': `${health.usage?.control_streams ?? 'Unknown'} / ${health.control_streams}`,
      'Dashboard certificate expires': expiry(certificate?.expires_at),
      'Issuer expires': expiry(health.issuer_expires_at),
      'Root CA expires': expiry(health.expires_at),
      'Root SHA-256': health.trust_fingerprint ? code(health.trust_fingerprint) : null
    }), note('Compare the root fingerprint with parcela doctor in your terminal.'));
    const remote = health.remote_dashboard;
    return div('sections',
      settingsGroup('Browsers',
        setting('This browser', privateDevice ? 'Signing out pauses automatic sign-in here.' : 'To sign in again, run parcela ui on this computer.',
          button('Sign out', signOut, { glyph: 'logout' })),
        ...(remote ? privateDashboard(remote) : [])),
      settingsGroup('Usage',
        setting('Active runs', health.usage?.runs >= health.max_runs ? 'Stop a run before starting another.' : 'Checkouts running at the same time.', quota('runs', health.max_runs)),
        setting('Reserved names', health.usage ? 'Every address a checkout has had, including stopped ones.' : 'Usage is unavailable. Run parcela doctor to check the edge and its registry.', quota('names', health.max_names)),
        ...defaults),
      settingsGroup('This machine',
        setting('HTTPS edge', 'Answers on localhost, port ' + health.port + '. The administrator chooses the port during installation.', badge(health.edge)),
        setting('Certificate issuer', issuerNote || 'Signs the local certificates.', badge(issuer)),
        setting('Dashboard certificate', 'Renews by itself.', badge(certificate?.state)),
        setting('System trust', 'Browsers may use their own list of trusted certificates.', text(trust)),
        ...(health.warnings || []).map(note), technical));
  }


  function openDialog(title, wide = false) {
    modal += 1;
    syncLogs = null;
    $('#dialog-title').textContent = title;
    $('#failure').hidden = true;
    dialog.classList.toggle('wide', wide);
    panel.replaceChildren();
    footer.replaceChildren(button('Cancel', closeDialog, { variant: 'ghost' }));
    if (!dialog.open) {
      openerKey = document.activeElement?.dataset.key;
      dialog.showModal();
    }
    $('#close').focus();
    panel.scrollTop = 0;
    return modal;
  }

  function closeDialog() {
    if (saving) return;
    modal += 1;
    syncLogs = null;
    dialog.close();
    // A refresh can replace or remove the original trigger during review.
    // Focus can also stay inside the closed dialog until the next frame.
    const focused = document.activeElement;
    if (focused === document.body || dialog.contains(focused)) focusItem(openerKey);
    panel.replaceChildren();
    footer.replaceChildren();
  }

  function fail(error) {
    if (!dialog.open) return;
    $('#failure').textContent = error.message;
    $('#failure').hidden = false;
  }

  // Fence reads started before a write, including those still in flight when
  // the request completes. The server checks the observed run or plan again.
  async function save(path, body, success, afterSave) {
    if (saving || !state) return;
    saving = true;
    if (path === '/logout' && privateDevice) pauseFailed = !pauseAutomaticSignIn();
    revision++;
    const confirmation = dialog.open;
    const submit = dialog.querySelector('button:focus');
    const buttons = confirmation ? dialog.querySelectorAll('button, input') : document.querySelectorAll('.switch');
    for (const node of buttons) node.disabled = true;
    if (confirmation) {
      $('#failure').hidden = true;
      dialog.setAttribute('aria-busy', 'true');
      submit?.setAttribute('aria-busy', 'true');
    }
    let done = false;
    let result;
    try {
      result = await api(path, body);
      done = true;
      // The user service has advanced this workspace's revision. Keep the dialog
      // busy through the state read so the next action uses the new revision.
      if (path !== '/logout') await refresh('saved');
    } catch (error) {
      if (!session.signal.aborted) {
        if (confirmation) {
          // The result may already have committed. Require a fresh review
          // even when a timeout leaves the outcome unknown.
          const cancel = button('Cancel', closeDialog, { variant: 'ghost' });
          footer.replaceChildren(cancel);
          fail(error);
          cancel.focus({ preventScroll: true });
        } else notify(error.message);
      }
    } finally {
      saving = false;
      $('#confirm-sign-out')?.removeAttribute('disabled');
      for (const node of buttons) node.disabled = false;
      dialog.removeAttribute('aria-busy');
      submit?.removeAttribute('aria-busy');
    }
    if (session.signal.aborted) return;
    if (done && path === '/logout') return signIn('Signed out.');
    if (done) {
      if (confirmation) closeDialog();
      notify(success);
      document.querySelectorAll('.visitors').forEach(updateVisitors);
    } else {
      await refresh();
    }
    if (done) {
      if (path.endsWith('/worktree')) showCheckout(result?.workspace);
      afterSave?.(result);
    }
  }

  function showShare(ws, params, result) {
    const grant = result?.shares?.find(share => share.run === params.run &&
      share.service === params.service && share.audience === params.audience);
    const current = state?.workspaces.find(item => item.workspace === ws.workspace && item.run === params.run);
    if (grant && current && currentGrants(current).some(share => share.id === grant.id)) {
      openCheckout(current);
    }
  }

  function showCheckout(id) {
    const target = state?.workspaces.find(ws => ws.workspace === id);
    if (target) openCheckout(target);
  }

  function pauseAutomaticSignIn() {
    // Removal works at quota and notifies the other tabs before logout.
    try {
      localStorage.removeItem(autoOpen);
      if (localStorage.getItem(autoOpen) !== '1') return true;
    } catch { /* Site storage may have become read-only. */ }
    // This host-only flag can only prevent automatic sign-in.
    try {
      document.cookie = pauseCookie + '; Path=/; Secure; SameSite=Strict; Max-Age=34560000';
      return document.cookie.split('; ').includes(pauseCookie);
    } catch {
      return false;
    }
  }

  function signOut() {
    openDialog('Sign out of Parcela?');
    panel.append(note('Your applications will keep running after you sign out.'));
    const confirm = button('Sign out', () => save('/logout', {}), { variant: 'primary' });
    confirm.id = 'confirm-sign-out';
    confirm.disabled = saving;
    footer.append(confirm);
  }

  // Only enable the confirmation after the user service binds this tab's
  // review to the exact operation, run, arguments and workspace revision.
  async function prepare(ws, action, params, label, success, options, expectedCommit) {
    const view = modal;
    const pending = button(label, null, options);
    pending.disabled = true;
    pending.setAttribute('aria-busy', 'true');
    footer.append(pending);
    try {
      const review = await api(workspacePath(ws, 'prepare'), {
        revision: ws.revision, command: { action, params }
      });
      if (view !== modal || !state) return;
      if (action === 'worktree') {
        const plan = review.worktree;
        if (!plan?.path || !plan.root || !plan.name || plan.vcs !== ws.vcs || !dataLocation(plan.data_location) ||
            plan.create !== Boolean(params.create) || (plan.create && (!plan.commit || plan.name !== params.create))) {
          throw new Error('Refresh and review the worktree again.');
        }
        if (expectedCommit && plan.commit !== expectedCommit) {
          throw new Error('The source revision does not match your PR commit. Check the source checkout and commit ID.');
        }
        panel.append(fields({
          Folder: code(clean(plan.root)), ...(plan.path !== plan.root ? { Project: code(clean(plan.path)) } : {}),
          'Environment name': clean(plan.name),
          ...(plan.jj_workspace ? { 'jj workspace': code(clean(plan.jj_workspace)) } : {}),
          ...(plan.branch ? { Branch: code(clean(plan.branch)) } : {}),
          [plan.vcs === 'jj' ? 'Recorded commit' : 'Commit']: plan.commit ? code(clean(plan.commit)) : 'No commits',
          'Data location': dataLocation(plan.data_location)
        }));
      } else if (action === 'delete_worktree') {
        removalDetails(ws, review.removal);
      } else if (action === 'share') {
        if (!review.sharing || review.sharing.service !== params.service || review.sharing.audience !== params.audience) throw new Error('The selected service changed.');
        panel.append(fields({ Audience: audience(review.sharing), Address: code(clean(review.sharing.url)),
          Duration: review.sharing.duration === null && params.audience === 'tailnet'
            ? 'Until stopped' : String(review.sharing.duration / 60) + ' minutes' }));
      } else if (action === 'unshare' || action === 'visitor') {
        const share = action === 'visitor' ? review.sharing?.share : review.sharing;
        if (!share || share.id !== params.share || share.run !== params.run) throw new Error('This share has changed.');
        panel.append(grantFields(share));
        if (action === 'visitor') {
          const visitor = review.sharing.visitor;
          if (visitor?.id !== params.visitor || review.sharing.decision !== params.decision) throw new Error('The request changed.');
          panel.append(requestDetails(visitor));
        }
      }
      if (action === 'restore') {
        if (!review.source?.workspace || !review.source.path || !review.source.seal) {
          throw new Error('Cannot verify the source of this snapshot.');
        }
        panel.append(element('h3', '', 'Snapshot source'), fields({
          Checkout: code(clean(review.source.path)), Workspace: code(review.source.workspace),
          'SHA-256': code(review.source.seal)
        }), note('Verify this is the source you intended. Unrelated projects can use the same name.'));
      }
      for (const item of review.commands) {
        panel.append(element('h3', '', clean(item.name)), element('pre', 'command', clean(item.command)));
      }
      if (action === 'up' && !review.environment) throw new Error('Private inputs could not be verified.');
      if (review.environment?.terminal_path) {
        panel.append(note('The default PATH comes from the last terminal start in this checkout.'));
      } else if (action === 'up' && !review.environment.set.includes('PATH')) {
        panel.append(note('A dashboard start uses the default system PATH.'), terminalStart(ws));
      }
      if (review.environment && (review.environment.set.length || review.environment.unset.length)) {
        const names = list => list.map(clean).join(', ') || 'None';
        panel.append(element('h3', '', 'Private inputs'), fields({
          Set: code(names(review.environment.set)), Unset: code(names(review.environment.unset))
        }), note('These settings override project and service variables for every command. Values stay private.'));
      }
      if (!review.approval) throw new Error('Review the current state and try again.');
      const afterSave = action === 'share' ? result => showShare(ws, params, result) : undefined;
      pending.replaceWith(button(label, () => save(workspacePath(ws, action),
        { approval: review.approval }, success, afterSave), options));
    } catch (error) {
      if (view !== modal || !state) return;
      pending.remove();
      if (action === 'delete_worktree') {
        // Paired requests deliberately do not forward raw host diagnostics.
        // Give the owner a safe way back without reusing this approval.
        panel.querySelector('#deletion').after(note(
          'The folder stays on disk. Check for edits, ignored files and other projects in this folder. ' +
          (ws.vcs === 'jj' ? 'Leave an empty jj working-copy commit. ' : 'Keep a branch or tag for detached commits. ') +
          'Git must be available on the host.'));
        footer.append(button('Keep folder instead', () => review(ws, 'retire')));
      }
      fail(error);
    }
  }

  function confirmAction(ws, title, description, confirm, action, params, success, danger = false, expectedCommit) {
    openDialog(title);
    panel.append(fields({
      Environment: clean(ws.name), Checkout: code(clean(ws.path)),
      ...(params.run ? { 'Run ID': code(params.run) } : {}),
      ...(params.service ? { Service: code(params.service) } : {}),
      ...(params.name ? { Snapshot: code(params.name) } : {}),
      ...(params.generation ? { Generation: params.generation } : {})
    }), note(description));
    prepare(ws, action, params, confirm, success, { variant: danger ? 'destructive' : 'primary' }, expectedCommit);
  }

  function stop(ws) {
    if (ws.teardown && !ws.release_pending) {
      return confirmAction(ws, 'Cancel teardown?',
        'Stop the final hook. This cannot undo changes it has already made. Check the log and external data before retirement. You cannot run this hook again from Parcela.',
        'Cancel teardown', 'down', { run: ws.run }, 'Cancellation requested', true);
    }
    if (ws.cleanup_failed) {
      return confirmAction(ws, 'Retry unfinished cleanup?',
        'A stop command failed. Review the logs and any outside effects before retrying. Completed stop commands will be skipped.',
        'Retry cleanup', 'down', { run: ws.run }, 'Cleanup requested', true);
    }
    confirmAction(ws, ws.release_pending ? 'Finish stopping?' : 'Stop environment?',
      'Stop every service and end sharing for this run. Keep the folder, data and local URLs for the next start.',
      ws.release_pending ? 'Finish stop' : 'Stop environment', 'down', { run: ws.run }, 'Stop requested', true);
  }

  function restart(ws, service) {
    confirmAction(ws, 'Restart service?', 'This service will be unavailable briefly.',
      'Restart service', 'restart', { run: ws.run, service: service.name }, 'Restart requested');
  }

  function size(bytes) {
    const units = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];
    let i = 0;
    while (bytes >= 1024 && i < units.length - 1) { bytes /= 1024; i++; }
    return `${bytes.toLocaleString(undefined, { maximumFractionDigits: 1 })} ${units[i]}`;
  }

  function policy(declared) {
    return fields({
      Files: declared.files.map(clean).join(', ') || 'None',
      SQLite: declared.sqlite.map(clean).join(', ') || 'None'
    });
  }

  function snapshot(ws, plan, restore) {
    const { digest, declared } = plan;
    const title = restore ? 'Restore snapshot' : 'Save snapshot';
    openDialog(title);
    const input = control('input');
    input.placeholder = 'Snapshot name';
    input.setAttribute('aria-label', 'Snapshot name');
    const submit = button('Review', () => {
      const name = input.value.trim();
      if (!name) return;
      confirmAction(ws, title + '?', restore ?
        'Initialize this fresh checkout with a snapshot belonging to your account and this project.' :
        'Save the declared files and SQLite databases for this checkout.',
        title, restore ? 'restore' : 'snapshot', { digest, name }, restore ? 'Snapshot restored' : 'Snapshot saved');
      panel.append(dataDirectory(plan));
    }, { variant: 'primary' });
    panel.append(element('h3', '', 'Current snapshot policy'), policy(declared));
    const options = restore ? plan.data.restore_options || [] : [];
    const picker = element('select');
    const source = div('inspection');
    if (options.length) {
      picker.setAttribute('aria-label', 'Saved snapshots');
      picker.append(new Option('Choose a saved snapshot', ''));
      for (const item of options) picker.append(new Option(clean(item.name) + ' · ' + clean(item.path), item.name));
      picker.addEventListener('change', () => {
        input.value = picker.value;
        update();
      });
      panel.append(note('Choose a snapshot from this project or type an unlisted name.'), picker);
    } else {
      panel.append(note(restore ? 'Enter the exact name of a saved snapshot from this project.' : 'Choose a unique name for this snapshot.'));
    }
    function update() {
      const name = input.value.trim();
      submit.disabled = !name;
      if (!options.length) return;
      const match = options.find(item => item.name === name);
      picker.value = match?.name || '';
      source.replaceChildren();
      if (match) source.append(fields({ Checkout: code(clean(match.path)), Workspace: code(match.workspace) }));
    }
    input.addEventListener('input', update);
    update();
    panel.append(input, source);
    footer.append(submit);
    (options.length ? picker : input).focus();
  }

  function dataDirectory(plan) {
    return fields({ 'Data directory': code(clean(plan.data.directory)) });
  }

  function teardownReview(ws, plan, into, inspect) {
    const { teardown, resource } = plan.data;
    if (!teardown) return;
    into.append(element('h3', '', 'Optional final teardown'),
      element('pre', 'command', clean(teardown.command)),
      note('Stopping and retiring skip this hook. It runs only after a separate confirmation.'));
    if (!inspect) {
      into.append(note('To review teardown, open Commands & data on the stopped checkout.'));
    } else if (privateDevice) {
      into.append(note('Teardown requires the local dashboard on the host.'));
    } else if (!canStart(ws) || !teardown.review || !resource) {
      into.append(note('Teardown needs a stopped checkout, a matching data record, no unfinished setup and no Compose dependencies.'));
    } else {
      into.append(button('Review teardown', () => {
        confirmAction(ws, 'Run the final teardown hook?',
          'This command runs as ' + state.account.login + ' and can permanently delete data, including external databases. Back up what you need first. Once the final run starts, this registration cannot start again. Check the result and retire the registration separately.',
          'Run teardown', 'teardown', { digest: plan.digest, review: teardown.review }, 'Teardown requested', true);
        panel.append(dataDirectory(plan), fields({ 'Resource ID': code(resource.id) }),
          note('No services, ports or URLs are allocated. The hook cannot be retried from Parcela.'));
      }, { variant: 'danger' }));
    }
  }

  function dataReview(ws, plan, into) {
    const { resource, retained, usage } = plan.data;
    const pending = resource?.setup.status === 'pending';
    const review = plan.data.retention_review;
    const digest = plan.digest;
    const writable = canStart(ws);
    into.append(element('h3', '', 'Current snapshot policy'), policy(plan.declared), element('h3', '', 'Workspace data'));
    if (resource) {
      into.append(fields({
        Directory: code(clean(resource.data)),
        'Resource ID': code(resource.id),
        Usage: usage ? size(usage.bytes) : 'Unknown',
        Setup: label(resource.setup.status),
        'Recorded files': resource.declared.files.map(clean).join(', ') || 'None',
        'Recorded SQLite': resource.declared.sqlite.map(clean).join(', ') || 'None',
        Snapshots: Object.keys(resource.snapshots).map(clean).join(', ') || 'None',
        'Restored from': resource.restored_from || '—'
      }));
    } else {
      into.append(dataDirectory(plan));
      if (!review) into.append(note('The first start will create a new data directory for this checkout.'));
    }
    if (retained.length) {
      into.append(element('h3', '', 'Retained resources'));
      for (const item of retained) {
        if (item.external) into.append(note('Unmanaged data may belong to this checkout. Check the original storage and backups before continuing.'));
        into.append(fields({ [item.external ? 'Notice' : 'ID']: code(item.id),
          Project: code(clean(item.project)), Source: code(clean(item.source)), Data: code(clean(item.data)) }));
      }
    }
    if (!writable) {
      into.append(note('Data changes require a stopped environment with known ownership.'));
    } else if (pending) {
      const generation = resource.setup.generation;
      const resolve = decision => confirmAction(ws, 'Resolve interrupted setup?',
        decision === 'retry' ? 'Allow setup to run again on the next start. Any completed steps may run twice.' :
          'Confirm you inspected this data and setup completed successfully. Skip setup on the next start.',
        decision === 'retry' ? 'Allow retry' : 'Mark completed', 'setup', { digest, generation, decision }, 'Setup decision saved');
      into.append(div('warning', icon('issues'), 'Setup was interrupted. Inspect this generation’s logs and data before choosing a recovery action.'),
        div('actions', button('Allow retry', () => resolve('retry')), button('Mark completed', () => resolve('completed'))));
    } else if (review) {
      const action = resource ? 'Keep workspace data' : 'Use empty data';
      const detail = resource
        ? 'Keep the current workspace directory and its contents. Setup can run on the next start.'
        : 'Reserve new, empty data for this checkout. Setup can run on the next start.';
      into.append(note('Check the listed resources and any setup commands that use external data.'),
        button(action, () => {
          confirmAction(ws, action + '?', detail, action, 'fresh', { digest, review },
            resource ? 'Retained resources reviewed' : 'Empty data reserved');
          panel.append(dataDirectory(plan));
        }));
    } else {
      into.append(button(resource ? 'Save snapshot' : 'Restore snapshot', () => snapshot(ws, plan, !resource)));
    }
    return writable && !pending && !review;
  }

  const literal = value => typeof value === 'string' ? value : JSON.stringify(value);

  function commandRole(item, plan) {
    if (item.role === 'http') return item.name === plan.default_service ? 'HTTP (default)' : 'HTTP';
    if (item.role === 'worker') return 'Worker';
    if (item.role === 'compose') return 'Compose';
    if (item.name === 'prestart') return 'Every start';
    if (item.name === 'setup') {
      const status = plan.data.resource?.setup.status;
      if (status === 'complete') return 'Already complete, skipped on start';
      if (status === 'pending') return 'Interrupted, review required';
      return 'Runs once for fresh data';
    }
    throw new Error('Unknown command in this plan.');
  }

  function commands(plan, into) {
    const names = list => code(list.map(clean).join(', ') || 'None declared');
    into.append(fields({
      'Readiness timeout': noun(plan.readiness_timeout_seconds, 'second') + ' excluding hook time',
      'Named ports': names(plan.ports),
      'Project variables': names(plan.environment_names),
      'Referenced variables': names(plan.environment_references || [])
    }));
    for (const [title, commands] of [['Services', plan.services], ['Hooks', plan.hooks]]) {
      into.append(element('h3', '', title));
      if (!commands.length) into.append(note('None declared'));
      for (const item of commands) {
        const entry = div('plan', element('strong', '', clean(item.name) + ' · ' + commandRole(item, plan)),
          item.role === 'compose' ? element('p', 'muted', 'Private services · ', names(item.compose_services))
            : element('pre', 'command', clean(literal(item.command))));
        if (item.working_dir) entry.append(note('Working directory · ' + clean(item.working_dir)));
        if (item.depends_on?.length) entry.append(note('Requires · ' + item.depends_on.map(clean).join(', ')));
        if (item.environment_names?.length) entry.append(element('p', 'muted', 'Service variables · ', names(item.environment_names)));
        if (item.role === 'http') {
          entry.append(element('p', 'muted', 'Ready when ', code('GET ' + clean(item.readiness_path)), ' returns 2xx'));
        } else if (item.role === 'worker') {
          if (item.healthcheck) entry.append(note('Ready when this command exits with status 0'), element('pre', 'command', clean(item.healthcheck)));
          else entry.append(note('Ready when the process starts'));
        }
        if (item.stop) entry.append(note('Stop'), element('pre', 'command', clean(literal(item.stop))));
        into.append(entry);
      }
    }
  }

  async function inspect(ws, action) {
    const info = await api(workspacePath(ws, action), { revision: ws.revision });
    if (info.workspace !== ws.workspace || info.revision !== ws.revision || info.vcs !== ws.vcs) {
      throw new Error('Checkout changed. Close this view and refresh.');
    }
    return info;
  }

  // Only a click asks the host to inspect a verified checkout. Inventory
  // refreshes never invoke a VCS or carry branch names into another dialog.
  function checkoutInspection(ws, start) {
    const results = div('inspection');
    results.setAttribute('aria-live', 'polite');
    const check = button(start ? 'Refresh status' : 'Inspect checkout', load, { variant: 'ghost', glyph: 'branch' });
    panel.append(results, check);

    async function load() {
      check.disabled = true;
      results.replaceChildren(note('Checking the registered checkout…'));
      try {
        const info = await inspect(ws, 'inspect-checkout');
        if (!results.isConnected) return;
        const commit = info.commit ? code(clean(info.commit)) : 'Unavailable';
        if (ws.vcs === 'jj') {
          results.replaceChildren(fields({ Workspace: code(clean(info.jj_workspace)), 'Recorded commit': commit }),
            note('This shows the last recorded revision. Local edits were not read or snapshotted.'));
        } else {
          const { changes } = info;
          const checked = changes?.state === 'checked';
          results.replaceChildren(fields({
            Branch: info.branch ? code(clean(info.branch)) : 'Detached HEAD',
            Commit: commit,
            'Local changes': checked ? changes.changed + ' tracked, ' + changes.untracked + ' untracked' : 'Unknown',
            'Commits ahead': checked && changes.ahead != null ? String(changes.ahead) : 'Unknown'
          }), note(checked ? 'Counts cover the entire worktree and exclude ignored files and submodules.' : 'Change counts are unavailable.'),
          ...(changes?.reason ? [note(clean(changes.reason))] : []));
        }
      } catch (error) {
        results.replaceChildren(note(error.message || 'Checkout status unavailable.'));
      } finally {
        check.disabled = false;
      }
    }
    if (start) load();
  }

  function canRegisterSibling(ws) {
    return ws.account === state.account.alias && ['git', 'jj'].includes(ws.vcs) &&
      ws.checkout_state === 'verified' && !retirementPending(ws) && ws.state !== 'uncertain';
  }

  function sourcePicker(sources, choose, within = project) {
    const preferred = sources.find(ws => ws.workspace === checkout) || sources.find(ws => ws.project === within);
    const select = element('select');
    const folder = code('');
    const labels = sources.map(ws => {
      const name = ws.name === ws.project ? ws.name : ws.project + ' / ' + ws.name;
      return clean(name) + (ws.vcs === 'git' ? ' · Git' : ' · jj');
    });
    const showPaths = new Set(labels).size !== labels.length;
    for (const [index, ws] of sources.entries()) {
      const option = element('option', '', labels[index] + (showPaths ? ' · ' + clean(ws.path) : ''));
      option.value = ws.workspace;
      option.selected = ws === preferred;
      select.append(option);
    }
    function update() {
      const ws = sources[select.selectedIndex];
      folder.textContent = clean(ws.path);
      choose(ws);
    }
    select.addEventListener('change', update);
    update();
    const label = element('strong', '', 'Source checkout');
    return div('source-picker', sources.length > 1 ? element('label', '', label, select) : label, folder);
  }

  function nameWorktree(ws, pull) {
    const jj = ws.vcs === 'jj';
    const name = 'Checkout name';
    openDialog('New checkout');
    const source = fields({ 'Source checkout': code(clean(ws.path)) });
    const input = control('input');
    if (pull) input.value = 'pr-' + pull.number;
    input.placeholder = 'signup';
    input.maxLength = 63;
    input.setAttribute('aria-label', name);
    const submit = button('Review checkout', () => {
      const create = input.value.trim();
      if (!create) return;
      const effect = jj ? 'jj uses the recorded revision. Unrecorded edits stay in the original folder.'
        : 'Git checks out the selected commit with a detached HEAD. Uncommitted changes stay in the original folder.';
      confirmAction(ws, 'Create checkout?',
        effect + ' The new environment starts stopped. Review its commands before running it.',
        'Create checkout', 'worktree', { create }, 'Checkout created', false, pull?.commit);
    }, { variant: 'primary' });
    submit.disabled = !pull;
    input.addEventListener('input', () => {
      submit.disabled = !/^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(input.value.trim());
    });
    input.addEventListener('keydown', event => {
      if (event.key !== 'Enter' || composing(event)) return;
      event.preventDefault();
      submit.click();
    });
    if (pull) source.append(element('dt', '', 'PR #' + pull.number), element('dd', '', code(pull.commit)));
    panel.append(source,
      note(jj ? 'Include parcela.yaml in the recorded revision. Parcela creates a sibling folder.'
        : 'Commit parcela.yaml first. Parcela uses the local Git commit and creates a sibling folder.'),
      element('h3', '', name), input, note('Use lowercase letters, numbers and internal hyphens.'));
    footer.append(submit);
    input.focus();
  }

  function browseWorktrees(ws) {
    const git = ws.vcs === 'git';
    const current = openDialog('Checkouts', true);
    const refresh = button('Refresh list', load, { variant: 'ghost', glyph: 'refresh', only: true });
    footer.replaceChildren(refresh, button('Done', closeDialog, { variant: 'ghost' }));
    if (canRegisterSibling(ws)) footer.append(button('New checkout', () => nameWorktree(ws), { variant: 'primary', glyph: 'plus' }));
    load();

    async function load() {
      refresh.disabled = true;
      $('#failure').hidden = true;
      panel.replaceChildren(note('Reading checkouts on the host…'));
      try {
        const { worktrees, warning } = await inspect(ws, 'inspect-worktrees');
        if (current !== modal) return;
        const search = searchField(git ? 'Find a branch, commit, path or ID' : 'Find a workspace, commit, path or ID');

        const count = text('', 'muted');
        count.setAttribute('aria-live', 'polite');
        const list = div('worktrees');
        function showMatches() {
          const term = search.value.trim().toLowerCase();
          const rows = worktrees.filter(row => [row.path, row.name, row.workspace, row.run, row.state, row.project,
            row.jj_workspace, row.jj_commit, row.git?.branch, row.git?.head].some(value => value?.toLowerCase().includes(term)));
          count.textContent = noun(rows.length, 'path');
          list.replaceChildren(...rows.map(row => worktree(ws, row)));
          if (!rows.length) list.append(note('No matching checkouts.'));
        }
        search.addEventListener('input', showMatches);
        showMatches();
        panel.replaceChildren(note('Active includes runs starting or stopping. Local edits are not checked.'));
        if (privateDevice) panel.append(note('Paths and terminal commands refer to the host.'));
        if (warning) panel.append(div('warning', icon('issues'), div('', clean(warning),
          element('p', '', code('parcela -w ' + ws.workspace + ' status --worktrees')))));
        panel.append(div('actions worktree-search', element('label', 'search', icon('search'), search), count), list);
      } catch (error) {
        if (current === modal) panel.replaceChildren(note(error.message || 'Checkout list unavailable.'));
      } finally {
        refresh.disabled = false;
      }
    }
  }

  function worktree(ws, row) {
    const selected = row.workspace === ws.workspace && row.path === ws.path;
    const registered = row.state === 'registered';
    const ref = row.git ? row.git.branch || 'Detached HEAD' : row.jj_workspace;
    const commit = row.git?.head || row.jj_commit;
    const badges = div('actions', selected ? text('Selected', 'count') : null, badge(registered ? 'verified' : row.state),
      row.workspace ? badge(row.active ? 'active' : 'stopped') : null);
    const entry = element('section', 'worktree',
      div('actions', div('actions', element('strong', '', clean(ref || row.name || 'Checkout')),
        ref && row.name && ref !== row.name ? text(clean(row.name), 'muted') : null), badges),
      code(clean(row.path)),
      fields({
        ...(ref ? { [row.git ? 'Commit' : 'Recorded commit']: commit ? code(commit) : 'No commits' } : {}),
        ...(row.registered_path && row.registered_path !== row.path ? { 'Registered path': code(clean(row.registered_path)) } : {}),
        ...(row.workspace ? { 'Workspace ID': code(row.workspace) } : {}),
        ...(row.run ? { 'Run ID': code(row.run) } : {})
      }));
    const target = () => state.workspaces.find(item => item.workspace === row.workspace && item.revision === row.revision &&
      item.path === row.path && item.vcs === ws.vcs && item.checkout_state === 'verified' && !retirementPending(item));
    if (registered && !selected && target()) {
      entry.append(button('View environment', () => {
        if (!target()) return fail(new Error('This environment changed. Refresh the list.'));
        closeDialog();
        showCheckout(row.workspace);
      }, { glyph: 'projects' }));
    } else if (row.state === 'unregistered' && row.selection && canRegisterSibling(ws)) {
      entry.append(button('Register checkout', () => confirmAction(ws, 'Register checkout?',
        'Add this existing checkout to the dashboard. Its files stay in place. The new environment starts stopped, with a separate data directory.',
        'Register checkout', 'worktree', { register: row.selection }, 'Checkout registered'), { glyph: 'plus' }));
    } else if (row.next && !selected && ['registered', 'unregistered', 'unconfigured'].includes(row.state)) {
      entry.append(note(clean(row.next)));
    }
    return entry;
  }

  function canDeleteFolder(ws, plan) {
    return canRetire(ws) && canRegisterSibling(ws) && ws.role === 'preview' &&
      plan.source_state === 'verified' && !plan.names_retired;
  }

  function removalDetails(ws, removal) {
    const { root, commit, branch, jj_workspace } = removal || {};
    const safe = text => typeof text === 'string' && text && !/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u.test(text);
    if (!safe(root) || !root.startsWith('/') || root.slice(1).split('/').some(part => !part || part === '.' || part === '..') ||
        !safe(ws.path) || (ws.path !== root && !ws.path.startsWith(root + '/')) ||
        !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(commit) ||
        (ws.vcs === 'jj' ? !safe(jj_workspace) || branch != null : jj_workspace != null || (branch != null && !safe(branch)))) {
      throw new Error('The folder could not be verified. Close this review and try again.');
    }
    const details = fields({
      'Folder to delete': code(root), ...(ws.path !== root ? { 'Project inside': code(ws.path) } : {}),
      ...(jj_workspace ? { 'jj workspace': code(jj_workspace) } : { Branch: branch ? code(branch) : 'Detached HEAD' }),
      Commit: code(commit)
    });
    details.className = 'removal-path';
    panel.querySelector('#deletion').after(details);
  }

  function retirementReview(ws, plan, deleting) {
    const { source_state, vcs, local_urls, names_retired, last_teardown, resource } = plan;
    if (!Array.isArray(local_urls) || typeof names_retired !== 'boolean') {
      throw new Error('Reserved local URLs are unavailable. Refresh the review before retiring this checkout.');
    }
    const kind = { git: 'Git worktree', jj: 'jj workspace', directory: 'Plain directory' }[vcs];
    const source = { verified: 'Verified', replaced: 'Replaced or redirected', missing: 'Missing' }[source_state];
    const list = items => items.length ? code(items.map(clean).join('\n')) : 'None recorded';
    panel.replaceChildren(
      deleting ? Object.assign(div('warning', icon('issues'),
        'This deletes the entire worktree folder, even if your project uses only a subfolder. You cannot undo this in Parcela.'), { id: 'deletion' })
        : div('warning', icon('issues'), names_retired
          ? 'The local URLs have already been retired. Finish retirement to remove the registration from your dashboard.'
          : 'Removing this checkout ends its local URLs. Registering it again creates new URLs.'),
      deleting ? note('Parcela retires the local URLs, keeps its data and snapshots, and skips teardown. Stop other programs that write to the folder first.')
        : note('Parcela leaves source files, edits, data and snapshots untouched. No hooks run.'),
      fields({
        Environment: clean(ws.name), Project: clean(plan.project), 'Registration ID': code(ws.workspace),
        Source: code(clean(plan.source)), 'Directory identity': source || 'Unknown', 'Registered as': kind || 'Unknown',
        ...(vcs === 'directory' ? {} : {
          'Repository identity': source_state === 'verified' && ws.checkout_state === 'verified' ? 'Verified at last status check' : 'Unknown'
        })
      }));
    if (!deleting && ['git', 'jj'].includes(vcs)) {
      if (source_state === 'verified' && ws.checkout_state === 'verified') checkoutInspection(ws, false);
      else panel.append(note('Local changes are unknown. The checkout could not be verified.'));
    }
    if (retirementPending(ws)) {
      if (!names_retired) panel.append(note('Retirement was interrupted. Review the reservations before finishing.'));
    } else if (source_state !== 'verified') {
      panel.append(note('If you moved the checkout, you can keep its URLs by reconnecting the original directory instead.'),
        code('parcela -w ' + ws.workspace + ' reconnect PATH'));
    }
    const title = element('h3', '', names_retired ? 'Retired local URLs' : 'Reserved local URLs');
    title.id = 'retirement-urls';
    panel.append(title);
    if (local_urls.length) {
      const urls = element('ul');
      urls.setAttribute('aria-labelledby', title.id);
      for (const url of local_urls) urls.append(element('li', '', code(clean(url))));
      panel.append(urls);
    } else {
      panel.append(note('No local URLs were reserved for this registration.'));
    }
    if (ws.teardown) {
      panel.append(fields({ 'Final teardown': label(ws.teardown), Log: code('hooks_teardown'),
        ...(ws.teardown_error ? { Detail: clean(ws.teardown_error) } : {}) }),
        note('Inspect the log and verify any external effects. Retirement will never retry the hook.'));
    }
    if (plan.service_definitions?.length) {
      panel.append(element('h3', '', 'Reserved Tailscale Services'),
        note('After retirement, ask the administrator to verify and remove these definitions from the installation policy and tailnet. Parcela never deletes a Service from the control plane.'));
      for (const service of plan.service_definitions) panel.append(code(clean(service)));
    }
    panel.append(element('h3', '', 'Retained data'),
      fields({ 'Teardown hook': last_teardown == null ? 'Unknown' :
        last_teardown ? 'Declared on the last run. Retirement skips it.' : 'None declared on the last run.' }));
    if (resource) {
      panel.append(fields({
        'Data directory': code(clean(resource.data)), 'Recorded files': list(resource.declared.files),
        'Recorded SQLite': list(resource.declared.sqlite), Snapshots: list(resource.snapshots)
      }));
    } else {
      panel.append(note(plan.inventory_available ? 'No data, snapshots or dependencies recorded for this registration.' :
        'Data, snapshots and dependencies are unknown. Parcela could not verify the inventory.'));
    }
    const compose = resource?.compose;
    if (compose) {
      const { observed } = compose;
      const ids = entries => list(Object.entries(entries).map(([name, id]) => name + ' · ' + id));
      panel.append(element('h3', '', 'Retained Compose dependencies'),
        note('Parcela leaves containers, networks and volumes on the engine. This inventory comes from saved records.'),
        fields({
          Project: code(clean(compose.project)), Engine: label(compose.context), Daemon: code(clean(compose.daemon)),
          Services: list(compose.services),
          ...(observed ? {
            Containers: ids(observed.containers), Networks: ids(observed.networks), Volumes: list(Object.keys(observed.retained_volumes))
          } : {
            'Planned networks': list(compose.networks), 'Planned volumes': list(compose.volumes),
            'Created resources': 'Unknown. No Docker inventory recorded.'
          })
        }));
      if (compose.cleanup_started) panel.append(note('A previous dependency cleanup was started. Check the engine for remaining resources.'));
    } else if (resource) {
      panel.append(note('No Compose dependencies recorded.'));
    }
    if (deleting) return;
    panel.append(refreshRetirement(ws));
    if (canDeleteFolder(ws, plan)) {
      footer.append(button('Review folder deletion', () => review(ws, 'delete_worktree'), { variant: 'danger' }));
    }
  }

  function refreshRetirement(ws) {
    return button('Refresh review', () => review(state.workspaces.find(item => item.workspace === ws.workspace) || ws, 'retire'),
      { glyph: 'refresh' });
  }

  async function readPlan(ws, retire) {
    const plan = await api(workspacePath(ws, retire ? 'retirement' : 'plan'));
    if (plan.workspace !== ws.workspace || plan.revision !== ws.revision || !plan.digest ||
        plan.source !== ws.path || plan.project !== ws.project || (retire && plan.vcs !== ws.vcs)) {
      throw new Error('Checkout identity changed. Close this review and refresh.');
    }
    return plan;
  }

  async function review(ws, action) {
    const deleting = action === 'delete_worktree';
    const retire = deleting || action === 'retire';
    const title = deleting ? 'Delete the linked folder?' : retirementPending(ws) ? 'Finish retirement' : 'Remove checkout?';
    const id = openDialog(retire ? title : 'Review start', true);
    panel.append(note('Reading the current plan…'));
    try {
      const plan = await readPlan(ws, retire);
      if (id !== modal || !state) return;
      const { digest } = plan;
      if (retire) {
        if (deleting && !canDeleteFolder(ws, plan)) throw new Error('This folder can no longer be deleted from Parcela.');
        retirementReview(ws, plan, deleting);
        if (deleting) {
          await prepare(ws, action, { digest }, 'Delete worktree and folder', 'Worktree and folder deleted', { variant: 'destructive' });
        } else {
          await prepare(ws, action, { digest }, retirementPending(ws) ? 'Finish retirement' : 'Remove from Parcela',
            'Checkout removed', { variant: 'destructive' });
        }
        return;
      }
      panel.replaceChildren(fields({
        Environment: clean(ws.name), Project: clean(plan.project), Source: code(clean(plan.source))
      }));
      panel.append(div('warning', icon('issues'), `These commands run as ${state.account.login}. Review the checkout and only start code you trust.`));
      commands(plan, panel);
      if (ws.environment_file) {
        panel.append(element('h3', '', 'Private environment'), code(clean(ws.environment_file)),
          note('Optional. Save a JSON object here with permissions 600. Strings set variables and null removes them. Trusted commands can read every value. Stop and start to apply edits.'));
      }
      const ready = dataReview(ws, plan, panel);
      teardownReview(ws, plan, panel, false);
      if (plan.compose_file) {
        panel.append(div('warning', icon('issues'),
          'Start this checkout from your terminal. Docker access is privileged. Review ',
          code(clean(plan.compose_file)), ' and your private DOCKER_HOST before running ',
          code('parcela up'), '. Named volumes stay on the selected engine.'));
      } else if (ready) {
        await prepare(ws, 'up', { digest }, 'Start environment', 'Start requested', { glyph: 'start', variant: 'primary' });
      }
    } catch (error) {
      if (id !== modal || !state) return;
      if (retire) {
        panel.replaceChildren(note('Parcela could not verify the registration and its local URLs. No changes were made.'),
          refreshRetirement(ws));
      } else {
        panel.replaceChildren(note('The current plan could not be verified. No changes were made.'));
      }
      fail(error);
    }
  }

  // Process output is untrusted. Only a fixed palette of text colors and
  // bold may change the presentation. No markup, links or terminal actions.
  const sgr = /\x1b\[([0-9;:]*)m/g;
  const logColors = ['gray', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan', 'white'];

  const logLevels = {
    error: 'red', fatal: 'red', panic: 'red', exception: 'red', failed: 'red',
    warn: 'yellow', warning: 'yellow', info: 'cyan', debug: 'gray', trace: 'gray',
    success: 'green', passed: 'green'
  };

  function logLine(line) {
    const level = /\b(error|fatal|panic|exception|failed|warn(?:ing)?|info|debug|trace|success|passed)\b/i.exec(line)?.[0].toLowerCase();
    if (!line.includes('\x1b')) return level ? text(clean(line), 'log-' + logLevels[level]) : clean(line);

    const spans = document.createDocumentFragment();
    let color, bold = false, start = 0;
    function add(chunk) {
      if (!chunk) return;
      const classes = [color && 'log-' + color, bold && 'log-bold'].filter(Boolean).join(' ');
      spans.append(classes ? text(clean(chunk), classes) : clean(chunk));
    }
    for (const match of line.matchAll(sgr)) {
      add(line.slice(start, match.index));
      start = match.index + match[0].length;
      const params = match[1].split(';').map(Number);
      for (let i = 0; i < params.length; i++) {
        const code = params[i];
        if (code === 0 || code === 39) color = null;
        if (code === 0 || code === 22) bold = false;
        if (code === 1) bold = true;
        if (code >= 30 && code <= 37) color = logColors[code - 30];
        if (code >= 90 && code <= 97) color = logColors[code - 90];
        // Extended foreground/background parameters are not SGR commands.
        if (code === 38 || code === 48 || code === 58) {
          if (params[i + 1] === 5) i += 2;
          else if (params[i + 1] === 2) i += 4;
          else break;
        }
      }
    }
    add(line.slice(start));
    return spans;
  }

  async function logs(ws, requested = null) {
    let id = openDialog('Logs · ' + clean(ws.project), true);
    $('#dialog-title').prepend(icon('logs'));
    const service = element('select');
    service.setAttribute('aria-label', 'Service');
    const search = searchField('Filter this page');

    const lines = element('pre', 'log-output');
    lines.tabIndex = 0;
    lines.setAttribute('role', 'region');
    lines.setAttribute('aria-label', 'Service output');
    const partial = note(`Only some logs are listed. On the host, run parcela -w ${ws.workspace} logs SERVICE to read another.`);
    const split = note('');
    const position = text('', 'muted');
    const previous = button('Older', () => move(page.older));
    const next = button('Newer', () => move(page.newer));
    const pages = div('log-pages', previous, position, next);
    const process = div('process-state');
    const reviewRestart = button('Restart', reviewSelected, { glyph: 'refresh', variant: 'primary' });
    reviewRestart.hidden = true;
    const currentRun = () => state?.workspaces.find(item => item.workspace === ws.workspace && item.run === ws.run);
    const selected = run => run?.services?.find(item => logStream(run, item.name) === service.value);

    function showProcess() {
      const run = currentRun();
      process.replaceChildren();
      reviewRestart.hidden = true;
      if (!run) {
        // A state refresh can invalidate a read before its response arrives.
        ++request;
        setFollow(false);
        service.disabled = follow.disabled = reload.disabled = pages.hidden = true;
        fail(new Error('This run ended or changed. Close the logs and open the current checkout.'));
        return;
      }
      if (!page) return;
      const current = selected(run);
      if (!current) return;
      reviewRestart.hidden = !canRestart(run, current);
      process.append(badge(current.status));
      const detail = exitDetail(current);
      if (detail) process.append(text(detail, 'muted'));
    }

    const follow = button('Follow', () => {
      setFollow(!following);
      if (following) load(true);
    });
    const reload = button('Refresh logs', () => load(true), { glyph: 'refresh', only: true });
    partial.hidden = split.hidden = pages.hidden = true;
    let missing, page, timer;
    let request = 0;
    let following = false;

    function reviewSelected() {
      if (id !== modal) return;
      const run = currentRun();
      const current = selected(run);
      if (!run || !canRestart(run, current)) return showProcess();
      // Keep the original log nodes. Fence both a late Follow result and a
      // late approval if the operator returns to the log before it arrives.
      setFollow(false);
      ++request;
      const scroll = lines.scrollTop;
      const panelScroll = panel.scrollTop;
      const content = [...panel.children];
      const tools = [...footer.children];
      const title = [...$('#dialog-title').childNodes];
      restart(run, current);
      const back = button('Back', () => {
        id = ++modal;
        $('#failure').hidden = true;
        $('#dialog-title').replaceChildren(...title);
        dialog.classList.add('wide');
        panel.replaceChildren(...content);
        footer.replaceChildren(...tools);
        syncLogs = showProcess;
        showProcess();
        lines.scrollTop = scroll;
        panel.scrollTop = panelScroll;
        (reviewRestart.hidden ? done : reviewRestart).focus({ preventScroll: true });
      });
      back.id = 'back-to-logs';
      footer.firstElementChild.replaceWith(back);
      back.focus();
    }

    function filterLogs(fromTop = false) {
      const term = search.value.toLowerCase();
      const selected = page.lines.filter(line => !term || line.replace(sgr, '').toLowerCase().includes(term));
      const output = document.createDocumentFragment();
      for (const [index, line] of selected.entries()) {
        if (index) output.append('\n');
        output.append(logLine(line));
      }
      if (!selected.length) output.append(term ? 'No matching lines.' : 'No output available.');
      lines.replaceChildren(output);
      lines.scrollTop = fromTop ? 0 : lines.scrollHeight;
    }

    function move(cursor) {
      setFollow(false);
      load(false, cursor);
    }

    function setFollow(enabled) {
      following = enabled;
      follow.setAttribute('aria-pressed', String(enabled));
      clearTimeout(timer);
    }

    function schedule() {
      if (!following || id !== modal || !state) return;
      timer = setTimeout(() => {
        if (id !== modal || !state) return;
        if (document.hidden) schedule();
        else load(!service.value || service.value === missing, null, true);
      }, 2000);
    }

    async function load(refresh, cursor = null, live = false) {
      clearTimeout(timer);
      const run = currentRun();
      if (!run) return showProcess();
      const turn = ++request;
      const ownsView = () => turn === request && id === modal && state;
      const current = () => ownsView() && (!live || following);
      const fromTop = !!cursor && cursor === page?.newer;
      $('#failure').hidden = true;
      if (!live) {
        page = null;
        reviewRestart.hidden = reload.disabled = search.disabled = pages.hidden = split.hidden = true;
        process.replaceChildren();
        lines.textContent = 'Loading…';
      }
      try {
        const path = workspacePath(run, 'at/' + run.revision + '/logs');
        if (refresh) {
          const preferred = service.value || requested || (ws.teardown ? 'hooks_teardown' : failedService(ws)?.name);
          const list = await api(path).catch(error => {
            if (!preferred) throw error;
            return { names: [preferred], partial: true };
          });
          if (!current()) return;
          partial.hidden = !list.partial;
          // A service may not have started yet. Keep it selected without
          // fetching a neighbor, even when the listing is incomplete.
          missing = null;
          if (preferred && !list.names.includes(preferred)) {
            list.names.push(preferred);
            if (!list.partial) missing = preferred;
          }
          service.replaceChildren(...list.names.map(name => new Option(clean(name), name)));
          if (preferred) service.value = preferred;
        }
        const name = service.value;
        let result = { lines: [], page: 1, pages: 1 };
        if (name && name !== missing) {
          if (!/^[a-z0-9_-]{1,63}$/.test(name)) throw new Error('Invalid log name.');
          if (cursor && !/^\d{1,20}-\d{1,20}-[a-f0-9]{64}$/.test(cursor)) throw new Error('Invalid log page.');
          result = await api(path + '/' + name + (cursor ? '/' + cursor : ''));
          if (!current()) return;
        }
        const same = live && JSON.stringify(page) === JSON.stringify(result);
        page = result;
        previous.disabled = !page.older;
        next.disabled = !page.newer;
        pages.hidden = page.pages <= 1;
        showProcess();
        position.textContent = 'Page ' + page.page + ' of ' + page.pages;
        split.hidden = !page.continues_before && !page.continues_after;
        split.textContent = 'A long line continues across pages.';
        if (!same) filterLogs(fromTop);
      } catch (error) {
        if (current()) {
          setFollow(false);
          page = null;
          reviewRestart.hidden = true;
          process.replaceChildren();
          lines.textContent = '';
          pages.hidden = split.hidden = true;
          fail(cursor ? new Error('This log page is unavailable. Refresh logs to see the latest output.') : error);
        }
      } finally {
        if (ownsView()) {
          reload.disabled = false;
          search.disabled = !page;
          schedule();
        }
      }
    }
    setFollow(false);
    search.addEventListener('input', () => filterLogs(true));
    service.addEventListener('change', () => load(false));
    lines.addEventListener('scroll', () => {
      if (following && lines.scrollTop + lines.clientHeight + 8 < lines.scrollHeight) setFollow(false);
    });
    dialog.addEventListener('close', () => clearTimeout(timer), { once: true });
    panel.append(div('log-context', div('stack', element('strong', '', clean(ws.name)), code(clean(ws.path))), process), div('log-tools', service, search, follow), partial, pages, split, lines);
    const done = button('Done', closeDialog);
    footer.replaceChildren(reload, done, reviewRestart);
    syncLogs = showProcess;
    await load(true);
  }

  $('#close').append(icon('close'));
  $('#close').addEventListener('click', closeDialog);
  dialog.addEventListener('cancel', event => {
    event.preventDefault();
    const back = $('#back-to-logs');
    if (back) back.click();
    else closeDialog();
  });
  $('#collapse').addEventListener('click', () => {
    const { body } = document;
    const collapsed = !body.classList.contains('rail');
    const main = $('#dashboard > main');
    const from = main.getBoundingClientRect().x;
    if (!still()) body.classList.add('sliding');
    collapseRail(collapsed);
    // The page is laid out once, then slides over as one piece.
    main.getAnimations().forEach(slide => slide.cancel());
    const slide = move(main, { translate: [from - main.getBoundingClientRect().x + 'px 0', '0 0'] });
    if (slide) slide.onfinish = () => body.classList.remove('sliding');
    try { localStorage.setItem('parcela:rail', collapsed ? '1' : '0'); } catch { /* Storage can be blocked. */ }
  });
  try { collapseRail(localStorage.getItem('parcela:rail') === '1'); } catch { collapseRail(false); }
  $('#menu').prepend(icon('menu'));
  $('#menu').addEventListener('click', () => menu($('#menu').getAttribute('aria-expanded') !== 'true'));
  // WebKit can report key code 229 with isComposing false at the end of input.
  const composing = event => event.isComposing || event.keyCode === 229;
  document.addEventListener('keydown', event => {
    if (composing(event) || !state || dialog.open || event.metaKey || event.ctrlKey || event.altKey) return;
    if (event.key === 'Escape' && $('#menu').getAttribute('aria-expanded') === 'true') {
      menu(false);
      $('#menu').focus();
    }
    if (event.key === 'Escape' && event.target.id === 'search' && event.target.value) {
      event.preventDefault();
      event.target.value = '';
      event.target.dispatchEvent(new Event('input'));
    }
    if (event.key === '/' && $('#search') && !event.target.matches('input, select, textarea')) {
      event.preventDefault();
      menu(false);
      $('#search').focus();
      $('#search').select();
    }
  });
  window.addEventListener('popstate', event => {
    const next = event.state?.step;
    if (!state || !Number.isInteger(next)) return;
    remember();
    if (dialog.open) closeDialog();
    step = next;
    show(routes[step] ||= { view: 'projects' });
  });
  window.addEventListener('pageshow', event => { if (event.persisted) location.reload(); });
  // Pasting another launch link in this tab can be a fragment-only navigation.
  // Re-enter through bootstrap so it is scrubbed before any resources load.
  window.addEventListener('hashchange', () => {
    if (location.hash.startsWith('#login=')) location.reload();
  });
  connect();
})();
