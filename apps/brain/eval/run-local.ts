// Banc d'essai du modèle local (processeur ou Metal, aucune autorisation système) :
//
//   pnpm --filter @ifa/brain eval:local -- --tier <palier> --models <dossier des GGUF> [--out résultats.json]
//
// Mesure la précision du routage (classifieur), du nom d'outil et des arguments sur
// eval/commands.fr.jsonl, et la latence p50/p95 après échauffement. Les outils ne sont jamais
// exécutés : seuls les appels rendus par le modèle sont comparés.
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { cpus, totalmem } from 'node:os';
import type { HardwareInfo } from '@ifa/protocol';
import { LOCAL_AGENT_PROMPT_FR } from '../src/agent/prompts.fr.js';
import { classify, type Route } from '../src/models/local/classifier.js';
import { LocalLlama } from '../src/models/local/llama.js';
import { isActiveTier, localModelFor } from '../src/models/local/tiers.js';
import { createRegistry } from '../src/tools/registry.js';

interface Case {
  text: string;
  route: Route;
  tool?: string;
  args?: Record<string, unknown>;
}

function arg(name: string): string | undefined {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 ? process.argv[i + 1] : undefined;
}

const tier = arg('tier') ?? 'cpu-s';
const dir = arg('models');
if (!isActiveTier(tier) || !dir) {
  console.error('usage: eval:local -- --tier <cpu-s|cpu-m|metal-s|metal-m|metal-l> --models <dossier> [--out fichier]');
  process.exit(1);
}

function hardware(): HardwareInfo {
  let physicalCores = Math.max(1, Math.floor(cpus().length / 2));
  if (process.platform === 'darwin') {
    try {
      physicalCores = Number(execFileSync('sysctl', ['-n', 'hw.physicalcpu'], { encoding: 'utf8' }).trim()) || physicalCores;
    } catch {
      // valeur approchée gardée
    }
  }
  const arm = process.arch === 'arm64';
  return {
    os: process.platform === 'darwin' ? 'macos' : process.platform === 'win32' ? 'windows' : 'linux',
    arch: arm ? 'aarch64' : 'x86_64',
    appleSilicon: process.platform === 'darwin' && arm,
    ramGb: Math.round(totalmem() / 1024 ** 3),
    physicalCores,
    gpu: process.platform === 'darwin' && arm ? 'metal' : 'none',
    vramGb: null,
    onBattery: false,
    cpuBrand: cpus()[0]?.model ?? '',
  };
}

const norm = (v: unknown) => (typeof v === 'string' ? v.trim().toLocaleLowerCase('fr') : v);
const argsMatch = (expected: Record<string, unknown>, actual: unknown): boolean =>
  typeof actual === 'object' &&
  actual !== null &&
  Object.entries(expected).every(([k, v]) => norm((actual as Record<string, unknown>)[k]) === norm(v));

const percentile = (values: number[], p: number) => {
  if (values.length === 0) return NaN;
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.min(sorted.length - 1, Math.ceil((p / 100) * sorted.length) - 1)]!;
};

const cases: Case[] = readFileSync(new URL('./commands.fr.jsonl', import.meta.url), 'utf8')
  .split('\n')
  .filter((l) => l.trim())
  .map((l) => JSON.parse(l) as Case);

const hw = hardware();
const model = localModelFor(tier);
const tools = createRegistry({
  core: { request: async () => ({}) } as never,
  fetch: (async () => new Response('{}')) as typeof fetch,
  settings: { get: () => null },
  now: () => new Date(),
  // Schemas only (memory tools included): no tool runs, the database is never opened.
  memory: { db: {} as never, index: null, embedder: () => null, kick: () => {} },
}).toJsonSchemas();
const local = new LocalLlama({ modelsDir: dir, llmDir: dir, model, tier, hardware: hw, residency: 'resident' });
if (local.state() === 'absent') {
  console.error(`modèle absent : node scripts/fetch-models.mjs ${dir} --llm ${tier}`);
  process.exit(1);
}

