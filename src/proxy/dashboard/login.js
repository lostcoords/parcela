(async () => {
  const ticket = location.hash.slice(1);
  history.replaceState(null, '', location.pathname + location.search);
  const status = document.querySelector('[role=status]');
  const button = document.querySelector('button');
  const key = 'parcela:session';
  const post = (url, token) => fetch(url, {
    method: 'POST', cache: 'no-store', credentials: 'omit', redirect: 'error',
    headers: { Authorization: 'Bearer ' + token, 'X-Parcela-Action': '1' },
  });
  const dashboard = location.hostname === 'parcela-dashboard.localhost';
  const host = new URLSearchParams(location.search).get('allow');
  if (dashboard && host && !ticket) {
    document.querySelector('h1').textContent = 'Allow access for ' + host + '?';
    status.textContent = 'Scripts on this app can see opened files, read logs and manage environments in its project for up to 12 hours. Only allow apps you trust.';
    button.hidden = false;
    button.onclick = async () => {
      button.disabled = true;
      try {
        const response = await post('/_parcela/allow?host=' + encodeURIComponent(host), localStorage.getItem(key));
        if (response.ok) return location.replace(await response.text());
        status.textContent = response.status === 401
          ? 'Run parcela ui, open its private link in another tab, then return here and try again.'
          : 'Parcela could not authorize this hostname.';
      } catch {
        status.textContent = 'Could not reach Parcela. Check that the proxy is running.';
      }
      button.disabled = false;
    };
    return;
  }
  try {
    const response = await post('/_parcela/login', ticket);
    if (!response.ok) {
      status.textContent = dashboard
        ? 'Run parcela ui and open the new private link. Links expire after five minutes and work once.'
        : 'Request access again from the app.';
      return;
    }
    localStorage.setItem(key, await response.text());
    if (dashboard) return location.replace('/');
    document.querySelector('h1').textContent = 'Access granted';
    status.textContent = 'Return to the app and close this tab.';
  } catch {
    status.textContent = 'Could not sign in. Check that browser storage is available and the proxy is running.';
  }
})();
