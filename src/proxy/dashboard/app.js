(() => {
  'use strict';
  const request = (path, options = {}) => fetch(path, {
    ...options, redirect: 'error', credentials: 'omit',
    headers: { ...options.headers, Authorization: 'Bearer ' + localStorage.getItem('parcela:session') },
  });
  const $ = id => document.getElementById(id);
  const STALE_MS = 15000;
  const TONES = { ready: 'success', stopped: 'default', 'not started': 'default', failed: 'destructive', unhealthy: 'destructive' };
  // An interrupted generation can have living services or unfinished cleanup.
  // Only the owner-side probe can tell which. Never infer it from a blank process list.
  const recoveryOf = env => env.state === 'interrupted' ? env.recovery || 'inspect' : null;
  const healthNote = env => {
    switch (recoveryOf(env)) {
      case 'adopt': return 'The supervisor exited. Resume to reconnect to surviving services, or stop the run.';
      case 'finish_stop': return 'The previous run needs cleanup. Finish stopping it before starting again.';
      case 'inspect': return 'Ownership could not be verified. Check parcela status in this checkout.';
      case 'exited': return 'No processes remain. Start a fresh run or finish stopping to release the reservation.';
    }
    if (env.state === 'unknown') return 'The supervisor did not respond. Parcela is checking again automatically.';
  };
  let environments = [];
  let checked = null;
  let problem = null;
  let drawn = null;
  const refused = {};
  const remembered = () => { try { return localStorage.getItem('parcela:stopped') === 'open'; } catch { return false; } };
  let showStopped = remembered();

  const clone = id => $(id).content.firstElementChild.cloneNode(true);
  const badge = (text, tone) => {
    const node = clone(`badge-${tone}`);
    node.textContent = text;
    return node;
  };
  const named = (node, label, action) => {
    node.setAttribute('aria-label', label);
    node.title = label;
    node.dataset.control = action;
    return node;
  };
  const acting = environment => environment.action?.state === 'running';
  const resting = environment => environment.state === 'stopped' || environment.state === 'not started' || recoveryOf(environment) === 'exited';
  // The reason, without the path to a log the Logs button already opens.
  const failure = environment => refused[environment.id]
    || (environment.action?.state === 'failed'
      ? `${environment.action.name} failed: ${(environment.action.message || 'see logs').replace(/^parcela: /, '').replace(/;?\s*full log: \S+/, '')}`
      : null);
  const quiet = environment => resting(environment) && !acting(environment) && !failure(environment);
  // What needs a person first, then what is changing, then what is running.
  const rank = environment => {
    if (acting(environment)) return 1;
    if (failure(environment) || ['unhealthy','failed','unknown'].includes(environment.state)
        || (!resting(environment) && (recoveryOf(environment) || environment.source_exists === false))) return 0;
    if (environment.state !== 'ready') return 1;
    return 2;
  };
  const compare = (a, b) => rank(a) - rank(b)
    || Number(b.name === 'primary') - Number(a.name === 'primary')
    || a.name.localeCompare(b.name);

  const act = async (environment, name) => {
    refused[environment.id] = null;
    try {
      const response = await request(`/_parcela/environments/${encodeURIComponent(environment.id)}/${name}`, { method: 'POST', headers: { 'X-Parcela-Action': '1' } });
      if (!response.ok) refused[environment.id] = (await response.text()).trim();
    } catch {
      refused[environment.id] = 'Could not reach Parcela.';
    }
    refresh();
  };

  // Resolve the registered origin only on a human click. No credentials or
  // dashboard request headers accompany the browser's navigation.
  const compareOnGitHub = async (button, environment) => {
    const { id, compare_branch: branch } = environment;
    const text = button.closest('[data-environment]').querySelector('[data-slot=list-item-text]');
    text.querySelector('[data-comparison]')?.remove();
    button.disabled = true;
    let route = encodeURIComponent(id) + '?compare=' + encodeURIComponent(branch);
    try {
      const signal = AbortSignal.timeout(10000);
      for (;;) {
        const response = await request('/_parcela/worktrees/' + route, { cache: 'no-store', signal });
        if (!response.ok) throw new Error((await response.text()).trim());
        const { job, repository } = await response.json();
        if (response.status === 202) {
          route = encodeURIComponent(job);
          await new Promise(resolve => setTimeout(resolve, 200));
          continue;
        }
        if (!button.isConnected) return;
        const ref = branch.split('/').map(encodeURIComponent).join('/');
        location.assign(`https://github.com/${repository}/compare/${ref}?expand=1`);
        return;
      }
    } catch (error) {
      const note = clone('note');
      note.dataset.comparison = '';
      note.setAttribute('role', 'status');
      note.textContent = error.message || 'Could not check the GitHub origin.';
      text.append(note);
      button.disabled = false;
    }
  };

  const openers = environment => {
    if (environment.state !== 'ready') return [];
    const several = environment.services.length > 1;
    return environment.services.filter(service => service.published && service.state === 'ready').map(service => {
      const label = several ? `Open ${service.name}` : 'Open';
      const node = named(clone('open-service'), label, `open:${service.name}`);
      node.href = service.url;
      node.querySelector('[data-slot=service]').textContent = service.name;
      return node;
    });
  };

  const logsAt = environment => {
    if (!environment.id || !environment.manageable || environment.state === 'not started') return null;
    const failed = environment.services.find(service => service.failure);
    if (!environment.processes.length && !failure(environment) && !failed) return null;
    const query = new URLSearchParams({ environment: environment.id });
    if (failed) query.set('process', failed.name);
    return `/logs?${query}`;
  };

  const explain = ({ name, failure }) => {
    const { kind, status, last_success_unix_ms: last } = failure;
    const check = {
      listener: 'is no longer listening on its assigned port',
      http: status ? `health check returned HTTP ${status}` : 'health check got no HTTP response',
      proxy: 'has lost its connection to the Parcela proxy',
      route: 'has no active proxy route',
    }[kind];
    return `${name} ${check}.` + (last ? ` Last success ${new Date(last).toLocaleString()}.` : '');
  };

  const controls = environment => {
    const nodes = [];
    const recovery = recoveryOf(environment);
    if (!environment.id || !environment.manageable || environment.state === 'unknown' || recovery === 'inspect') return nodes;
    const button = (name, label) => {
      const node = named(clone(name), label, name);
      node.disabled = acting(environment);
      node.addEventListener('click', () => act(environment, name));
      return node;
    };
    if (canCreate(environment)) {
      const worktree = named(clone('worktree'), 'New worktree', 'worktree');
      worktree.href = createURL(environment);
      nodes.push(worktree);
      if (environment.compare_branch) {
        const link = named(clone('compare'), 'Compare on GitHub', 'compare');
        link.addEventListener('click', () => compareOnGitHub(link, environment));
        nodes.push(link);
      }
    }
    if (logsAt(environment)) {
      const logs = named(clone('logs'), 'Logs', 'logs');
      logs.href = logsAt(environment);
      nodes.push(logs);
    }
    if (recovery) {
      if (environment.source_exists !== false && ['exited','adopt'].includes(recovery))
        nodes.push(button('start', recovery === 'adopt' ? 'Resume' : 'Start'));
      nodes.push(button('stop', recovery === 'adopt' ? 'Stop' : 'Finish stopping'));
    } else if (environment.source_exists === false) {
      if (!resting(environment)) nodes.push(button('stop', 'Stop'));
    } else if (resting(environment)) nodes.push(button('start', 'Start'));
    else nodes.push(button('restart', 'Restart'), button('stop', 'Stop'));
    return nodes;
  };

  const status = environment => {
    if (acting(environment)) return badge(environment.action.name === 'stop' ? 'stopping' : 'starting', 'warning');
    const recovery = recoveryOf(environment);
    if (recovery === 'exited') return badge('exited', 'default');
    if (recovery === 'adopt') return badge('disconnected', 'warning');
    if (recovery === 'finish_stop') return badge('cleanup needed', 'warning');
    if (recovery) return badge('check ownership', 'warning');
    if (environment.state === 'unknown') return badge('checking', 'warning');
    return badge(environment.state, TONES[environment.state] || 'warning');
  };

  // Local pins affect ordering only. Never use browser storage to grant an action.
  const expanded = new Set();
  const pinned = new Set();
  try {
    const ids = JSON.parse(localStorage.getItem('parcela:pins'));
    if (Array.isArray(ids)) ids.forEach(id => pinned.add(id));
  } catch { /* Ordering is optional. */ }
  const element = (name, text) => {
    const node = document.createElement(name);
    if (text != null) node.textContent = text;
    return node;
  };
  const shared = env => env.services.some(service => service.shared?.length);
  const memberOf = (env, filter) => {
    switch (filter) {
      case '': return true;
      case 'pinned': return pinned.has(env.id);
      case 'shared': return shared(env);
      case 'stopped': return quiet(env);
      case 'ready': return rank(env) === 2;
      case 'attention': return rank(env) === 0;
      case 'missing': return env.source_exists === false;
      case 'starting': return env.state === 'starting' || (acting(env) && env.action.name !== 'stop');
      default: return env.state === filter;
    }
  };
  const canCreate = env => env.id && env.state !== 'not started' && env.manageable && !recoveryOf(env) && env.state !== 'unknown' && env.source_exists !== false && (env.git || env.vcs === 'jj' || env.vcs === 'git');
  const createURL = env => '/worktrees/new?environment=' + encodeURIComponent(env.id)
    + (env.vcs === 'jj' ? '' : '&git=1');
  const sources = project => environments.filter(env => canCreate(env) && (!project || env.project === project));
  const choose = project => {
    const choices = sources(project).sort((a,b) => a.project.localeCompare(b.project) || compare(a,b));
    if (!choices.length) return;
    $('source').replaceChildren(...choices.map(env => new Option(
      [env.project, env.name, env.git || env.vcs].filter(Boolean).join(' · '), env.id)));
    $('chooser').showModal();
  };
  $('create').onclick = () => choose(view === 'projects' ? '' : $('scope').value);
  $('close').onclick = () => $('chooser').close();
  $('continue').onclick = () => {
    const selected = sources().find(env => env.id === $('source').value);
    $('chooser').close();
    if (selected) location.assign(createURL(selected));
    else refresh();
  };

  const address = url => {
    const item = element('div');
    const link = element('a', url.replace(/^https:\/\//, ''));
    link.href = url;
    link.target = '_blank';
    link.rel = 'noopener noreferrer';
    const copy = clone('copy');
    copy.setAttribute('aria-label', 'Copy ' + url);
    const result = element('span');
    result.setAttribute('role', 'status');
    copy.onclick = async () => {
      try {
        await navigator.clipboard.writeText(url);
        result.textContent = 'Copied';
      } catch { result.textContent = 'Copy the link manually.'; }
    };
    item.append(link, copy, result);
    return item;
  };
  const facts = entries => entries.flatMap(([key,value]) =>
    value == null ? [] : [element('dt', key), element('dd', value)]);
  const details = env => {
    const tr = element('tr');
    tr.className = 'inspector';
    const cell = tr.insertCell();
    cell.colSpan = 5;
    const metadata = element('dl');
    const date = ms => ms ? new Date(ms).toLocaleString() : null;
    metadata.append(...facts([['Checkout', [env.vcs, env.role].filter(Boolean).join(' ') || 'Unregistered'], ['Revision', env.revision],
      ['Started', date(env.started_at_unix_ms)], ['Expires', date(env.expires_at_unix_ms)]]));
    cell.append(metadata);
    const grid = element('section');
    grid.className = 'inspection';
    for (const service of env.services) grid.append(routeCard({ env, service }, true));
    const processes = element('div');
    processes.className = 'processes';
    for (const process of env.processes) {
      const item = element('div');
      item.append(element('strong', process.name), element('span', process.state));
      item.append(process.pid ? element('code', 'PID ' + process.pid) : element('span'));
      if (logsAt(env)) {
        const link = element('a', 'View logs');
        link.href = '/logs?' + new URLSearchParams({environment:env.id, process:process.name});
        item.append(link);
      }
      processes.append(item);
    }
    if (env.processes.length) grid.append(processes);
    if (grid.childElementCount) cell.append(grid);
    return tr;
  };
  const row = environment => {
    const node = clone('entry').querySelector('tr');
    const key = environment.id || environment.project + '/' + environment.name;
    node.dataset.environment = key;
    const inspect = node.querySelector('.inspect');
    inspect.querySelector('span').textContent = environment.name;
    inspect.setAttribute('aria-expanded', String(expanded.has(key)));
    inspect.onclick = () => {
      if (!expanded.delete(key)) expanded.add(key);
      drawn = null;
      draw();
    };
    const pin = clone('pin');
    pin.setAttribute('aria-pressed', String(pinned.has(key)));
    pin.setAttribute('aria-label', (pinned.has(key) ? 'Unpin ' : 'Pin ') + environment.name);
    pin.title = pin.getAttribute('aria-label');
    pin.dataset.pin = '';
    pin.onclick = () => {
      if (!pinned.delete(key)) pinned.add(key);
      try { localStorage.setItem('parcela:pins', JSON.stringify([...pinned])); } catch { /* Session only. */ }
      drawn = null;
      draw();
    };
    if (environment.id) inspect.after(pin);
    const subtitle = environment.git || (environment.state === 'not started'
      ? 'Unregistered checkout' : environment.url?.replace(/^https:\/\//, ''));
    node.querySelector('[data-slot=list-item-subtitle]').textContent = subtitle || environment.vcs || '';
    node.querySelector('[data-project]').textContent = environment.project;
    node.querySelector('[data-state]').append(status(environment));
    const services = node.querySelector('[data-services]');
    const count = environment.processes.length;
    const links = element('div');
    links.className = 'service-links';
    links.append(...openers(environment));
    if (links.childElementCount) services.append(links);
    services.append(element('span', count ? count + (count === 1 ? ' process' : ' processes') : '—'));
    if (shared(environment)) services.append(badge('Shared', 'default'));
    const message = failure(environment);
    const note = acting(environment) ? null
      : environment.source_exists === false ? 'Checkout missing. Check whether it was moved or removed.'
      : requestedHost && environment.manageable && resting(environment)
        ? 'Start this checkout to open ' + requestedHost + ' in the original tab.'
      : healthNote(environment);
    if (message || note) {
      const text = clone(message ? 'problem' : recoveryOf(environment) === 'exited' && environment.source_exists !== false ? 'inactive-note' : 'note');
      text.textContent = message || note;
      node.querySelector('[data-slot=list-item-text]').append(text);
    }
    if (!acting(environment)) {
      for (const service of environment.services.filter(service => service.failure)) {
        const text = clone('problem');
        text.textContent = explain(service);
        node.querySelector('[data-slot=list-item-text]').append(text);
      }
    }

    node.querySelector('[data-slot=controls]').append(...controls(environment));
    return expanded.has(key) ? [node, details(environment)] : [node];
  };

  const resetFilters = (project = '') => {
    requestedHost = null;
    $('scope').value = project;
    $('filter').value = $('state').value = '';
    if (location.hash !== '#/environments') location.hash = '/environments';
    draw();
  };
  const grouped = () => {
    const groups = new Map();
    for (const env of environments) {
      if (!groups.has(env.project)) groups.set(env.project, []);
      groups.get(env.project).push(env);
    }
    return [...groups].sort(([a],[b]) => a.localeCompare(b));
  };
  const projectRow = ([project, members]) => {
    const tr = element('tr');
    const name = element('th', project);
    name.scope = 'row';
    tr.append(name, element('td', members.length), element('td', members.filter(e=>e.state==='ready').length),
      element('td', members.filter(shared).length));
    const actions = element('div');
    ['worktrees', 'ready', 'shared'].forEach((label, i) => tr.cells[i + 1].dataset.label = label);
    actions.dataset.slot = 'controls';
    const show = clone('project-action');
    show.onclick = () => resetFilters(project);
    actions.append(show);
    if (members.some(canCreate)) {
      const add = clone('project-action');
      add.textContent = 'New worktree';
      add.onclick = () => choose(project);
      actions.append(add);
    }
    tr.insertCell().append(actions);
    return tr;
  };

  // Bookmarks select an exact local hostname. Opening one cannot start code.
  let requestedHost = /^#worktree=([a-z0-9.-]+\.localhost)$/.exec(location.hash)?.[1];
  if (requestedHost) $('filter').value = requestedHost;
  let view = 'environments';
  let groupSignature;
  // A service can be ready while a sibling is still starting. Use each probe,
  // never infer a live route from a saved URL or the environment's state.
  const endpoints = rows => rows.flatMap(env => env.services
    .filter(service => service.state === 'ready' && service.published)
    .map(service => ({ env, service })));
  const routeCard = ({ env, service }, inspecting = false) => {
    const card = clone('route');
    card.querySelector('h3').textContent = service.name;
    if (inspecting) {
      card.querySelector('p').replaceWith(badge(service.state || env.state, TONES[service.state] || 'default'));
      card.querySelector('header div').className = 'service-state';
    } else card.querySelector('p').textContent = env.project + ' / ' + env.name;
    const port = card.querySelector('code');
    if (service.backend_port) port.textContent = (inspecting ? '127.0.0.1:' : ':') + service.backend_port;
    else port.remove();
    const branches = card.querySelector('.branches');
    for (const url of [service.url, ...(service.shared || [])]) {
      const branch = address(url);
      branch.prepend(element('small', url === service.url ? 'Local' : service.access?.[url] || 'Shared'));
      branches.append(branch);
    }
    const selected = service.routes || [];
    const uid = selected[0]?.account_uid;
    if (!inspecting && Number.isInteger(uid)) card.querySelector('p').append(' · UID ' + uid);
    for (const route of selected.filter(item => item.state === 'unavailable')) {
      branches.append(element('small', route.authority + ' · ' + (route.reason || 'unavailable').replaceAll('_', ' ')));
    }
    if (selected.some(item => item.reason === 'renewal_pending')) {
      branches.append(element('small', 'Certificate renewal pending · previous certificate still in use'));
    }
    if (selected.some(item => item.approval === 'required') && selected.some(item => item.approval === 'network')) {
      branches.append(element('small', 'A second link allows access without browser approval.'));
    }
    if (service.shared?.length) branches.append(element('small', 'Published locally · remote access unverified'));
    return card;
  };
  const searchable = s => [s.name, s.url, s.backend_port, ...(s.shared || [])];
  const drawRoutes = () => {
    const all = endpoints(environments).sort((a,b) =>
      a.env.project.localeCompare(b.env.project) || compare(a.env,b.env));
    const scope = $('route-scope').value;
    const term = $('route-query').value.toLowerCase().trim();
    const routes = all.filter(({ env, service }) =>
      (!scope || Boolean(service.shared?.length) === (scope === 'shared')) &&
      [env.name, env.project, ...searchable(service)].join(' ').toLowerCase().includes(term));
    $('route-list').replaceChildren(...routes.map(route => routeCard(route)));
    $('routes-empty').hidden = routes.length > 0 || !checked;
    $('routes-empty').textContent = all.length ? 'No live routes match these filters.' : 'No published routes. Start an environment with an HTTP service to see its links.';
    $('summary').textContent = checked ? routes.length + ' of ' + all.length + ' live services' : '';
  };
  $('route-query').oninput = $('route-scope').onchange = drawRoutes;
  const wide = matchMedia('(min-width: 1480px)');
  wide.onchange = () => { drawn = null; draw(); };
  const overview = [...document.querySelectorAll('[data-filter]')];
  for (const button of overview) button.onclick = () => {
    $('state').value = button.dataset.filter === $('state').value ? '' : button.dataset.filter;
    $('state').dispatchEvent(new Event('change'));
  };
  const toggle = (id, open) => $(id).setAttribute('aria-expanded', String(open));
  for (const id of ['menu', 'filters']) {
    const button = $(id);
    button.onclick = () => toggle(id, button.getAttribute('aria-expanded') !== 'true');
    const group = $(button.getAttribute('aria-controls'));
    group.addEventListener('keydown', event => {
      if (event.key === 'Escape' && button.offsetWidth) {
        toggle(id, false);
        button.focus();
      }
    });
  }
  $('navigation').addEventListener('click', event => {
    if (event.target.closest('a,button')) toggle('menu', false);
  });

  const draw = () => {
    const groups = grouped();
    const names = groups.map(([name]) => name);
    const choices = JSON.stringify(names);
    if (choices !== groupSignature) {
      groupSignature = choices;
      const current = $('scope').value;
      $('scope').replaceChildren(new Option('All projects',''), ...names.map(name=>new Option(name,name)));
      if (names.includes(current)) $('scope').value = current;
    }
    const project = $('scope').value;
    const state = $('state').value;
    const order = $('sort').value;
    const term = $('filter').value.trim().toLowerCase();
    const signature = JSON.stringify([view, term, project, state, order, environments, refused, !!checked, requestedHost]);
    if (signature === drawn) return;
    drawn = signature;
    $('create').hidden = !['projects','environments'].includes(view) || !sources(view === 'projects' ? '' : project).length;
    const summary = {
      environments: '',
      routes: '',
      projects: groups.length + (groups.length === 1 ? ' project' : ' projects') + ' · ' + environments.length + ' environments',
      reviews: 'Inspect and review changes on this machine',
      devices: 'LAN and protected domain links',
      settings: 'Preferences for this machine',
    };
    $('summary').textContent = checked ? summary[view] : '';
    $('project-index').hidden = !groups.length;
    $('project-count').textContent = groups.length;
    const selectedProject = document.activeElement?.closest('#shortcuts button')?.value;
    $('shortcuts').replaceChildren(...groups.map(([name,members]) => {
      const item = clone('shortcut');
      const button = item.querySelector('button');
      button.value = name;
      button.setAttribute('aria-pressed', String(view === 'environments' && name === project));
      button.title = name;
      button.onclick = () => resetFilters(view === 'environments' && name === project ? '' : name);
      item.querySelector('.project-name').textContent = name;
      item.querySelector('.project-total').textContent = members.length;
      if (members.some(env => env.state === 'ready')) item.querySelector('.project-dot').classList.add('running');
      return item;
    }));
    if (selectedProject) [...$('shortcuts').querySelectorAll('button')].find(el => el.value === selectedProject)?.focus({preventScroll:true});
    if (view !== 'projects') $('project-rows').replaceChildren();
    if (view === 'projects') {
      $('project-rows').replaceChildren(...groups.map(projectRow));
      $('projects-empty').hidden = groups.length > 0 || !checked;
    }
    if (view === 'routes') drawRoutes();
    else $('route-list').replaceChildren();
    if (view !== 'environments') {
      $('live-list').replaceChildren();
      for (const id of ['environments','stopped-list']) $(id).querySelector('tbody').replaceChildren();
      return;
    }
    const scope = environments.filter(env => {
      if (requestedHost) return env.id && env.state !== 'not started' && env.services.some(s => new URL(s.url).hostname === requestedHost);
      return (!project || env.project === project) &&
        [env.project,env.name,env.state,env.git,env.vcs,...env.services.flatMap(searchable)]
          .join(' ').toLowerCase().includes(term);
    });
    $('overview').hidden = !checked || !environments.length;
    for (const button of overview) {
      const key = button.dataset.filter;
      button.setAttribute('aria-pressed', String(state === key));
      const count = scope.filter(env => memberOf(env, key)).length;
      button.toggleAttribute('data-empty', count === 0);
      button.querySelector('strong').textContent = count;
    }
    const rows = scope.filter(env => requestedHost || memberOf(env, state));
    const filtering = Boolean(project || state || order !== 'priority');
    $('filters').toggleAttribute('data-active', filtering);
    $('filters').setAttribute('aria-label', filtering ? 'Filters applied' : 'Filters');
    const priority = (a,b) => {
      if (order === 'name') return a.name.localeCompare(b.name);
      if (order === 'started') return (b.started_at_unix_ms || 0) - (a.started_at_unix_ms || 0);
      if (order === 'priority') {
        const first = Number(pinned.has(b.id)) - Number(pinned.has(a.id))
          || Number(a.source_exists === false) - Number(b.source_exists === false) || rank(a) - rank(b);
        if (first) return first;
      }
      return a.project.localeCompare(b.project) || compare(a,b);
    };
    const selected = document.activeElement;
    const focused = selected?.closest('[data-environment]')?.dataset.environment;
    const active = rows.filter(env => !quiet(env)).sort(priority);
    const stopped = rows.filter(quiet).sort(priority);
    for (const [id, members] of [['environments',active],['stopped-list',stopped]]) {
      $(id).querySelector('tbody').replaceChildren(...members.flatMap(row));
      $(id).hidden = !members.length;
    }
    const live = wide.matches ? endpoints(active) : [];
    $('live').hidden = !wide.matches;
    $('live-empty').hidden = !checked || Boolean(live.length);
    $('live-list').replaceChildren(...live.slice(0, 5).map(route => routeCard(route)));
    $('no-matches').hidden = Boolean(rows.length || !checked);
    $('no-matches').querySelector('p').textContent = environments.length ? 'No environments match.' : 'Run parcela up in a project to add your first environment.';
    $('clear').hidden = !environments.length;
    $('stopped').hidden = !stopped.length;
    const missing = stopped.filter(env => env.source_exists === false).length;
    $('stopped-count').textContent = stopped.length + ' inactive' + (missing ? ' · ' + missing + ' missing' : '');
    $('stopped').open = Boolean(term || project || state) || !active.length || showStopped;
    if (focused) {
      const selector = selected.dataset.control ? '[data-control="'+CSS.escape(selected.dataset.control)+'"]' :
        (selected.hasAttribute('data-pin') ? '[data-pin]' : '.inspect');
      document.querySelector('[data-environment="'+CSS.escape(focused)+'"] '+selector)?.focus({preventScroll:true});
    }
  };
  // Devices that asked to open paired shares: approving one lets it in, from here or `parcela devices`.
  let devices = [];
  const deciding = new Set();
  const deviceNotice = message => {
    $('device-result').textContent = message;
    $('device-result').hidden = !message;
  };
  const decide = async (device, decision) => {
    if (deciding.has(device.id)) return;
    deciding.add(device.id);
    deviceNotice('');
    drawDevices();
    try {
      const response = await request(`/_parcela/devices/${encodeURIComponent(device.id)}/${decision}`, { method: 'POST', headers: { 'X-Parcela-Action': '1' } });
      const result = { approve: 'Access approved', deny: 'Request denied', revoke: 'Access revoked' };
      deviceNotice(response.ok ? result[decision] + ' for ' + device.host + '.'
        : response.status === 404 ? 'That request expired or changed. Check the list again.'
        : 'Could not update browser access. Refresh and try again.');
    } catch {
      deviceNotice('Could not reach Parcela. Check the list before trying again.');
    } finally {
      await refresh();
      deciding.delete(device.id);
      drawDevices();
    }
  };
  const deviceRow = device => {
    const node = clone('row');
    node.dataset.device = device.id;
    const pending = device.standing === 'pending';
    const when = ms => new Date(ms).toLocaleString();
    const scope = device.scope === 'domain' ? ['This domain run', device.account].filter(Boolean).join(' · ')
      : ['LAN hostname', device.account, device.lan_scope?.split(':')[1]].filter(Boolean).join(' · ');
    const until = pending ? device.pending_until_unix_ms : device.expires_at_unix_ms;
    node.querySelector('[data-slot=list-item-title]').textContent = device.host + ' · ' + device.id;
    const info = node.querySelector('[data-slot=list-item-subtitle]');
    info.textContent = [scope, device.address, (pending ? 'Requested ' : 'Approved ') +
      when(device.decided_at_unix_ms || device.requested_at_unix_ms),
      until ? (pending ? 'Request expires ' : 'Expires ') + when(until) : '',
      device.scope === 'domain' ? 'Approval ends at restart or after 12 hours.' : 'Approval lasts across runs of this checkout.',
      pending ? '' : 'Revocation blocks new requests. Existing connections may stay open.'].filter(Boolean).join(' · ');
    if (device.user_agent) {
      info.append(element('br'), document.createTextNode(device.user_agent));
    }
    for (const decision of pending ? ['deny','approve'] : ['revoke']) {
      const button = clone(decision);
      button.disabled = deciding.has(device.id);
      button.addEventListener('click', () => decide(device, decision));
      node.querySelector('[data-slot=controls]').append(button);
    }
    return node;
  };
  const drawDevices = () => {
    const signature = JSON.stringify([devices, ...deciding]);
    if (signature === drawnDevices) return;
    drawnDevices = signature;
    const nodes = [];
    for (const [standing, title] of [['pending', 'Waiting for approval'], ['approved', 'Approved browsers']]) {
      const group = devices.filter(device => device.standing === standing)
        .sort((a,b) => b.requested_at_unix_ms - a.requested_at_unix_ms);
      if (!group.length) continue;
      const section = clone('project');
      section.querySelector('h2').textContent = title + ' · ' + group.length;
      section.querySelector('ul').append(...group.map(deviceRow));
      nodes.push(section);
    }
    $('devices').replaceChildren(...nodes);
    $('devices').hidden = !devices.length;
    $('devices-empty').hidden = Boolean(devices.length);
  };
  let drawnDevices = null;

  // Local policy checks never contact GitHub. Only a deliberate refresh
  // starts a remote read. Keep results in this tab for five minutes at most.
  let inbox = null;
  let expireInbox;
  let preview = null;
  const pullList = $('pulls-list');
  const pullNote = $('pulls-status');
  const pullButton = $('pulls-refresh');
  const clearPulls = message => {
    clearTimeout(expireInbox);
    closePreview();
    pullList.querySelector('ul').replaceChildren();
    pullList.hidden = true;
    pullNote.textContent = message;
  };
  const showInbox = policy => {
    const session = localStorage.getItem('parcela:session');
    const repository = policy?.repository;
    const previews = policy?.previews === true;
    const checks = policy?.checks === true;
    $('reporting').hidden = !(checks && session);
    if (inbox && inbox.session === session && inbox.repository === repository
        && inbox.revision === policy?.revision && inbox.previews === previews && inbox.checks === checks) return;
    inbox = repository && session ? { session, repository, previews, checks, revision: policy.revision } : null;
    $('pulls').hidden = !inbox;
    $('connect').hidden = Boolean(inbox);
    $('pulls-heading').textContent = inbox ? 'Pull requests · ' + repository : 'Pull requests';
    pullButton.disabled = false;
    clearPulls(!inbox ? '' : policy.app
      ? 'Read-only GitHub App inbox. Refresh to list open pull requests. A reviewer token is required for previews.'
      : 'Refresh to see up to 20 recently updated open pull requests.');
  };
  const currentInbox = active => active === inbox && active.session === localStorage.getItem('parcela:session');
  const postPull = (query, signal, { input, keepalive = false } = {}) => {
    const headers = { 'X-Parcela-Action': '1' };
    if (input) headers['X-Parcela-Input'] = input;
    return request('/_parcela/pulls' + query, { method: 'POST', headers, cache: 'no-store', signal, keepalive });
  };
  // A job is submitted exactly once. A pending poll must never repeat a POST.
  const pullJob = async (query, current, timeout, { input, accepted } = {}) => {
    const signal = AbortSignal.timeout(timeout);
    let response = await postPull(query, signal, { input });
    // Remember the first job even if the user closed the panel during startup.
    // Later frame jobs have their own IDs and never identify the session.
    if (accepted && response.status === 202) {
      const { job } = await response.json();
      if (typeof job !== 'string' || !job) throw new Error('Missing job ID.');
      accepted(job);
      if (!current()) return;
      response = await request('/_parcela/pulls?job=' + encodeURIComponent(job), { signal, cache: 'no-store' });
    } else if (accepted && response.ok) throw new Error('Missing session ID.');
    while (current()) {
      if (response.status === 401) return showInbox(null);
      if (response.status === 200) return response;
      const data = await response.json();
      if (response.status !== 202) throw new Error(data.error || 'Request denied.');
      if (!data.job) throw new Error('Missing job ID.');
      await new Promise(resolve => setTimeout(resolve, 300));
      if (!current()) return;
      response = await request('/_parcela/pulls?job=' + encodeURIComponent(data.job), { signal, cache: 'no-store' });
    }
  };
  const previewLine = text => {
    const line = document.createElement('p');
    line.textContent = text;
    return line;
  };
  const previewButton = (template, label, action) => {
    const button = clone(template);
    button.textContent = label;
    button.addEventListener('click', action);
    return button;
  };
  const releasePreview = ({ active, session, ticket }) => {
    // Never reuse a new login to stop a previous session. Server expiry
    // covers tab crashes and lost connections, including a lost launch ack.
    if (active.session !== localStorage.getItem('parcela:session')) return;
    if (!session && !ticket) return;
    const query = session ? '?stop=' + encodeURIComponent(session) : '?cancel=' + encodeURIComponent(ticket);
    postPull(query, AbortSignal.timeout(5000), { keepalive: true }).catch(() => {});
  };
  const closePreview = message => {
    if (!preview) return;
    const { panel, timer } = preview;
    releasePreview(preview);
    preview = null;
    clearTimeout(timer);
    const canvas = panel.querySelector('canvas');
    if (canvas) canvas.width = 0;
    panel.remove();
    pullButton.disabled = false;
    for (const button of pullList.querySelectorAll('button')) button.disabled = false;
    if (message) pullNote.textContent = message;
  };
  const drawFrame = async (canvas, response, current) => {
    if (!current()) return;
    if (response.headers.get('Content-Type') !== 'application/octet-stream') throw new Error('Unexpected preview format.');
    const bytes = await response.arrayBuffer();
    if (!current()) return;
    if (bytes.byteLength !== 960 * 600 * 4) throw new Error('Unexpected preview size.');
    canvas.getContext('2d').putImageData(new ImageData(new Uint8ClampedArray(bytes), 960, 600), 0, 0);
  };
  const interactiveControls = (review, canvas, current, fail) => {
    let sequence = 1;
    let busy = false;
    const keys = [];
    const controls = document.createElement('div');
    controls.className = 'lc-inline flex-wrap gap-2';
    const status = previewLine('');
    // Reserve the wrapped hint even when focus shortens it at the bottom of a scrolled page.
    status.classList.add('preview-hint');
    const ready = () => {
      status.textContent = document.activeElement === canvas
        ? 'Keyboard active · Escape releases focus.'
        : 'Focus the preview to click, scroll or type. Never enter secrets.';
    };
    const expired = () => Date.now() >= Math.min(review.deadline, review.idle);
    const expire = () => { if (current()) closePreview('VM session expired. Inspect again.'); };
    const resetIdle = () => {
      review.idle = Date.now() + 60000;
      clearTimeout(review.timer);
      review.timer = setTimeout(expire, Math.min(60000, review.deadline - Date.now()));
    };
    // A frame acknowledges one action. Never retry a lost input or apply
    // a second pointer action to pixels the user has not seen yet.
    const send = async (op, x = 0, y = 0) => {
      if (!current() || busy) return;
      if (expired()) return expire();
      busy = true;
      status.textContent = 'Updating preview…';
      for (const button of controls.children) button.disabled = true;
      try {
        const query = '?input=' + encodeURIComponent(review.session) + '&seq=' + sequence;
        const response = await pullJob(query, current, 60000, { input: [op, x, y].join(',') });
        if (!current()) return;
        if (expired()) return expire();
        await drawFrame(canvas, response, current);
        if (!current()) return;
        if (expired()) return expire();
        sequence++;
        resetIdle();
        busy = false;
        for (const button of controls.children) button.disabled = false;
        ready();
        if (keys.length) send(...keys.shift());
      } catch (error) { fail(error); }
    };
    canvas.tabIndex = 0;
    canvas.classList.add('cursor-pointer');
    const point = (op, event) => {
      const box = canvas.getBoundingClientRect();
      const x = Math.floor((event.clientX - box.left) * canvas.width / box.width);
      const y = Math.floor((event.clientY - box.top) * canvas.height / box.height);
      if (x >= 0 && x < canvas.width && y >= 0 && y < canvas.height) send(op, x, y);
    };
    canvas.addEventListener('click', event => point(1, event));
    canvas.addEventListener('wheel', event => {
      if (document.activeElement !== canvas || !event.deltaY || event.ctrlKey) return;
      event.preventDefault();
      point(event.deltaY > 0 ? 2 : 3, event);
    }, { passive: false });
    canvas.addEventListener('focus', () => { if (!busy) ready(); });
    canvas.addEventListener('blur', () => {
      keys.length = 0;
      if (!busy) ready();
    });
    canvas.addEventListener('keydown', event => {
      if (document.activeElement !== canvas || event.altKey || event.ctrlKey || event.metaKey || event.isComposing) return;
      if (event.key === 'Escape') return canvas.blur();
      if (event.key === 'Tab' && event.shiftKey) return;
      const code = { Enter: 5, Backspace: 6, Tab: 7 }[event.key];
      const key = code ? [code] : /^[ -~]$/.test(event.key) && [4, event.key.charCodeAt(0)];
      if (!key) return;
      event.preventDefault();
      if (event.repeat) return;
      if (!busy) send(...key);
      else if (keys.length < 12) keys.push(key);
      else status.textContent = 'Input queue full. Wait for the preview before typing more.';
    });
    controls.append(
      previewButton('approve', 'Refresh frame', () => send(0)),
      previewButton('approve', 'Reload page', () => send(8)),
      previewButton('approve', 'Scroll up', () => send(3, 480, 300)),
      previewButton('approve', 'Scroll down', () => send(2, 480, 300)));
    resetIdle();
    ready();
    return { controls, status };
  };
  const inspectPreview = async (row, pr) => {
    if (preview || !inbox?.previews || !currentInbox(inbox)) return;
    const active = inbox;
    const panel = document.createElement('div');
    panel.className = 'lc-stack lc-stack--related';
    panel.setAttribute('aria-live', 'polite');
    panel.textContent = 'Checking the exact source and review image…';
    row.append(panel);
    pullNote.textContent = '';
    pullButton.disabled = true;
    for (const button of pullList.querySelectorAll('button')) button.disabled = true;
    const review = { active, panel };
    preview = review;
    const current = () => preview === review && currentInbox(active);
    const fail = error => {
      if (current()) closePreview(error.message || 'Preview unavailable. Inspect again.');
    };
    const expire = () => closePreview('Confirmation expired. Inspect again.');
    const launch = async interactive => {
      if (!current() || !review.ticket) return;
      if (Date.now() >= review.deadline) return expire();
      clearTimeout(review.timer);
      const ticket = review.ticket;
      review.ticket = null;
      const heading = document.createElement('div');
      heading.className = 'lc-inline flex-wrap items-center justify-between gap-2';
      const stop = previewButton('revoke', interactive ? 'Stop VM' : 'Dismiss preview', () => closePreview());
      const label = interactive ? 'Untrusted interactive VM' : 'Untrusted screenshot';
      heading.append(badge(label, 'warning'), stop);
      panel.textContent = 'Capturing an offline preview in the VM…';
      if (interactive) {
        review.deadline = Date.now() + 300000;
        review.timer = setTimeout(() => { if (current()) closePreview('VM session expired. Inspect again.'); }, 300000);
        panel.replaceChildren(heading, 'Starting the offline VM…');
      }
      try {
        const accepted = session => {
          review.session = session;
          if (!current()) releasePreview(review);
        };
        const query = (interactive ? '?interact=' : '?capture=') + encodeURIComponent(ticket);
        const response = await pullJob(query, current, 240000, interactive ? { accepted } : {});
        if (!current()) return;
        if (interactive && Date.now() >= review.deadline) return closePreview('VM session expired. Inspect again.');
        const canvas = document.createElement('canvas');
        canvas.width = 960;
        canvas.height = 600;
        canvas.className = 'max-w-full';
        canvas.setAttribute('aria-label', label + ' of pull request #' + pr.number);
        await drawFrame(canvas, response, current);
        if (!current()) return;
        const frame = document.createElement('div');
        frame.className = 'overflow-auto';
        frame.append(canvas);
        panel.replaceChildren(heading, 'Commit ' + pr.head_sha);
        if (interactive) {
          // Focus changes the hint before a click. Keep it below the
          // canvas so wrapping text cannot shift the target on phones.
          const { controls, status } = interactiveControls(review, canvas, current, fail);
          panel.append(previewLine('Offline · 5 minutes maximum · Stops after 60 seconds idle. Never enter secrets.'),
            controls, frame, status);
        } else panel.append(frame);
      } catch (error) { fail(error); }
    };
    try {
      const response = await pullJob('?inspect=' + pr.number + '&head=' + encodeURIComponent(pr.head_sha), current, 240000);
      if (!current()) return;
      const data = await response.json();
      if (!current()) return;
      review.ticket = data.ticket;
      if (!review.ticket || data.repository !== active.repository || data.number !== pr.number
          || data.head_sha !== pr.head_sha || data.base_sha !== pr.base_sha || data.base !== pr.base) {
        return closePreview('Pull request changed. Refresh before inspecting again.');
      }
      const hashes = ['source', 'image', 'kernel'];
      if (!hashes.every(key => /^[0-9a-f]{64}$/.test(data[key + '_sha256']))
          || ![data.author, data.reviewer, data.files].every(Number.isSafeInteger)) {
        return closePreview('Incomplete review details. Inspect again.');
      }
      const details = document.createElement('details');
      const summary = document.createElement('summary');
      summary.textContent = 'Verify SHA-256 hashes';
      details.append(summary);
      for (const key of hashes) {
        details.append(previewLine(key + ' · ' + data[key + '_sha256']));
      }
      const actions = document.createElement('div');
      actions.className = 'lc-inline flex-wrap gap-2';
      actions.append(previewButton('approve', 'Capture in VM', () => launch(false)));
      const limits = previewLine('Run untrusted code offline with 2 vCPUs and 4 GiB of memory. Capture takes up to 65 seconds. Confirm within 60 seconds.');
      if (active.checks) limits.append(' Starting either preview sends its status to GitHub Checks on this commit.');
      if (data.interactive === true) {
        limits.append(' Interactive VMs stop after 5 minutes or 60 seconds idle. Never enter secrets.');
        actions.append(previewButton('approve', 'Start interactive VM', () => launch(true)));
      }
      actions.append(previewButton('revoke', 'Cancel', () => closePreview('Preview cancelled.')));
      panel.replaceChildren(
        previewLine(data.repository + ' #' + pr.number + ' · ' + data.files + ' files'),
        previewLine('Commit ' + data.head_sha), previewLine('Base ' + data.base + ' · ' + data.base_sha),
        previewLine('Reviewer ID ' + data.reviewer + ' · Author ID ' + data.author),
        details, limits, actions);
      review.deadline = Date.now() + 60000;
      review.timer = setTimeout(expire, 60000);
    } catch (error) { fail(error); }
  };
  const pullRow = pr => {
    const node = clone('row-linked');
    const link = node.querySelector('[data-slot=list-item-link]');
    link.textContent = '#' + pr.number + ' ' + pr.title;
    link.href = 'https://github.com/' + inbox.repository + '/pull/' + pr.number;
    link.target = '_blank';
    link.rel = 'noopener noreferrer';
    const subtitle = node.querySelector('[data-slot=list-item-subtitle]');
    subtitle.textContent = [pr.author ? '@' + pr.author : 'Unknown author',
      pr.base + ' ' + pr.base_sha.slice(0, 8) + ' ← ' + pr.head_sha.slice(0, 8)].join(' · ');
    const controls = node.querySelector('[data-slot=controls]');
    if (pr.source !== 'same') controls.append(badge(pr.source === 'fork' ? 'Fork' : 'Source unavailable', 'warning'));
    controls.append(badge(pr.draft ? 'Draft' : 'Open', 'default'));
    if (inbox.previews && pr.source === 'same' && pr.draft === false) {
      controls.append(previewButton('approve', 'Inspect preview', () => inspectPreview(node, pr)));
    }
    return node;
  };
  pullButton.addEventListener('click', async () => {
    const active = inbox;
    if (!active || pullButton.disabled) return;
    pullButton.disabled = true;
    clearPulls('Checking GitHub…');
    try {
      const response = await pullJob('', () => currentInbox(active), 24000);
      if (!currentInbox(active)) return;
      const data = await response.json();
      if (!currentInbox(active)) return;
      if (data.repository !== active.repository) return showInbox(null);
      pullList.querySelector('ul').replaceChildren(...data.pulls.map(pullRow));
      pullList.hidden = !data.pulls.length;
      const count = data.pulls.length;
      pullNote.textContent = (count ? 'Showing ' + count + (count === 1 ? ' request.' : ' requests by latest activity.') : 'No open pull requests.')
        + ' Checked at ' + new Date().toLocaleTimeString() + '.';
      expireInbox = setTimeout(() => clearPulls('Results expired. Refresh to check GitHub again.'), 300000);
    } catch (error) {
      if (currentInbox(active)) clearPulls(error.message || 'Could not refresh pull requests. Try again.');
    } finally {
      if (active === inbox) pullButton.disabled = false;
    }
  });
  window.addEventListener('pagehide', () => showInbox(null));
  window.addEventListener('storage', event => {
    if (event.key === 'parcela:session' || !event.key) showInbox(null);
  });

  let prefs;
  let saving = false;
  let requestID = 0;
  const toggles = ['badge', 'telemetry', 'updates'];
  const note = text => { $('settings-note').textContent = text; };
  const present = enabled => enabled ? 'Configured' : 'Off';
  const showSettings = data => {
    prefs = data;
    for (const key of toggles) $(key).checked = data[key];
    $('limit').value = data.environments ?? '';
    $('fields').disabled = !data.editable;
    $('preferences').hidden = false;
    note(data.editable ? '' : 'This account uses read-only configuration.');
    const {sharing, github} = data;
    $('network').replaceChildren(...facts([
      ['HTTPS listener', '127.0.0.1:' + data.proxy_port],
      ['Backend ports', data.backend_ports], ['Relay', present(data.relay)],
      ['Trust prompt', data.trust ? 'Enabled' : 'Off'],
      ['Domains', sharing.domains.join(', ') || 'None'], sharing.service ? ['Domain ingress', 'Tailscale Service'] : ['Domain port', sharing.domain_port],
      ['Browser pairing', present(sharing.pair_domains)], ['Share previews', present(sharing.previews)],
      ['LAN', present(sharing.lan)], ['Tailscale Serve', present(sharing.tailscale)],
      ['LAN names', sharing.lan_alias ? '*-' + sharing.lan_alias + '.local' : '*.local'],
      ['LAN address', sharing.lan_ip || 'Automatic'], ['Shared LAN relay', present(sharing.lan_relay)],
    ]));
    $('integration').replaceChildren(...facts([
      ['Repository', github.repository || 'None'], ['Reviewers', github.reviewers],
      ['Approved authors', github.preview_authors], ['Review credential', present(github.credential)], ['GitHub App inbox', present(github.app_inbox)],
      ['VM image', present(github.image)], ['GitHub App checks', present(github.reporting_enabled)],
    ]));
  };
  const loadSettings = async () => {
    if (saving) return;
    const id = ++requestID;
    $('preferences').hidden = true;
    note('Reading account settings…');
    try {
      const result = await request('/api/settings', {cache:'no-store',signal:AbortSignal.timeout(5000)});
      if (!result.ok) throw new Error();
      const data = await result.json();
      if (id === requestID) showSettings(data);
    } catch {
      if (id === requestID) note('Could not read settings. Check your session and refresh.');
    }
  };
  $('reset').onclick = () => loadSettings();
  $('save').onclick = async () => {
    if (!prefs?.editable || saving || !$('limit').reportValidity()) return;
    const values = {revision:prefs.revision, environments:$('limit').value === '' ? null : $('limit').valueAsNumber};
    for (const key of toggles) values[key] = $(key).checked;
    const id = ++requestID;
    saving = true;
    $('fields').disabled = true;
    note('Saving…');
    try {
      const result = await request('/api/settings', {
        method:'POST', signal:AbortSignal.timeout(8000),
        headers:{'X-Parcela-Action':'1', 'X-Parcela-Settings':JSON.stringify(values)},
      });
      const data = await result.json();
      if (id !== requestID) return;
      if (result.status === 409) {
        note('Settings changed elsewhere. Choose Reset to load the latest values before editing.');
      } else if (!result.ok) note(data.error || 'Could not save settings.');
      else {
        showSettings(data);
        note('Settings saved.');
      }
    } catch {
      if (id === requestID) note('Could not confirm the save. Refresh to check the current values.');
    } finally {
      saving = false;
      $('fields').disabled = !prefs?.editable;
    }
  };
  const forgetSettings = () => {
    requestID++;
    prefs = null;
    $('preferences').hidden = true;
    $('fields').disabled = true;
    $('chooser').close();
  };
  const navigate = () => {
    const pages = [...document.querySelectorAll('[data-page]')];
    const selected = pages.find(link => link.hash === location.hash) || pages[0];
    if (view !== selected.dataset.page) window.scrollTo(0, 0);
    view = selected.dataset.page;
    for (const page of pages) {
      if (page === selected) page.setAttribute('aria-current', 'page');
      else page.removeAttribute('aria-current');
    }
    for (const section of document.querySelectorAll('[data-view]')) section.hidden = section.dataset.view !== view;
    $('title').textContent = selected.textContent.trim();
    document.title = $('title').textContent + ' · Parcela';
    if (view === 'settings') loadSettings();
    if (view !== 'reviews' && preview) closePreview();
    draw();
  };
  window.addEventListener('hashchange', navigate);
  window.addEventListener('storage', event => {
    if (event.key && event.key !== 'parcela:session') return;
    forgetSettings();
    if (view === 'settings') loadSettings();
    refresh();
  });
  const find = () => {
    const focus = () => { $('filter').focus(); $('filter').select(); };
    if (view === 'routes') { $('route-query').focus(); $('route-query').select(); }
    else if (view === 'environments') focus();
    else {
      window.addEventListener('hashchange', focus, {once:true});
      location.hash = '/environments';
    }
  };
  $('find').onclick = find;
  document.addEventListener('keydown', event => {
    if (event.defaultPrevented || event.target.closest('input,textarea,select,canvas,dialog,[contenteditable]')) return;
    if (event.key !== '/' || event.altKey || event.ctrlKey || event.metaKey) return;
    event.preventDefault();
    find();
  });
  $('clear').onclick = () => resetFilters();
  for (const key of ['scope','sort','state']) $(key).onchange = () => {
    if (requestedHost) {
      requestedHost = null;
      $('filter').value = '';
      history.replaceState(null, '', location.pathname);
    }
    draw();
  };
  $('refresh').onclick = async () => {
    $('refresh').disabled = true;
    try {
      await Promise.all([refresh(), view === 'settings' && loadSettings()]);
    } finally {
      $('refresh').disabled = false;
    }
  };

  const health = () => {
    const stale = checked && Date.now() - checked > STALE_MS;
    $('health').textContent = problem || (stale ? 'Status may be out of date.' : '');
    $('health').hidden = !problem && !stale && Boolean(checked);
  };

  const refresh = async () => {
    try {
      const [status, listed, paired, policy] = await Promise.all(['/api/status', '/_parcela/environments', '/_parcela/devices', '/_parcela/pulls'].map(async path => {
        const response = await request(path, { cache: 'no-store', signal: AbortSignal.timeout(5000) });
        if (response.status === 401) throw new Error('signed out');
        if (!response.ok && path === '/_parcela/pulls') return null;
        if (!response.ok) throw new Error(path);
        return response.json();
      }));
      const rows = new Map(listed.environments.map(row => [row.key, row]));
      environments = status.environments.map(environment => {
        const { action = null, manageable = false } = rows.get(environment.id) || {};
        return { ...environment, action, manageable };
      });
      showInbox(policy);
      devices = paired.devices;
      problem = status.error ? 'Could not read the environments.' : null;
      if (status.checked_at_unix_ms) checked = status.checked_at_unix_ms;
    } catch (error) {
      showInbox(null);
      if (error.message === 'signed out') {
        forgetSettings();
        environments = [];
        devices = [];
        deviceNotice('');
        problem = 'Run parcela ui in a terminal and open its private link to sign in.';
      } else problem = 'Could not reach Parcela. Retrying.';
    }
    draw();
    drawDevices();
    health();
  };

  $('filter').addEventListener('input', () => {
    if (requestedHost) {
      requestedHost = null;
      history.replaceState(null, '', location.pathname + location.search);
    }
    draw();
  });
  $('stopped').querySelector('summary').addEventListener('click', () => {
    showStopped = !$('stopped').open;
    try { localStorage.setItem('parcela:stopped', showStopped ? 'open' : 'closed'); } catch { /* A convenience only. */ }
  });
  navigate();
  refresh();
  setInterval(refresh, 2000);
})();
