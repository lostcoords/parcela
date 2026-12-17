(() => {
  'use strict';
  const $ = id => document.getElementById(id);
  const status = document.querySelector('[role=status]');
  const params = new URLSearchParams(location.search);
  const environment = params.get('environment');
  $('git').hidden = !params.has('git');
  const signIn = 'Run parcela ui and open its private link in another tab. Then return here and try again.';
  let plan;

  const request = async (route, method = 'GET') => {
    for (;;) {
      const token = localStorage.getItem('parcela:session');
      if (!token) throw new Error(signIn);
      const headers = { Authorization: 'Bearer ' + token };
      if (method === 'POST') headers['X-Parcela-Action'] = '1';
      const response = await fetch('/_parcela/worktrees/' + route, {
        method, headers, cache: 'no-store', credentials: 'omit', redirect: 'error', signal: AbortSignal.timeout(5000),
      });
      if (response.status === 401) throw new Error(signIn);
      if (!response.ok) throw new Error(await response.text());
      const result = await response.json();
      if (response.status !== 202) return result;
      route = result.job;
      method = 'GET';
      await new Promise(resolve => setTimeout(resolve, 250));
    }
  };

  const reset = () => {
    plan = null;
    $('details').hidden = $('create').hidden = true;
    $('review').hidden = false;
    status.textContent = '';
  };
  const busy = value => {
    for (const field of ['name', 'mode', 'branch', 'review', 'create']) $(field).disabled = value;
  };
  for (const field of ['name', 'branch']) {
    $(field).addEventListener('input', reset);
    $(field).addEventListener('keydown', event => {
      if (event.key === 'Enter' && !plan) $('review').click();
    });
  }
  $('mode').onchange = () => {
    reset();
    $('branch-field').hidden = $('mode').value === 'detached';
  };
  const query = () => $('mode').value === 'detached' ? ''
    : '?' + $('mode').value + '=' + encodeURIComponent($('branch').value);
  $('review').onclick = async () => {
    const name = $('name').value;
    if (!/^[a-z0-9]([a-z0-9-]*[a-z0-9])?$/.test(name)) {
      status.textContent = 'Use lowercase letters, digits and internal hyphens.';
      return;
    }
    busy(true);
    status.textContent = 'Checking the source and destination…';
    try {
      plan = await request(environment + '/' + name + query());
      for (const field of ['source', 'name', 'destination', 'revision']) {
        $('review-' + field).textContent = plan[field];
      }
      $('revision-note').textContent = plan.branch
        ? (plan.mode === 'new' ? 'Create branch ' : 'Check out local branch ') + plan.branch + '.'
        : plan.revision === '@'
        ? 'jj snapshots the working copy when you create this workspace.'
        : 'Git checks out the commit at HEAD when you create this worktree. Uncommitted edits stay behind.';
      $('details').hidden = $('create').hidden = false;
      $('review').hidden = true;
      status.textContent = 'Check these details before creating the worktree.';
    } catch (error) {
      status.textContent = error.message;
    } finally {
      busy(false);
    }
  };
  $('create').onclick = async () => {
    if (!plan) return;
    busy(true);
    status.textContent = 'Creating worktree…';
    try {
      await request([environment, plan.name, plan.confirmation].join('/') + query(), 'POST');
      status.textContent = 'Created ' + plan.name + '. Services are stopped.';
      $('create').hidden = true;
      $('done').hidden = false;
    } catch (error) {
      reset();
      busy(false);
      status.textContent = error.message + ' Check the dashboard before retrying.';
    }
  };
  if (!/^[0-9a-f-]{36}$/.test(environment)) {
    busy(true);
    status.textContent = 'Open this page from a registered environment.';
  } else if (!localStorage.getItem('parcela:session')) {
    status.textContent = signIn;
  }
})();
