// Node entry point for the shell preflight and shared helpers for the
// isolated clients. Only a driver with an explicit --cpu request starts load.
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { availableParallelism, loadavg } from 'node:os';
import { parentPort, Worker, workerData } from 'node:worker_threads';

assert(Number(process.versions.node.split('.')[0]) >= 24, 'Node 24 or newer is required');
const cpus = availableParallelism();
const count = process.env.PARCELA_TEST_CPU_WORKERS;
const maximum = Math.min(cpus, 16);
if (count !== undefined) {
  assert(/^[1-9]\d*$/.test(count) && Number(count) <= maximum, `expected --cpu N with N from 1 to ${maximum}`);
  assert(process.argv[2] !== 'installed', 'CPU load is for disposable drivers only');
}

if (workerData === 'benchmark-cpu') {
  // Keep computation off the request event loop. Each worker also stops
  // independently if the driver stalls, before the Rust harness's deadline.
  const end = performance.now() + 150_000;
  let work = 0;
  parentPort.postMessage('ready');
  while (performance.now() < end) {
    for (let i = 1; i <= 8192; i++) work += Math.sqrt(i);
  }
  parentPort.postMessage(work);
}

export async function benchmark(run) {
  const load = loadavg().map(n => n.toFixed(2)).join('/');
  const mode = process.argv[2] ? `mode=${process.argv[2]} ` : '';
  console.error(`${mode}cpus=${cpus} load_1m_5m_15m=${load} cpu_workers=${count ?? 0}`);
  if (!count) return run();

  // Threads belong to the disposable Node driver. There is no subprocess
  // to leave behind on interruption or when the Rust parent kills it.
  const workers = [];
  try {
    for (let i = 0; i < Number(count); i++) {
      workers.push(new Worker(new URL(import.meta.url), { workerData: 'benchmark-cpu' }));
    }
    await Promise.all(workers.map(worker => once(worker, 'message')));
    const ended = workers.map(async worker => {
      await once(worker, 'exit');
      throw new Error('CPU load stopped before the benchmark finished');
    });
    return await Promise.race([run(), ...ended]);
  } finally {
    await Promise.all(workers.map(worker => worker.terminate()));
  }
}

// Nearest rank. Keep negative deltas and compare unrounded measurements.
export function percentile(samples, percent = 95) {
  return samples.toSorted((a, b) => a - b)[Math.ceil(samples.length * percent / 100) - 1];
}

export function reportPairs(rows, details = {}) {
  if (!rows.length) return;
  const [direct, proxied] = [0, 1].map(i => percentile(rows.map(pair => pair[i].elapsed)));
  const paired = percentile(rows.map(([a, b]) => b.elapsed - a.elapsed));
  const [a, b] = rows.reduce((peak, row) => row[1].elapsed > peak[1].elapsed ? row : peak);
  const ms = n => Number(n.toFixed(3));
  console.error(JSON.stringify({
    ...details, pairs: rows.length, direct_p95_ms: ms(direct), https_p95_ms: ms(proxied),
    difference_p95_ms: ms(proxied - direct), paired_delta_p95_ms: ms(paired),
    https_peak_ms: ms(b.elapsed), matching_direct_ms: ms(a.elapsed),
  }));
  for (const [key, actual] of [
    ['PARCELA_P95_BUDGET_MS', proxied - direct],
    ['PARCELA_PAIRED_P95_BUDGET_MS', paired],
  ]) {
    if (process.env[key] === undefined) continue;
    const budget = Number(process.env[key]);
    assert(Number.isFinite(budget) && budget > 0, `expected a positive ${key}`);
    if (actual > budget) {
      console.error(`${key}=${budget} exceeded (${actual} ms)`);
      process.exitCode = 1;
    }
  }
  return [a, b];
}