const turn = (text: string) =>
  local.complete({
    system: LOCAL_AGENT_PROMPT_FR,
    messages: [{ role: 'user', content: text }],
    tools,
    signal: AbortSignal.timeout(60_000),
    maxOutputTokens: 256,
  });

console.error(`palier ${tier}, ${model.label}, ${hw.cpuBrand}, ${hw.ramGb} Go, ${hw.physicalCores} cœurs`);
const loadStart = performance.now();
await local.load();
const loadMs = performance.now() - loadStart;
// Échauffement : préfixes (consigne du classifieur, outils) en cache, non mesuré.
for (const c of cases.slice(0, 2)) {
  await classify(c.text, local, { timeoutMs: 60_000 }).catch(() => {});
  await turn(c.text).catch(() => {});
}

const rows: unknown[] = [];
let routeOk = 0;
let toolOk = 0;
let toolTotal = 0;
let argsOk = 0;
let argsTotal = 0;
let classifyTimeouts = 0;
const classifyMs: number[] = [];
const simpleMs: number[] = [];
for (const c of cases) {
  const t0 = performance.now();
  let route: Route | 'error';
  try {
    route = await classify(c.text, local);
  } catch {
    route = 'error';
    classifyTimeouts++;
  }
  const t1 = performance.now();
  classifyMs.push(t1 - t0);
  if (route === c.route) routeOk++;
  let tool: string | null = null;
  let args: unknown = null;
  let text = '';
  let outputTokens = 0;
  if (c.route === 'simple') {
    const result = await turn(c.text).catch((e: unknown) => ({ text: `erreur : ${String(e)}`, toolCalls: [], usage: { inputTokens: 0, outputTokens: 0 } }));
    outputTokens = result.usage.outputTokens;
    simpleMs.push(performance.now() - t0);
    tool = result.toolCalls[0]?.name ?? null;
    args = result.toolCalls[0]?.args ?? null;
    text = result.text;
    toolTotal++;
    if (tool === c.tool) toolOk++;
    if (c.args) {
      argsTotal++;
      if (tool === c.tool && argsMatch(c.args, args)) argsOk++;
    }
  }
  rows.push({ ...c, got: { route, tool, args, text: text.slice(0, 200) }, classifyMs: Math.round(t1 - t0), ms: Math.round(performance.now() - t0), outputTokens });
  console.error(`${route === c.route ? '✓' : '✗'} ${c.route}→${route} ${c.tool ? `${tool === c.tool ? '✓' : '✗'} ${tool}` : ''} ${c.text}`);
}

const pct = (n: number, d: number) => (d === 0 ? NaN : Math.round((n / d) * 1000) / 10);
const summary = {
  tier,
  model: model.id,
  hardware: { cpu: hw.cpuBrand, ramGb: hw.ramGb, physicalCores: hw.physicalCores, arch: hw.arch },
  loadMs: Math.round(loadMs),
  routing: pct(routeOk, cases.length),
  toolName: pct(toolOk, toolTotal),
  toolArgs: pct(argsOk, argsTotal),
  classifyTimeouts,
  classifyP50Ms: Math.round(percentile(classifyMs, 50)),
  classifyP95Ms: Math.round(percentile(classifyMs, 95)),
  simpleP50Ms: Math.round(percentile(simpleMs, 50)),
  simpleP95Ms: Math.round(percentile(simpleMs, 95)),
};
console.log(JSON.stringify(summary, null, 2));
const pass = summary.routing >= 85 && summary.toolName >= 85 && summary.simpleP50Ms <= 2500;
console.error(pass ? 'seuils atteints' : 'seuils non atteints (routage ≥ 85 %, nom d’outil ≥ 85 %, p50 ≤ 2,5 s)');
if (tier === 'cpu-s' && summary.toolName < 85) {
  console.error('nom d’outil < 85 % : mesurer aussi --tier cpu-m ; s’il passe, suggestedFor: [\'cpu-s\'] dans tiers.ts');
}
const out = arg('out');
if (out) writeFileSync(out, JSON.stringify({ summary, rows }, null, 2));
await local.unload();
