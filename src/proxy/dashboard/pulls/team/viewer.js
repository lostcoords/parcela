// Static viewer. No HTML, links, scripts or browser protocol supplied by a guest.
'use strict';
const content = document.querySelector('#content');
const statusLine = document.querySelector('#notice');
const title = document.querySelector('h1');
const auth = document.querySelector('#auth');
const number = Number(location.pathname.match(/\/pull\/(\d+)$/)?.[1] || 0);
let signedIn = false;
let busy = false;
let active;
let timer;

function el(tag, text) {
  const node = document.createElement(tag);
  node.textContent = text;
  return node;
}

async function api(path, method = 'GET', packet) {
  const headers = { 'X-Parcela-Review': '1' };
  if (packet) headers['X-Parcela-Input'] = packet.join(',');
  const res = await fetch(path, { method, headers, redirect: 'error', cache: 'no-store' });
  if (res.status === 401) {
    signedIn = false;
    auth.hidden = false;
    auth.textContent = 'Sign in with GitHub';
    title.textContent = 'Team reviews';
    content.replaceChildren();
    active = null;
    throw new Error('Sign in with an account that has repository access.');
  }
  if (res.headers.get('Content-Type') === 'application/octet-stream') {
    const bytes = await res.arrayBuffer();
    if (bytes.byteLength !== 960 * 600 * 4) throw new Error('Unexpected frame size.');
    return new ImageData(new Uint8ClampedArray(bytes), 960, 600);
  }
  const data = await res.json();
  if (!res.ok) throw new Error(data.error || 'Request failed.');
  return data;
}

function button(text, fn, primary = false) {
  const b = el('button', text);
  b.onclick = () => perform(fn);
  if (primary) b.className = 'primary';
  return b;
}

async function perform(fn) {
  if (busy) return;
  busy = true;
  try {
    await fn();
  } catch (e) {
    statusLine.textContent = e.message;
    if (signedIn) {
      content.replaceChildren(button('Back to queue', refresh));
      if (active) content.append(button('Stop VM', stop));
    }
  } finally { busy = false; }
}

auth.onclick = async () => {
  try {
    if (signedIn) {
      await api('/logout', 'POST');
      location.replace('/');
    } else {
      const result = await api('/login/' + number, 'POST');
      location.assign(result.url);
    }
  } catch { statusLine.textContent = 'Authentication unavailable. Reload and try again.'; }
};

async function job(path, packet, start) {
  let data = await api(path, 'POST', packet);
  if (start && data.job) active = { base: start, id: data.job, seq: 1 };
  while (data.job) {
    await new Promise(resolve => setTimeout(resolve, 900));
    data = await api(path.split('?')[0] + '?job=' + data.job);
  }
  return data;
}

async function refresh() {
  clearTimeout(timer);
  if (active) await stop();
  const data = await api('/api');
  signedIn = true;
  auth.textContent = 'Sign out';
  auth.hidden = false;
  title.textContent = data.repository;
  statusLine.textContent = 'Signed in as GitHub user ' + data.viewer + '. Only a confirmed reviewer can launch a VM.';
  content.replaceChildren(button('Refresh queue', refresh));
  let count = 0;
  for (const pr of data.pulls) {
    const path = '/' + data.repository + '/pull/' + pr.number;
    if (location.pathname !== '/' && location.pathname !== path) continue;
    count++;
    const base = '/api/' + pr.number + '?';
    const row = el('article', '');
    const info = el('div', '');
    const link = el('a', '#' + pr.number + '  ' + pr.title);
    link.href = path;
    info.append(link, el('small', [pr.author, pr.head_sha.slice(0, 10), pr.base, pr.busy ? 'Active' : '', pr.requested ? 'Requested by ' + pr.requested : ''].filter(Boolean).join(' · ')));
    row.append(info);
    if (!pr.draft && pr.source === 'same') {
      if (pr.observe) row.append(button('View frame', () => observe(base, pr.observe)));
      else if (pr.own_request) row.append(button('Withdraw request', async () => {
        await api(base + 'withdraw=' + pr.request_id, 'POST');
        await refresh();
      }));
      else if (pr.requested) row.append(button('Deny request', async () => {
        await api(base + 'deny=' + pr.request_id, 'POST');
        await refresh();
      }));
      else row.append(button('Request access', async () => {
        await api(base + 'request=' + pr.head_sha, 'POST');
        await refresh();
        statusLine.textContent = 'Access requested. Refresh after the reviewer grants access.';
      }));
      if (data.reviewer && !pr.busy) row.append(button('Inspect approval', () => inspect(base, pr), true));
    } else row.append(el('small', 'Ineligible'));
    content.append(row);
  }
  if (!count) content.append(el('p', 'No matching open pull requests in the queue.'));
}

