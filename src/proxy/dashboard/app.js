(() => {
  'use strict';
  const request = (path, options = {}) => fetch(path, {
    ...options, redirect: 'error', credentials: 'omit',
    headers: { ...options.headers, Authorization: 'Bearer ' + localStorage.getItem('parcela:session') },
  });
  const $ = id => document.getElementById(id);
  const STALE_MS = 15000;
  const TONES = { ready: 'success', stopped: 'default', 'not started': 'default', failed: 'destructive', unhealthy: 'destructive' };
  const NOTES = {
    interrupted: 'Parcela lost track of this run. Start takes it back.',
    unknown: 'Parcela can’t reach this run. Start takes it back.',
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
  const resting = environment => environment.state === 'stopped' || environment.state === 'not started';
  // The reason, without the path to a log the Logs button already opens.
  const failure = environment => refused[environment.id]
    || (environment.action?.state === 'failed'
      ? `${environment.action.name} failed: ${(environment.action.message || 'see logs').replace(/^parcela: /, '').replace(/;?\s*full log: \S+/, '')}`
      : null);
  const quiet = environment => resting(environment) && !acting(environment) && !failure(environment);
  // What needs a person first, then what is changing, then what is running.
  const rank = environment => {
    if (failure(environment) || NOTES[environment.state] || environment.state === 'unhealthy') return 0;
    if (acting(environment) || environment.state !== 'ready') return 1;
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
    return environment.services.map(service => {
      const label = several ? `Open ${service.name}` : 'Open';
      const node = named(clone(several ? 'open-service' : 'open'), label, `open:${service.name}`);
      node.href = service.url;
      if (several) node.querySelector('[data-slot=service]').textContent = service.name;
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
    const nodes = openers(environment);
    if (!environment.id || !environment.manageable) return nodes;
    const button = (name, label) => {
      const node = named(clone(name), label, name);
      node.disabled = acting(environment);
      node.addEventListener('click', () => act(environment, name));
      return node;
    };
    if (environment.git && environment.source_exists !== false) {
      const worktree = named(clone('worktree'), 'New worktree', 'worktree');
      worktree.href = '/worktrees/new?environment=' + encodeURIComponent(environment.id) + '&git=1';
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
    if (environment.source_exists === false) {
      if (!resting(environment)) nodes.push(button('stop', 'Stop'));
    } else if (resting(environment)) nodes.push(button('start', 'Start'));
    else if (NOTES[environment.state]) nodes.push(button('start', 'Start'), button('stop', 'Stop'));
    else nodes.push(button('restart', 'Restart'), button('stop', 'Stop'));
    return nodes;
  };

  const status = environment => {
    if (acting(environment)) return badge(environment.action.name === 'stop' ? 'stopping' : 'starting', 'warning');
    return badge(environment.state, TONES[environment.state] || 'warning');
  };

  const row = environment => {
    // A row with logs links its name there, and a click anywhere else in the row follows it.
    const href = logsAt(environment);
    const node = clone(href ? 'row-linked' : 'row');
    node.dataset.environment = environment.id || `${environment.project}/${environment.name}`;
    const title = node.querySelector('[data-slot=list-item-link]') || node.querySelector('[data-slot=list-item-title]');
    title.textContent = environment.name;
    if (href) title.href = href;
    const processes = environment.processes.length;
    const subtitle = [environment.git, environment.url?.replace(/^https:\/\//, ''), processes ? `${processes} process${processes === 1 ? '' : 'es'}` : null, environment.state === 'not started' ? 'run parcela up there to register it' : null].filter(Boolean).join(' · ');
    const line = node.querySelector('[data-slot=list-item-subtitle]');
    if (subtitle) line.textContent = subtitle;
    else line.remove();
    const message = failure(environment);
    const note = acting(environment) ? null
      : environment.source_exists === false ? 'Checkout missing. Check whether it was moved or removed.'
      : requestedHost && environment.manageable && resting(environment)
        ? 'Start this checkout to open ' + requestedHost + ' in the original tab.'
      : NOTES[environment.state];
    if (message || note) {
      const text = clone(message ? 'problem' : 'note');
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
    node.querySelector('[data-slot=controls]').append(status(environment), ...controls(environment));
    return node;
  };

  const projects = rows => {
    const grouped = new Map();
    for (const environment of [...rows].sort((a, b) => rank(a) - rank(b) || a.project.localeCompare(b.project))) {
      if (!grouped.has(environment.project)) grouped.set(environment.project, []);
      grouped.get(environment.project).push(environment);
    }
    return [...grouped].map(([name, members]) => {
      const node = clone('project');
      node.querySelector('h2').textContent = name;
      node.querySelector('ul').append(...members.sort(compare).map(row));
      return node;
    });
  };

  // A stopped app can ask us to show a hostname, never to start it.
  // Resolve against registered service URLs, including secondary services.
  let requestedHost = /^#worktree=([a-z0-9.-]+\.localhost)$/.exec(location.hash)?.[1];
  if (requestedHost) $('filter').value = requestedHost;
  const draw = () => {
    const term = $('filter').value.trim().toLowerCase();
    const rows = requestedHost ? environments.filter(environment =>
      environment.id && environment.state !== 'not started'
      && environment.services.some(service => new URL(service.url).hostname === requestedHost))
      : environments.filter(environment => `${environment.project} ${environment.name} ${environment.state} ${environment.git || ''}`.toLowerCase().includes(term));
    const signature = JSON.stringify([term, rows, refused]);
    if (signature === drawn) return;
    drawn = signature;
    const focused = document.activeElement?.closest?.('[data-environment]')?.dataset.environment;
    const control = document.activeElement?.dataset?.control;
    const active = rows.filter(environment => !quiet(environment));
    const stopped = rows.filter(quiet);
    const nodes = projects(active);
    if (!rows.length && checked) {
      const empty = clone('empty');
      empty.textContent = term ? 'No environments match.' : 'No environments yet. Run `parcela up` in a project.';
      nodes.push(empty);
    }
    $('environments').replaceChildren(...nodes);
    $('environments').hidden = !nodes.length;
    $('stopped').hidden = !stopped.length;
    $('stopped-count').textContent = `${stopped.length} stopped`;
    $('stopped-list').replaceChildren(...projects(stopped));
    $('stopped').open = Boolean(term) || !active.length || showStopped;
    if (focused && control) {
      for (const node of document.querySelectorAll('[data-environment]')) {
        if (node.dataset.environment === focused) node.querySelector(`[data-control="${CSS.escape(control)}"]`)?.focus();
      }
    }
    const ready = environments.filter(environment => environment.state === 'ready').length;
    $('summary').replaceChildren(...(checked ? [badge(`${ready} ready`, ready ? 'success' : 'default')] : []));
  };

  // Devices that asked to open paired shares: approving one lets it in, from here or `parcela devices`.
  let devices = [];
  let deviceProblem = null;
  const STANDING = { pending: ['waiting', 'warning'], approved: ['paired', 'success'] };
  const decide = async (device, decision) => {
    deviceProblem = null;
    try {
      const response = await request(`/_parcela/devices/${encodeURIComponent(device.id)}/${decision}`, { method: 'POST', headers: { 'X-Parcela-Action': '1' } });
      if (!response.ok) deviceProblem = (await response.text()).trim();
    } catch {
      deviceProblem = 'Could not reach Parcela.';
    }
    refresh();
  };
  const drawDevices = () => {
    const signature = JSON.stringify([devices, deviceProblem]);
    if (signature === drawnDevices) return;
    drawnDevices = signature;
    const order = { pending: 0, approved: 1 };
    const rows = [...devices].sort((a, b) => order[a.standing] - order[b.standing] || b.requested_at_unix_ms - a.requested_at_unix_ms).map(device => {
      const node = clone('row');
      node.dataset.device = device.id;
      node.querySelector('[data-slot=list-item-title]').textContent = device.user_agent || 'Unknown device';
      node.querySelector('[data-slot=list-item-subtitle]').textContent = [device.host, device.address, device.id].filter(Boolean).join(' · ');
      const [label, tone] = STANDING[device.standing] || [device.standing, 'default'];
      const buttons = (device.standing === 'pending' ? ['approve'] : ['revoke']).map(decision => {
        const button = clone(decision);
        button.addEventListener('click', () => decide(device, decision));
        return button;
      });
      node.querySelector('[data-slot=controls]').append(badge(label, tone), ...buttons);
      return node;
    });
    const section = clone('project');
    section.querySelector('h2').textContent = 'Browser approvals';
    section.querySelector('ul').append(...rows);
    const nodes = [section];
    if (deviceProblem) {
      const text = clone('problem');
      text.textContent = deviceProblem;
      nodes.push(text);
    }
    $('devices').replaceChildren(...nodes);
    $('devices').hidden = !devices.length;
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
    if (inbox && inbox.session === session && inbox.repository === repository
        && inbox.revision === policy?.revision && inbox.previews === previews) return;
    inbox = repository && session ? { session, repository, previews, revision: policy.revision } : null;
    $('pulls').hidden = !inbox;
    $('pulls-heading').textContent = inbox ? 'Pull requests · ' + repository : 'Pull requests';
    pullButton.disabled = false;
    clearPulls(inbox ? 'Refresh to see up to 20 recently updated open pull requests.' : '');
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
      const response = await pullJob('', () => currentInbox(active), 18000);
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
        environments = [];
        devices = [];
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
  refresh();
  setInterval(refresh, 2000);
})();
