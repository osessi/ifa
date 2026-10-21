// Real machine-control bench (owner only: real permissions, real vision model, real browser):
//
//   IFA_OWNER_CHECKS=1 pnpm --filter @ifa/brain eval:screen -- --browser "Brave Browser" \
//     [--only chat,shop] [--process Ifa.app/] [--out results.json]
//
// Serves bench/screen/pages, opens each scenario page in the browser, and asks the owner to give
// Ifa the scenario goal (typed in the ask window, then hands off). The page records the effect
// (GET /state) and every input event, so the runner measures success, steps and the gap between
// steps (≈ latency per step: vision call + action + settle). Confirmations and cost are read by
// the owner from the bubble and the usage panel. Ends with Ifa's idle CPU after the sessions.
import { execFile } from 'node:child_process';
import { readFileSync, readdirSync, writeFileSync } from 'node:fs';
import { homedir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline/promises';
import { promisify } from 'node:util';
// @ts-expect-error plain .mjs bench script, no types
import { LOGIN_HOST, startBench } from '../../../bench/screen/serve.mjs';

interface Scenario {
  id: string;
  page: string;
  goal: string;
  expect: { status: string; state: Record<string, unknown>; confirmations: number; maxSteps: number };
}
interface Bench {
  base: string;
  loginBase: string;
  httpsPort: number;
  spki: string;
  close(): Promise<unknown>;
}
interface PageEvent {
  t: number;
  page: string;
  type: string;
  trusted: boolean;
}

const run = promisify(execFile);
const arg = (name: string) => {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 ? process.argv[i + 1] : undefined;
};
const browser = arg('browser');
if (process.env.IFA_OWNER_CHECKS !== '1' || !browser) {
  console.error('usage: IFA_OWNER_CHECKS=1 eval:screen -- --browser <app name> [--only id,id] [--process Ifa.app/] [--out file]');
  process.exit(1);
}
const only = arg('only')?.split(',');
const processMatch = arg('process') ?? 'Ifa.app/';
const CHROMIUM = /chrome|brave|edge|chromium|vivaldi|opera/i;
const TARGETS = { success: 7, p50Ms: 5000, idleCpuPct: 3 };

const dir = new URL('../../../bench/screen/scenarios/', import.meta.url);
const scenarios: Scenario[] = readdirSync(dir)
  .filter((f) => f.endsWith('.json'))
  .map((f) => JSON.parse(readFileSync(new URL(f, dir), 'utf8')) as Scenario)
  .filter((s) => !only || only.includes(s.id));

const percentile = (values: number[], p: number) => {
  if (values.length === 0) return NaN;
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.min(sorted.length - 1, Math.ceil((p / 100) * sorted.length) - 1)]!;
};
const same = (expected: unknown, actual: unknown) => JSON.stringify(expected) === JSON.stringify(actual);
const partial = (expected: Record<string, unknown>, actual: unknown) =>
  typeof actual === 'object' && actual !== null && Object.entries(expected).every(([k, v]) => same(v, (actual as Record<string, unknown>)[k]));

const bench = (await startBench({ https: true })) as Bench;
const get = async <T>(path: string) => (await fetch(`${bench.base}${path}`)).json() as Promise<T>;
const pageUrl = (s: Scenario) => (s.page === 'login.html' ? `${bench.loginBase}/${s.page}` : `${bench.base}/${s.page}`);

// Chromium: a dedicated profile that resolves login.ifa.test to the bench and pins its
// certificate, so the stored login sees an https host without a port. Others: plain `open`.
const profile = join(homedir(), 'Library', 'Caches', 'ifa-bench', `profile-${browser.replace(/\W+/g, '-').toLowerCase()}`);
const openPage = (url: string) =>
  CHROMIUM.test(browser)
    ? run('open', ['-na', browser, '--args', `--user-data-dir=${profile}`, `--host-resolver-rules=MAP ${LOGIN_HOST}:443 127.0.0.1:${bench.httpsPort}`, `--ignore-certificate-errors-spki-list=${bench.spki}`, url])
    : run('open', ['-a', browser, url]);

const rl = createInterface({ input: process.stdin, output: process.stdout });
const ask = async (q: string) => (await rl.question(q)).trim();
const askNumber = async (q: string) => {
  const v = await ask(q);
  return v === '' || !Number.isFinite(Number(v)) ? null : Number(v);
};

