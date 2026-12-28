(() => {
  'use strict';
  // Clear the one-use claim before making requests or changing pages.
  // The owner is still selected by the protected terminal's live channel.
  let invitation = /^#pair=([a-f0-9]{32})$/i.exec(location.hash)?.[1];
  history.replaceState(null, '', '/');
  const byId = id => document.getElementById(id);
  const output = document.querySelector('output');
  const tab = new AbortController();
  const denied = new Error();
  const autoOpen = 'parcela:auto-open';
  const pauseCookie = '__Host-parcela-paused';
  const opening = 'parcela:opening';
  const needsConsent = Symbol('needs consent');
  const approveLink = byId('approve-link');
  const sshTarget = byId('ssh-target');
  const pairCommand = byId('pair-command');
  const devicesCommand = byId('devices-command');
  const pairCode = byId('pair-code');
  let keys;
  let pendingLink;
  byId('host').textContent = location.host;

  sshTarget.addEventListener('input', () => {
    const target = sshTarget.value.trim();
    // Treat this as one destination, never as flags or shell syntax.
    const valid = /^(?:[a-z0-9_][a-z0-9_.-]*@)?[a-z0-9_][a-z0-9_.:-]*$/i.test(target);
    sshTarget.setAttribute('aria-invalid', String(target.length > 0 && !valid));
    pairCommand.textContent = valid ? 'ssh -t ' + target + ' parcela ui --pair' : '';
    pairCommand.hidden = !valid;
    devicesCommand.textContent = valid ? 'ssh ' + target + ' parcela ui --devices' : 'parcela ui --devices';
  });

  function show(message, { pair = false, login = false, code = '', approve = false } = {}) {
    byId('connection').textContent = message;
    byId('pairing').hidden = !pair;
    byId('login').hidden = !login;
    approveLink.hidden = !approve;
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

  function fetchOptions() {
    return {
      // Default fetch mode preserves Origin on no-referrer POSTs in WebKit.
      // Root-relative URLs, connect-src 'self' and redirect: 'error' keep requests local.
      credentials: 'same-origin',
      cache: 'no-store', redirect: 'error', referrerPolicy: 'no-referrer',
      signal: AbortSignal.any([tab.signal, AbortSignal.timeout(15000)])
    };
  }

  async function hasSession() {
    const response = await fetch('/api/state', fetchOptions());
    if (response.status === 401) return false;
    if (!response.ok) throw new Error();
    return true;
  }

  async function request(step, value) {
    const response = await fetch('/api/device/' + step, {
      ...fetchOptions(), method: 'POST',
      headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': 'device' },
      body: JSON.stringify(value)
    });
    if (response.status === 401) throw denied;
    if (!response.ok) throw new Error();
    const data = await response.json();
    if (!data || (step === 'assert' && data.ok !== true) ||
        (step === 'prove' && data.accepted !== true && (typeof data.code !== 'string' || !data.code))) throw new Error();
    return data;
  }

  function encode(bytes) {
    return btoa(String.fromCharCode(...new Uint8Array(bytes)))
      .replaceAll('+', '-').replaceAll('/', '_').replace(/=+$/, '');
  }

  async function prove(step, claim) {
    const { challenge } = await request(step, step === 'register' ? claim : {});
    if (typeof challenge !== 'string' || !/^[A-Za-z0-9_-]{43}$/.test(challenge)) throw new Error();
    if (step === 'register') {
      const pair = await crypto.subtle.generateKey(
        { name: 'ECDSA', namedCurve: 'P-256' }, false, ['sign', 'verify']);
      try {
        await browserKeys(pair);
      } catch (error) {
        if (error.name === 'DataCloneError') {
          show('This browser could not save the private pairing key. Use a browser that supports saving private keys.');
        } else {
          storageUnavailable();
        }
        return;
      }
      keys = pair;
    }
    const text = ['Parcela dashboard v1', step, location.origin, challenge].join('\n');
    const signature = encode(await crypto.subtle.sign(
      { name: 'ECDSA', hash: 'SHA-256' }, keys.privateKey, new TextEncoder().encode(text)));
    if (step === 'login') return request('assert', { signature });
    const publicKey = encode(await crypto.subtle.exportKey('raw', keys.publicKey));
    try {
      return await request('prove', { publicKey, signature });
    } catch (error) {
      // Replacing the old approval can close the connection that sent the proof.
      // Check for a new session without submitting the proof again.
      if (claim.link && error instanceof TypeError) return { accepted: true };
      throw error;
    }
  }

  function showIfPaused() {
    if (localStorage.getItem(autoOpen) === '1' &&
        !document.cookie.split('; ').includes(pauseCookie + '=1')) return false;
    show('Signed out. This browser is still paired.', { login: true });
    return true;
  }

  async function verify(step, { until = 0, claim, consent = false } = {}) {
    if (tab.signal.aborted) return;
    if (until && Date.now() >= until) {
      show('Approval timed out. If you already approved this browser, open the dashboard. Otherwise start a new pairing.',
        { login: true, pair: true });
      return;
    }
    if (!until) show(step === 'register' ? 'Pairing this browser…' : 'Opening the dashboard…');
    try {
      // Tabs share both cookies. Another tab may have signed in or out
      // while we waited. Only a missing or expired session needs a proof.
      const result = await navigator.locks.request('parcela:device', { signal: tab.signal }, async () => {
        if (showIfPaused()) return;
        if ((step === 'login' || keys) && await hasSession()) return true;
        if (step === 'register' && keys && !(claim.link && consent)) {
          try {
            return await prove('login');
          } catch (error) {
            if (error !== denied) throw error;
          }
        }
        if (claim?.link && !consent) return needsConsent;
        return prove(step, claim);
      });
      if (!result || tab.signal.aborted) return;
      if (result === needsConsent) {
        pendingLink = claim.link;
        show('Approve this browser to manage projects. If this device already has an approved profile, approving here will replace it.', { approve: true });
        return;
      }
      if (step === 'register' && result.code) {
        show('Check the device, account and code in your terminal. If they match, type this code there. The dashboard opens automatically.',
          { code: result.code });
        return verify('login', { until: Date.now() + 300000 });
      }
      if (step === 'register' && result.accepted === true) {
        show('Finishing browser approval…');
        return verify('login', { until: Date.now() + 300000 });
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
        show(error === denied
          ? 'Pairing was refused. Try the one-use link in your open terminal or start a fresh invitation.'
          : 'Pairing did not finish. Check Tailscale and your terminal, then retry.', { login: Boolean(keys), pair: true });
      } else if (until && (error === denied || error instanceof TypeError)) {
        setTimeout(() => verify('login', { until }), 2500);
      } else {
        show('Sign-in did not finish. Check Tailscale or use the pairing recovery steps below.',
          { login: true, pair: true });
      }
    }
  }

  function openWithConsent(step, claim, consent = true) {
    try {
      if (localStorage.getItem(autoOpen) !== '1') localStorage.setItem(autoOpen, '1');
      if (document.cookie.split('; ').includes(pauseCookie + '=1')) {
        document.cookie = pauseCookie + '=; Path=/; Secure; SameSite=Strict; Max-Age=0';
      }
    } catch {
      return storageUnavailable();
    }
    verify(step, { claim, consent });
  }

  async function start() {
    try {
      keys = await browserKeys();
      const interrupted = sessionStorage.getItem(opening);
      sessionStorage.removeItem(opening);
      if (invitation) {
        const link = invitation;
        invitation = undefined;
        openWithConsent('register', { link }, false);
        return;
      }
      if (!keys) {
        show('This profile has no saved pairing. If you used this dashboard before, open it in your original browser profile.', { pair: true });
        return;
      }
      if (showIfPaused()) return;
      if (interrupted) {
        show('Sign-in did not finish. Allow cookies for this address and try again.', { login: true });
      } else {
        verify('login');
      }
    } catch {
      storageUnavailable();
    }
  }

  byId('login').addEventListener('click', () => openWithConsent('login'));
  approveLink.addEventListener('click', () => {
    const link = pendingLink;
    pendingLink = undefined;
    if (link) openWithConsent('register', { link });
  });
  pairCode.addEventListener('input', () => pairCode.setCustomValidity(''));
  byId('pair-form').addEventListener('submit', event => {
    event.preventDefault();
    const code = pairCode.value.toUpperCase().replace(/[\s-]/g, '');
    if (!/^[BCDFGHJKLMNPQRSTVWXZ]{8}$/.test(code)) {
      pairCode.setCustomValidity('Enter the eight letters from your terminal.');
      pairCode.reportValidity();
      return;
    }
    pairCode.value = '';
    openWithConsent('register', { code });
  });
  window.addEventListener('storage', event => {
    if (event.key === null || (event.key === autoOpen && event.newValue !== '1')) {
      tab.abort();
      location.replace('/sign-in');
    }
  });
  window.addEventListener('pagehide', () => tab.abort());
  window.addEventListener('pageshow', event => { if (event.persisted) location.reload(); });
  start();
})();
