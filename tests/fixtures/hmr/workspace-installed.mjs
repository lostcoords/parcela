import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

// A checkout can serve several origins. Never infer the service from the
// order of the endpoints or supervisor processes in the CLI response.
export const web = workspace => workspace.endpoints.find(e => e.service === 'web').url;
export const guard = (workspace, name) => workspace.services.find(s => s.name === name).pid;

// The supervised service PID is Parcela's guard. The backend runs its
// command as the child of that guard.
export function assertOwner(app, workspace, service = 'web') {
  const status = readFileSync('/proc/' + app.pid + '/status', 'utf8');
  assert.equal(Number(status.match(/^PPid:\s+(\d+)/m)[1]), guard(workspace, service));
  assert.equal(Number(status.match(/^Uid:\s+(\d+)/m)[1]), app.uid);
}