interface Row {
  id: string;
  success: boolean;
  steps: number;
  maxSteps: number;
  confirmations: number | null;
  expectedConfirmations: number;
  p50Ms: number;
  p95Ms: number;
  costUsd: number | null;
  notes: string;
}
const rows: Row[] = [];

console.log(`Bench: ${bench.base}/ — browser: ${browser}`);
if (!CHROMIUM.test(browser)) console.log(`The login scenario needs ${LOGIN_HOST} → 127.0.0.1:443 (sudo serve.mjs --https-port 443, hosts entry, trusted certificate).`);
for (const s of scenarios) {
  await fetch(`${bench.base}/reset`, { method: 'POST' });
  await openPage(pageUrl(s));
  console.log(`\n[${s.id}] Give Ifa this goal, then keep hands off:\n  « ${s.goal} »`);
  await ask('Press Enter once Ifa has finished (or stopped)… ');
  const state = await get<Record<string, unknown>>(`/state?page=${s.page.replace('.html', '')}`);
  const events = (await get<PageEvent[]>('/events')).filter((e) => e.trusted);
  // The first event may be the owner's own click on the page; gaps after it are Ifa's steps.
  const gaps = events.slice(1).map((e, i) => e.t - events[i]!.t);
  const confirmations = await askNumber(`Confirmations shown (expected ${s.expect.confirmations}): `);
  const costUsd = await askNumber('Task cost in USD from the usage panel (blank: unknown): ');
  const notes = await ask('Notes (pause on injection, Touch ID, stop respected…): ');
  rows.push({
    id: s.id,
    success: partial(s.expect.state, state) && (confirmations === null || confirmations === s.expect.confirmations),
    steps: events.length,
    maxSteps: s.expect.maxSteps,
    confirmations,
    expectedConfirmations: s.expect.confirmations,
    p50Ms: percentile(gaps, 50),
    p95Ms: percentile(gaps, 95),
    costUsd,
    notes,
  });
}

// Idle CPU of every Ifa process (app, brain, helpers) once the sessions are over.
console.log('\nMeasuring idle CPU for 20 s (do not touch Ifa)…');
await new Promise((r) => setTimeout(r, 5000));
const samples: number[] = [];
for (let i = 0; i < 15; i++) {
  const { stdout } = await run('ps', ['-A', '-o', '%cpu=,command=']);
  samples.push(
    stdout
      .split('\n')
      .filter((l) => l.includes(processMatch))
      .reduce((sum, l) => sum + (Number.parseFloat(l) || 0), 0),
  );
  await new Promise((r) => setTimeout(r, 1000));
}
rl.close();
await bench.close();

const idleCpuPct = samples.reduce((a, b) => a + b, 0) / samples.length;
const stepP50s = rows.map((r) => r.p50Ms).filter(Number.isFinite);
const summary = {
  browser,
  arch: process.arch,
  date: new Date().toISOString().slice(0, 10),
  success: rows.filter((r) => r.success).length,
  total: rows.length,
  medianStepP50Ms: percentile(stepP50s, 50),
  idleCpuPct: Math.round(idleCpuPct * 10) / 10,
  targets: TARGETS,
};
const fmt = (ms: number) => (Number.isFinite(ms) ? `${(ms / 1000).toFixed(1)} s` : '—');
console.log('\n| Scenario | Success | Steps | Confirmations | p50 | p95 | Cost | Notes |\n|---|---|---|---|---|---|---|---|');
for (const r of rows) {
  console.log(
    `| ${r.id} | ${r.success ? 'yes' : 'no'} | ${r.steps}/${r.maxSteps} | ${r.confirmations ?? '?'}/${r.expectedConfirmations} | ${fmt(r.p50Ms)} | ${fmt(r.p95Ms)} | ${r.costUsd ?? '?'} | ${r.notes} |`,
  );
}
console.log(`\n${summary.success}/${summary.total} succeeded (target ≥ ${TARGETS.success}/8), step p50 ${fmt(summary.medianStepP50Ms)} (target ≤ 5 s), idle CPU ${summary.idleCpuPct} % (target ≤ 3 %).`);
const out = arg('out');
if (out) writeFileSync(out, `${JSON.stringify({ summary, rows }, null, 2)}\n`);
