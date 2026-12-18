// Run before the stylesheet on dashboard pages. App origins never read this preference.
(() => {
  const key = 'parcela:theme';
  const root = document.documentElement;
  const apply = value => {
    const choice = ['light', 'dark', 'graphite'].includes(value) ? value : 'system';
    root.dataset.theme = choice === 'graphite' ? 'dark' : choice;
    root.toggleAttribute('data-graphite', choice === 'graphite');
    const picker = document.getElementById('theme');
    if (picker) picker.value = choice;
  };
  const restore = () => {
    try { apply(localStorage.getItem(key)); }
    catch { apply('system'); }
  };
  restore();
  window.addEventListener('storage', event => {
    if (!event.key || event.key === key) restore();
  });
  window.addEventListener('pageshow', event => {
    if (event.persisted) restore();
  });
  document.addEventListener('DOMContentLoaded', () => {
    const picker = document.getElementById('theme');
    if (!picker) return;
    restore();
    picker.onchange = () => {
      apply(picker.value);
      try {
        if (picker.value === 'system') localStorage.removeItem(key);
        else localStorage.setItem(key, picker.value);
      } catch { /* Use the choice for this page when storage is disabled. */ }
    };
  });
})();
