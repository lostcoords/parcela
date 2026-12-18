(() => {
  'use strict';
  const request = (path, options = {}) => fetch(path, {
    ...options, redirect: 'error', credentials: 'omit',
    headers: { ...options.headers, Authorization: 'Bearer ' + localStorage.getItem('parcela:session') },
  });
  const $ = id => document.getElementById(id);
  const ESCAPE = String.fromCharCode(27);
  const CODES = new RegExp(`${ESCAPE}\\[([0-9;:]*)([A-Za-z])`);
  const ALL_CODES = new RegExp(`${ESCAPE}\\[[0-9;:]*[A-Za-z]`, 'g');
  const PALETTE = {
    30: 'var(--muted-foreground)', 31: 'var(--destructive)', 32: 'var(--success)',
    33: 'var(--warning)', 34: 'light-dark(#254bb4, #7ba7f0)', 35: 'light-dark(#7937a6, #c792ea)',
    36: 'light-dark(#006675, #5fc3d6)', 37: 'var(--foreground)',
  };
  const TONES = { ready: 'success', stopped: 'default', 'not started': 'default', unhealthy: 'destructive' };
  const params = new URLSearchParams(location.search);
  const environment = params.get('environment');
  let process = params.get('process');
  let lines = [];
  let pending = null;

  const restart = $('restart');
  const notice = $('notice');
  restart.onclick = async () => {
    const target = process;
    restart.disabled = true;
    notice.textContent = 'Requesting restart…';
    try {
      const url = `/_parcela/environments/${encodeURIComponent(environment)}/restart-service?service=${encodeURIComponent(target)}`;
      const response = await request(url, { method: 'POST', headers: { 'X-Parcela-Action': '1' } });
      if (!response.ok) throw new Error();
      if (process === target) load();
    } catch {
      if (process === target) notice.textContent = 'Restart unavailable. Check the environment.';
    }
  };

  const severity = line => /\b(ERROR|FATAL|Exception|Traceback|panicked)\b/.test(line) ? 'text-destructive' : /\bWARN(ING)?\b/.test(line) ? 'text-warning' : '';

  // Programs color their own output with ANSI escapes. 256-color and truecolor are left out.
  const render = text => {
    const node = document.createElement('div');
    node.className = severity(text.replace(ALL_CODES, ''));
    const pieces = text.split(new RegExp(CODES.source));
    let color = null;
    let bold = false;
    for (let index = 0; index < pieces.length; index += 3) {
      if (pieces[index]) {
        const span = document.createElement('span');
        span.textContent = pieces[index];
        if (color) span.style.color = color;
        if (bold) span.style.fontWeight = '700';
        node.append(span);
      }
      if (pieces[index + 2] !== 'm') continue;
      const params = (pieces[index + 1] || '0').split(';');
      for (let at = 0; at < params.length; at++) {
        const [code, ...sub] = params[at].split(':').map(Number);
        if (code === 38 || code === 48 || code === 58) {
          if (!sub.length) at += params[at + 1] === '5' ? 2 : params[at + 1] === '2' ? 4 : 0;
          continue;
        }
        if (code === 0) { color = null; bold = false; }
        else if (code === 1) bold = true;
        else if (code === 22) bold = false;
        else if (code === 39) color = null;
        else if (PALETTE[code % 60]) color = PALETTE[code % 60];
      }
    }
    return node;
  };

  const say = (text, tone = 'text-muted-foreground') => {
    const node = document.createElement('div');
    node.className = tone;
    node.textContent = text;
    $('output').replaceChildren(node);
  };

  const draw = () => {
    const output = $('output');
    const following = output.scrollHeight - output.scrollTop - output.clientHeight < 40;
    const needle = $('filter').value.trim().toLowerCase();
    const shown = needle ? lines.filter(text => text.replace(ALL_CODES, '').toLowerCase().includes(needle)) : lines;
    if (shown.length) output.replaceChildren(...shown.map(render));
    else say(needle ? 'No lines match.' : 'No logs yet.');
    if (following) output.scrollTop = output.scrollHeight;
  };

  const processes = names => {
    $('processes').replaceChildren(...names.map(name => {
      const node = $('process').content.firstElementChild.cloneNode(true);
      node.textContent = name;
      node.setAttribute('aria-pressed', String(name === process));
      node.addEventListener('click', () => {
        if (name === process) return;
        pending = null;
        restart.hidden = true;
        notice.textContent = '';
        process = name;
        processes(names);
        lines = [];
        say('Loading logs…');
        load();
      });
      return node;
    }));
  };

  const load = async () => {
    if (pending) return;
    const signal = AbortSignal.timeout(5000);
    pending = signal;
    const query = new URLSearchParams({ environment, lines: '1000' });
    if (process) query.set('process', process);
    try {
      const response = await request(`/_parcela/logs?${query}`, { cache: 'no-store', signal });
      if (pending !== signal) return;
      if (response.status === 401) {
        restart.hidden = true;
        lines = [];
        return say('Run parcela ui and open its private link to sign in.', 'text-destructive');
      }
      if (!response.ok) throw new Error(await response.text());
      const result = await response.json();
      if (pending !== signal) return;
      process = result.process;
      restart.lastChild.textContent = `Restart ${process}`;
      restart.hidden = !result.restartable;
      restart.disabled = !!result.busy;
      notice.textContent = result.notice || '';
      processes(result.processes);
      if (result.lines.length && result.lines.join('\n') === lines.join('\n')) return;
      lines = result.lines;
      draw();
    } catch {
      if (pending !== signal) return;
      lines = [];
      restart.hidden = true;
      say('Could not read logs. Retrying.', 'text-destructive');
    } finally {
      if (pending === signal) pending = null;
    }
  };

  const describe = async () => {
    try {
      const response = await request('/_parcela/environments', { cache: 'no-store', signal: AbortSignal.timeout(5000) });
      const found = (await response.json()).environments.find(row => row.key === environment);
      if (!found) return;
      const title = `${found.project} · ${found.name}`;
      $('title').textContent = title;
      document.title = `${title} logs`;
      const badge = $(`badge-${TONES[found.state] || 'warning'}`).content.firstElementChild.cloneNode(true);
      badge.textContent = found.state;
      $('state').replaceChildren(badge);
    } catch { /* The next poll tries again. */ }
  };

  $('filter').addEventListener('input', draw);
  $('wrap').addEventListener('click', () => {
    const on = $('wrap').getAttribute('aria-pressed') !== 'true';
    $('wrap').setAttribute('aria-pressed', String(on));
    $('output').classList.toggle('whitespace-pre-wrap', on);
    $('output').classList.toggle('break-words', on);
  });
  if (!environment) { say('No environment chosen.', 'text-destructive'); return; }
  load();
  describe();
  setInterval(load, 1500);
  setInterval(describe, 5000);
})();
