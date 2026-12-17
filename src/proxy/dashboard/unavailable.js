// Shown while nothing serves this name. Starting is always a click, never a page load.
(() => {
  const $ = id => document.getElementById(id);
  $('all').href = '__PARCELA_DASHBOARD__/';
  $('dashboard').href = '__PARCELA_DASHBOARD__/#worktree=' + location.hostname;
  let failure = null;
  let pending = false;

  const request = (path, options = {}) => fetch(path, {
    ...options, redirect: 'error', credentials: 'omit', cache: 'no-store',
    signal: AbortSignal.timeout(5000),
    headers: { ...options.headers, Authorization: 'Bearer ' + localStorage.getItem('parcela:session') },
  });
  const show = (dot, text) => {
    $('dot').className = dot;
    $('status').textContent = text;
  };

  const act = async (key, name) => {
    if (pending) return;
    pending = true;
    failure = null;
    $('action').disabled = true;
    show('busy', 'Starting…');
    try {
      const response = await request(`/_parcela/environments/${encodeURIComponent(key)}/${name}`, { method: 'POST', headers: { 'X-Parcela-Action': '1' } });
      if (!response.ok) failure = (await response.text()).trim();
    } catch {
      failure = 'Could not reach Parcela.';
    } finally {
      pending = false;
    }
  };

  const dashboard = () => {
    $('dashboard').hidden = false;
    $('action').hidden = $('logs').hidden = $('all').hidden = true;
    $('name').textContent = location.hostname;
    document.title = location.hostname + ' · Parcela';
    show('', 'Start the worktree in the dashboard. Leave this tab open to return to your page automatically.');
  };

  const refresh = async () => {
    // Poll only a reserved path. Caddy sends 204 for a live lease, even
    // when the app does not support HEAD or the requested page returns 503.
    const probe = await fetch('/_parcela/unavailable', {
      method: 'HEAD', credentials: 'omit', cache: 'no-store',
      redirect: 'error', signal: AbortSignal.timeout(5000),
    });
    if (probe.status === 204) {
      if (location.pathname.startsWith('/_parcela/')) location.replace('/');
      else location.reload();
      return;
    }
    if (pending) return;
    if (!localStorage.getItem('parcela:session')) return dashboard();
    const response = await request('/_parcela/environments');
    if (response.status === 401) return dashboard();
    if (!response.ok) throw new Error();
    const environment = (await response.json()).environments.find(row => row.current);
    if (pending) return;
    $('dashboard').hidden = true;
    $('all').hidden = false;
    if (!environment) {
      $('action').hidden = $('logs').hidden = true;
      show('', 'This name is not registered.');
      return;
    }
    $('name').textContent = document.title = `${environment.project} · ${environment.name}`;
    $('logs').hidden = !environment.processes.length;

    const running = environment.action?.state === 'running';
    const stopped = environment.state === 'stopped' || environment.state === 'not started';
    const adrift = environment.state === 'interrupted' || environment.state === 'unknown';
    const name = stopped || adrift ? 'start' : 'restart';
    const missing = environment.source_exists === false;
    $('action').hidden = !environment.manageable || missing;
    $('action').disabled = running;
    $('action').textContent = name === 'start' ? 'Start' : 'Restart';
    $('action').onclick = () => act(environment.key, name);

    if (missing) show('failed', 'Checkout missing. Check whether it was moved or removed.');
    else if (running) show('busy', environment.action.name === 'stop' ? 'Stopping…' : 'Starting…');
    else if (failure) show('failed', failure);
    else if (environment.action?.state === 'failed') show('failed', `${environment.action.name} failed: ${environment.action.message || 'see logs'}`);
    else if (environment.state === 'ready') show('busy', 'Waiting for the service route…');
    else if (stopped) show('', 'Stopped');
    else if (adrift) show('failed', 'Parcela lost track of this run. Start takes it back.');
    else show('busy', `Not ready: ${environment.state}`);
  };

  const poll = async () => {
    try {
      await refresh();
    } catch {
      $('action').hidden = true;
      show('failed', 'Could not reach Parcela. Retrying…');
    }
    setTimeout(poll, 1000);
  };
  poll();
})();
