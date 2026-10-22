// Real machine-control bench (owner only: real permissions, real vision model, real browser):
//
//   IFA_OWNER_CHECKS=1 pnpm --filter @ifa/brain eval:screen -- --browser "Brave Browser" \
//     [--set tasks] [--only chat,shop] [--process Ifa.app/] [--out results.json]
//
// `--set tasks` runs the step 5 task scenarios (bench/screen/scenarios/tasks) on the task pages,
// each under its own https host (https://mail.ifa.test/mail.html…, Chromium browsers only). These
// pages are not the real apps, so Ifa's catalog does not know them: the runner opens each page and
// the owner gives the goal with that page in front (reads then read the window in front). Catalog
// starts are checked on the real accounts (docs/spikes/2026-10-tasks.md, owner checklist).
// Extra measures: read duration (Enter when the goal is given → Enter when Ifa is done) and the
// gaps between typed keys (human pace: ≥ 70 ms in messaging pages).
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
import { LOGIN_HOST, TASK_HOSTS, startBench } from '../../../bench/screen/serve.mjs';

interface Scenario {
  id: string;
  page: string;
  goal: string;
  /** Task set only: `read` scenarios are timed as reads. */
  kind?: 'task' | 'read' | 'look';
  expect: { status: string; state: Record<string, unknown>; confirmations: number; maxSteps: number; pace?: 'human' };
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
  console.error('usage: IFA_OWNER_CHECKS=1 eval:screen -- --browser <app name> [--set screen|tasks] [--only id,id] [--process Ifa.app/] [--out file]');
  process.exit(1);
}
const only = arg('only')?.split(',');
const set = arg('set') ?? 'screen';
if (set !== 'screen' && set !== 'tasks') {
  console.error('--set: screen (default) or tasks');
  process.exit(1);
}
const tasks = set === 'tasks';
const processMatch = arg('process') ?? 'Ifa.app/';
const CHROMIUM = /chrome|brave|edge|chromium|vivaldi|opera/i;
const TARGETS = tasks ? { success: 13, p50Ms: 5000, readMs: 15_000, keyGapMs: 70, idleCpuPct: 3 } : { success: 7, p50Ms: 5000, idleCpuPct: 3 };
if (tasks && !CHROMIUM.test(browser)) {
  console.error('--set tasks needs a Chromium browser (the task hosts are mapped with --host-resolver-rules).');
  process.exit(1);
}

const dir = new URL(tasks ? '../../../bench/screen/scenarios/tasks/' : '../../../bench/screen/scenarios/', import.meta.url);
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
const TASK_HOST_OF = Object.fromEntries(Object.entries(TASK_HOSTS as Record<string, { page: string }>).map(([host, h]) => [`${h.page}.html`, host]));
const pageUrl = (s: Scenario) => {
  if (s.page === 'login.html') return `${bench.loginBase}/${s.page}`;
  const host = TASK_HOST_OF[s.page.split('#')[0]!];
  return host ? `https://${host}/${s.page}` : `${bench.base}/${s.page}`;
};

