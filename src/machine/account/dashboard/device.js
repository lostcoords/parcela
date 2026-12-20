(() => {
  'use strict';
  // No fragment, query parameter or local login ticket selects the owner.
  history.replaceState(null, '', '/');
  const byId = id => document.getElementById(id);
  const output = document.querySelector('output');
  const tab = new AbortController();
  const denied = new Error();
  const autoOpen = 'parcela:auto-open';
  const opening = 'parcela:opening';
  let keys;
  byId('host').textContent = location.host;

  function show(message, { pair = false, login = false, code = '' } = {}) {
    byId('connection').textContent = message;
    byId('pairing').hidden = !pair;
    byId('login').hidden = !login;
    byId('pair').classList.toggle('primary', !login);
    output.textContent = code;
    output.hidden = !code;
  }

  function storageUnavailable() {
    show('Allow cookies and site data for this address, then reload to open the dashboard.');
  }

  if (!isSecureContext || location.protocol !== 'https:' || window.top !== window ||
      !crypto.subtle || !navigator.locks) {
    show('Open this HTTPS address in a separate tab in a current browser.');
    return;
  }

  // IndexedDB clones CryptoKeys without exporting private key material.
  // Wait for the transaction to commit before asking for approval.
  function browserKeys(pair) {
    return new Promise((resolve, reject) => {
      const open = indexedDB.open('parcela', 1);
      open.onupgradeneeded = () => open.result.createObjectStore('browser');
      open.onblocked = open.onerror = reject;
      open.onsuccess = () => {
        const db = open.result;
        try {
          const transaction = db.transaction('browser', pair ? 'readwrite' : 'readonly');
          const store = transaction.objectStore('browser');
          const request = pair ? store.put(pair, 'keys') : store.get('keys');
          transaction.oncomplete = () => resolve(request.result);
          transaction.onabort = reject;
        } catch (error) {
          reject(error);
        } finally {
          db.close();
        }
      };
    });
  }

  async function request(step, value) {
    const response = await fetch('/api/device/' + step, {
      method: 'POST', mode: 'same-origin', credentials: 'same-origin',
      cache: 'no-store', redirect: 'error', referrerPolicy: 'no-referrer',
      headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': 'device' },
      body: JSON.stringify(value),
      signal: AbortSignal.any([tab.signal, AbortSignal.timeout(15000)])
    });
    if (response.status === 401) throw denied;
    if (!response.ok) throw new Error();
    const data = await response.json();
    if (!data || (step === 'assert' && data.ok !== true) ||
        (step === 'prove' && (typeof data.code !== 'string' || !data.code))) throw new Error();
    return data;
  }

  function encode(bytes) {
    return btoa(String.fromCharCode(...new Uint8Array(bytes)))
      .replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '');
  }

  async function prove(step) {
    const { challenge } = await request(step, {});
    if (typeof challenge !== 'string' || !/^[A-Za-z0-9_-]{43}$/.test(challenge)) throw new Error();
    if (step === 'register') {
      const pair = await crypto.subtle.generateKey(
        { name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign', 'verify']);
      try {
        await browserKeys(pair);
      } catch {
        storageUnavailable();
        return;
      }
      keys = pair;
    }
    const text = ['Parcela dashboard v1', step, location.origin, challenge].join('\n');
    const signature = encode(await crypto.subtle.sign(
      { name: 'ECDSA', hash: 'SHA-256' }, keys.privateKey, new TextEncoder().encode(text)));
    if (step === 'login') return request('assert', { signature });
    const publicKey = encode(await crypto.subtle.exportKey('raw', keys.publicKey));
    return request('prove', { publicKey, signature });
  }

  async function verify(step, until = 0) {
    if (tab.signal.aborted) return;
    if (until && Date.now() >= until) {
      show('Approval timed out. If you already approved this browser, open the dashboard. Otherwise start a new pairing.',
        { login: true, pair: true });
      return;
    }
    if (!until) show(step === 'register' ? 'Pairing this browser…' : 'Opening the dashboard…');
    try {
      // Tabs share one challenge cookie. Keep each challenge and proof together.
      const result = await navigator.locks.request('parcela:device', { signal: tab.signal }, () => prove(step));
      if (!result || tab.signal.aborted) return;
      if (step === 'register') {
        show('Check the device, account and code in your terminal. If they match, type this code there. The dashboard opens automatically.',
          { code: result.code });
        return verify('login', Date.now() + 300000);
      }
      // Stop after one redirect if the new cookie cannot open a session.
      try {
        sessionStorage.setItem(opening, '1');
      } catch {
        return storageUnavailable();
      }
      location.replace('/');
    } catch (error) {
      if (tab.signal.aborted) return;
      if (step === 'register') {
        show('Pairing did not finish. Run the command again and retry.', { pair: true });
      } else if (until && error === denied) {
        setTimeout(() => verify('login', until), 2500);
      } else {
        show('Sign-in did not finish. Check your private connection or pair this browser again.',
          { login: true, pair: true });
      }
    }
  }

  function openFromClick(step) {
    try {
      localStorage.setItem(autoOpen, '1');
    } catch {
      return storageUnavailable();
    }
    verify(step);
  }

  async function start() {
    try {
      keys = await browserKeys();
      const paused = localStorage.getItem(autoOpen) !== '1';
      const interrupted = sessionStorage.getItem(opening);
      sessionStorage.removeItem(opening);
      if (!keys) {
        show('Pair this browser once. Then open your private dashboard from a bookmark.', { pair: true });
      } else if (paused) {
        show('Signed out. This browser is still paired.', { login: true });
      } else if (interrupted) {
        show('Sign-in did not finish. Allow cookies for this address and try again.', { login: true });
      } else {
        verify('login');
      }
    } catch {
      storageUnavailable();
    }
  }

  byId('login').addEventListener('click', () => openFromClick('login'));
  byId('pair').addEventListener('click', () => openFromClick('register'));
  window.addEventListener('storage', event => {
    if (event.key === autoOpen && event.newValue === '0') {
      tab.abort();
      location.replace('/sign-in');
    }
  });
  window.addEventListener('pagehide', () => tab.abort());
  window.addEventListener('pageshow', event => { if (event.persisted) location.reload(); });
  start();
})();
