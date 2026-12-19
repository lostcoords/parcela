(() => {
  'use strict';
  // No fragment, query parameter or local login ticket selects the owner.
  history.replaceState(null, '', '/');
  const byId = id => document.getElementById(id);
  const message = byId('connection');
  const output = document.querySelector('output');
  byId('host').textContent = location.hostname;

  const disable = value => {
    byId('pair').disabled = byId('login').disabled = value;
  };
  if (!isSecureContext || window.top !== window ||
      !window.PublicKeyCredential?.parseCreationOptionsFromJSON ||
      !PublicKeyCredential.parseRequestOptionsFromJSON ||
      !PublicKeyCredential.prototype.toJSON) {
    disable(true);
    message.textContent = 'Use a current browser with passkey support in a secure tab.';
    return;
  }

  async function request(step, value) {
    const response = await fetch('/api/device/' + step, {
      method: 'POST', mode: 'same-origin', credentials: 'same-origin',
      cache: 'no-store', redirect: 'error', referrerPolicy: 'no-referrer',
      headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': 'device' },
      body: JSON.stringify(value), signal: AbortSignal.timeout(15000)
    });
    if (!response.ok) throw new Error();
    return response.json();
  }

  async function verify(pair) {
    disable(true);
    output.hidden = true;
    message.textContent = pair ? 'Create a passkey for this device.' : 'Verify your passkey.';
    try {
      const options = await request(pair ? 'register' : 'login', {});
      const publicKey = pair
        ? PublicKeyCredential.parseCreationOptionsFromJSON(options.publicKey)
        : PublicKeyCredential.parseRequestOptionsFromJSON(options.publicKey);
      const result = pair
        ? await navigator.credentials.create({ publicKey })
        : await navigator.credentials.get({ publicKey });
      const response = await request(pair ? 'prove' : 'assert', result.toJSON());
      if (!pair) {
        location.replace('/');
        return;
      }
      output.textContent = response.code;
      output.hidden = false;
      document.querySelector('details').open = false;
      message.textContent = 'Compare this code with your terminal. After approval, sign in with your passkey.';
    } catch {
      message.textContent = pair
        ? 'Pairing did not finish. Start a new invitation in your terminal and try again.'
        : 'Sign-in did not finish. Check your private connection and try again from your approved device.';
    } finally {
      disable(false);
    }
  }
  byId('login').addEventListener('click', () => verify(false));
  byId('pair').addEventListener('click', () => verify(true));
  window.addEventListener('pageshow', event => { if (event.persisted) location.reload(); });
})();