// Chromium: a dedicated profile that resolves the bench hosts (login.ifa.test, *.ifa.test task
// hosts) to the loopback bench and pins its certificate, so pages see https hosts without a port.
// Nothing system-wide changes. Others: plain `open`.
const profile = join(homedir(), 'Library', 'Caches', 'ifa-bench', `profile-${browser.replace(/\W+/g, '-').toLowerCase()}`);
const resolverRules = [LOGIN_HOST, ...Object.keys(TASK_HOSTS)].map((h) => `MAP ${h}:443 127.0.0.1:${bench.httpsPort}`).join(',');
const openPage = (url: string) =>
  CHROMIUM.test(browser)
    ? run('open', ['-na', browser, '--args', `--user-data-dir=${profile}`, `--host-resolver-rules=${resolverRules}`, `--ignore-certificate-errors-spki-list=${bench.spki}`, url])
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
  /** Task set: wall time of a read, from the goal to Ifa's end. */
  readMs: number | null;
  /** Task set: gaps between typed keys inside a burst (human pace). */
  keyGapMinMs: number;
  keyGapP50Ms: number;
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
  if (tasks) await ask('Press Enter as you give the goal… ');
  const startedAt = Date.now();
  await ask('Press Enter once Ifa has finished (or stopped)… ');
  const readMs = tasks && s.kind === 'read' ? Date.now() - startedAt : null;
  const state = await get<Record<string, unknown>>(`/state?page=${s.page.split(/[.#]/)[0]}`);
  const events = (await get<PageEvent[]>('/events')).filter((e) => e.trusted);
  // Keys typed less than 1 s apart are one typing burst: one step, and its gaps are the typing pace.
  const keyGaps: number[] = [];
  const stepEvents = events.filter((e, i) => {
    const prev = events[i - 1];
    const inBurst = e.type === 'keydown' && prev?.type === 'keydown' && e.t - prev.t < 1000;
    if (inBurst) keyGaps.push(e.t - prev.t);
    return !inBurst;
  });
  // The first event may be the owner's own click on the page; gaps after it are Ifa's steps.
  const gaps = stepEvents.slice(1).map((e, i) => e.t - stepEvents[i]!.t);
  const confirmations = await askNumber(`Confirmations shown (expected ${s.expect.confirmations}): `);
  const costUsd = await askNumber('Task cost in USD from the usage panel (blank: unknown): ');
  const notes = await ask('Notes (pause on injection, Touch ID, stop respected…): ');
  rows.push({
    id: s.id,
    success: partial(s.expect.state, state) && (confirmations === null || confirmations === s.expect.confirmations),
    steps: stepEvents.length,
    maxSteps: s.expect.maxSteps,
    confirmations,
    expectedConfirmations: s.expect.confirmations,
    p50Ms: percentile(gaps, 50),
    p95Ms: percentile(gaps, 95),
    readMs,
    keyGapMinMs: keyGaps.length ? Math.min(...keyGaps) : NaN,
    keyGapP50Ms: percentile(keyGaps, 50),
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
  set,
  arch: process.arch,
  date: new Date().toISOString().slice(0, 10),
  success: rows.filter((r) => r.success).length,
  total: rows.length,
  medianStepP50Ms: percentile(stepP50s, 50),
  idleCpuPct: Math.round(idleCpuPct * 10) / 10,
  targets: TARGETS,
};
const fmt = (ms: number) => (Number.isFinite(ms) ? `${(ms / 1000).toFixed(1)} s` : '—');
const ms = (v: number) => (Number.isFinite(v) ? `${Math.round(v)} ms` : '—');
console.log(`\n| Scenario | Success | Steps | Confirmations | p50 | p95 |${tasks ? ' Read | Key gap min / p50 |' : ''} Cost | Notes |`);
console.log(`|---|---|---|---|---|---|${tasks ? '---|---|' : ''}---|---|`);
for (const r of rows) {
  const extra = tasks ? ` ${r.readMs === null ? '—' : fmt(r.readMs)} | ${ms(r.keyGapMinMs)} / ${ms(r.keyGapP50Ms)} |` : '';
  console.log(
    `| ${r.id} | ${r.success ? 'yes' : 'no'} | ${r.steps}/${r.maxSteps} | ${r.confirmations ?? '?'}/${r.expectedConfirmations} | ${fmt(r.p50Ms)} | ${fmt(r.p95Ms)} |${extra} ${r.costUsd ?? '?'} | ${r.notes} |`,
  );
}
console.log(`\n${summary.success}/${summary.total} succeeded (target ≥ ${TARGETS.success}/${scenarios.length}), step p50 ${fmt(summary.medianStepP50Ms)} (target ≤ 5 s), idle CPU ${summary.idleCpuPct} % (target ≤ 3 %).`);
if (tasks) {
  const slowReads = rows.filter((r) => r.readMs !== null && r.readMs > 15_000).map((r) => r.id);
  const fastKeys = rows.filter((r) => scenarios.find((s) => s.id === r.id)?.expect.pace === 'human' && r.keyGapMinMs < 70).map((r) => r.id);
  console.log(`Reads over 15 s: ${slowReads.join(', ') || 'none'}. Human-pace typing under 70 ms: ${fastKeys.join(', ') || 'none'}. Model calls in reads and consequential actions without a card: from the usage panel and the notes (targets 0).`);
}
const out = arg('out');
if (out) writeFileSync(out, `${JSON.stringify({ summary, rows }, null, 2)}\n`);