async function inspect(base, pr) {
  statusLine.textContent = 'Checking the approval, source and trusted image…';
  const plan = await job(base + 'inspect=' + pr.number + '&head=' + pr.head_sha);
  const details = ['repository','number','reviewer','author','review_id','base','base_sha','head_sha','tree','files','source_sha256','kernel_sha256','image_sha256'];
  statusLine.textContent = 'Verify the exact revision and image before confirming. This ticket expires in 60 seconds.';
  content.replaceChildren(el('pre', details.map(k => k + '  ' + plan[k]).join('\n')),
    button('Launch offline VM', async () => {
      statusLine.textContent = 'Starting the disposable VM…';
      const frame = await job(base + 'interact=' + plan.ticket, null, base);
      show(frame, base, pr.number);
    }, true),
    button('Cancel', async () => { await api(base + 'cancel=' + plan.ticket, 'POST'); await refresh(); }));
}

async function stop() {
  const run = active;
  active = null;
  clearTimeout(timer);
  content.replaceChildren();
  if (run) await api(run.base + 'stop=' + run.id, 'POST').catch(() => {});
}

function canvasFor(image) {
  clearTimeout(timer);
  const canvas = el('canvas', '');
  canvas.width = 960;
  canvas.height = 600;
  canvas.getContext('2d').putImageData(image, 0, 0);
  content.replaceChildren(canvas);
  return canvas;
}

async function observe(base, id) {
  canvasFor(await api(base + 'observe=' + id));
  statusLine.textContent = 'Read-only frame. The reviewer controls the browser.';
  content.append(button('Get latest frame', () => observe(base, id)), button('Back to queue', refresh));
  timer = setTimeout(() => content.replaceChildren(button('Back to queue', refresh)), 30000);
}

function show(image, base, pr) {
  const canvas = canvasFor(image);
  const run = active;
  canvas.tabIndex = 0;
  statusLine.textContent = 'Offline guest · Never enter secrets. Click to control, Escape to release. Only one action at a time.';
  const send = (op, x=0, y=0) => perform(async () => {
    statusLine.textContent = 'Waiting for the guest…';
    const frame = await job(base + 'input=' + run.id + '&seq=' + run.seq++, [op,x,y]);
    if (run === active) show(frame, base, pr);
    if (document.activeElement === document.body) document.querySelector('canvas')?.focus({preventScroll:true});
  });
  canvas.onclick = e => send(1, Math.floor(960*e.offsetX/canvas.clientWidth), Math.floor(600*e.offsetY/canvas.clientHeight));
  canvas.onkeydown = e => {
    if (e.key === 'Escape') return canvas.blur();
    if (e.ctrlKey || e.metaKey || e.altKey || e.shiftKey && e.key === 'Tab') return;
    const op = {Enter:5,Backspace:6,Tab:7}[e.key];
    if (op || /^[ -~]$/.test(e.key)) {
      e.preventDefault();
      if (!e.repeat) op ? send(op) : send(4,e.key.charCodeAt(0));
    }
  };
  content.append(button('Refresh frame', () => {}), button('Stop VM', refresh));
  canvas.nextElementSibling.onclick = () => send(0);
  for (const [label, op] of [['Scroll up',3],['Scroll down',2],['Reload',8]]) {
    const b = el('button',label);
    b.onclick = () => op === 8 ? send(op) : send(op,480,300);
    content.append(b);
  }
  const access = el('div', '');
  const showAccess = async () => {
    const {pulls} = await api('/api');
    const row = pulls.find(p => p.number === pr);
    access.replaceChildren();
    if (!row) { await refresh(); return; }
    const decide = (label, query) => button(label, async () => {
      await api(base + query, 'POST');
      await showAccess();
    });
    if (row.observer) {
      const {actor, id} = row.observer;
      access.append(decide('Remove observer ' + actor, 'revoke=' + id + '&run=' + run.id));
    }
    if (row.requested) {
      if (!row.observer) {
        access.append(decide('Allow user ' + row.requested + ' to view frames', 'allow=' + row.request_id + '&run=' + run.id));
      }
      access.append(decide('Deny request from ' + row.requested, 'deny=' + row.request_id));
    }
    statusLine.textContent = row.requested
      ? (row.observer ? 'Remove the current observer before admitting another browser.' : 'Verify the GitHub user ID before allowing access.')
      : 'No pending request.';
  };
  content.append(button('Access requests', showAccess), access);
  timer = setTimeout(() => perform(refresh),60000);
}
window.addEventListener('pagehide', () => {
  if (active) fetch(active.base + 'stop=' + active.id,{method:'POST',headers:{'X-Parcela-Review':'1'},keepalive:true}).catch(()=>{});
  content.replaceChildren();
});
perform(refresh);

