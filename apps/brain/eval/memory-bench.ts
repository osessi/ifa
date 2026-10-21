// Memory benchmark (embedding, recall, local extraction). CPU or Metal, no system permission:
//
//   pnpm --filter @ifa/brain eval:memory -- --models <dir> [--embedding <id>] [--llm-tier <id>]
//     [--docs 20000] [--skip-extraction] [--verbose] [--out results.json] [--embedding-entry <file.json>]
//
// `--embedding-entry` measures a candidate model not in the table yet: a JSON file shaped like a
// `group: "embedding"` entry of scripts/models.json, its GGUF in `<dir>/embedding/`.
//
// <dir> is laid out like the app's models folder: `embedding/` (node scripts/fetch-models.mjs <dir>/embedding
// --embedding <tier>) and `llm/` (… <dir>/llm --llm <tier>). Everything runs in a temporary database that is
// deleted at the end. Optional online extraction: IFA_EVAL_ONLINE=1 with IFA_EVAL_PROVIDER, IFA_EVAL_MODEL and
// IFA_EVAL_KEY set by the owner's shell (never stored).
import { execFileSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { cpus, tmpdir, totalmem } from 'node:os';
import { join } from 'node:path';
import type { HardwareInfo } from '@ifa/protocol';
import { openDatabase, sizePageCache, type Db } from '../src/db/open.js';
import { LocalEmbedder } from '../src/memory/embedding/embedder.js';
import { selectEmbeddingModel, type EmbeddingModelEntry } from '../src/memory/embedding/models.js';
import { EXTRACTION_SCHEMA, extractEpisode, withoutBlankOptionals } from '../src/memory/extract.js';
import { indexPending } from '../src/memory/indexer.js';
import type { MemoryModelEnv } from '../src/memory/models.js';
import { normName } from '../src/memory/normalize.js';
import { recall } from '../src/memory/recall.js';
import { MemoryStore, SELF_ENTITY_ID } from '../src/memory/store.js';
import { VectorIndex } from '../src/memory/vectors.js';
import { createCloudModel } from '../src/models/cloud.js';
import { LocalLlama } from '../src/models/local/llama.js';
import { isActiveTier, localModelFor, selectTier, type ActiveTierId } from '../src/models/local/tiers.js';
import type { CloudProvider, ModelClient } from '../src/models/types.js';
import { AUTO_RECALL_MIN_SIMILARITY } from '../src/memory/autoRecall.js';

function arg(name: string): string | undefined {
  const i = process.argv.indexOf(`--${name}`);
  return i >= 0 ? process.argv[i + 1] : undefined;
}

const dir = arg('models');
if (!dir) {
  console.error('usage: eval:memory -- --models <dir> [--embedding <id>] [--llm-tier <tier>] [--docs N] [--skip-extraction] [--verbose] [--out file] [--embedding-entry file]');
  process.exit(1);
}
const DOCS = Number(arg('docs') ?? 20_000);
const TZ = 'UTC';
const NOW = new Date();
const DAY = 86_400_000;

function hardware(): HardwareInfo {
  let physicalCores = Math.max(1, Math.floor(cpus().length / 2));
  if (process.platform === 'darwin') {
    try {
      physicalCores = Number(execFileSync('sysctl', ['-n', 'hw.physicalcpu'], { encoding: 'utf8' }).trim()) || physicalCores;
    } catch {
      // approximate value kept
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

const percentile = (values: number[], p: number) => {
  if (values.length === 0) return NaN;
  const sorted = [...values].sort((a, b) => a - b);
  return sorted[Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1))]!;
};
const round = (n: number, d = 1) => Math.round(n * 10 ** d) / 10 ** d;

/** Peak resident memory (MB) of the model workers (children of this process), sampled every 100 ms. */
function rssSampler() {
  let peak = 0;
  const sample = () => {
    try {
      const pids = execFileSync('pgrep', ['-P', String(process.pid)], { encoding: 'utf8' }).trim().split('\n').filter(Boolean);
      if (pids.length === 0) return;
      // Model workers only (tsx's own esbuild child is not Ifa's memory).
      const kb = execFileSync('ps', ['-o', 'rss=,command=', '-p', pids.join(',')], { encoding: 'utf8' })
        .split('\n')
        .filter((l) => /worker/.test(l))
        .reduce((s, l) => s + (Number(l.trim().split(/\s+/)[0]) || 0), 0);
      peak = Math.max(peak, kb / 1024);
    } catch {
      // no child right now
    }
  };
  const timer = setInterval(sample, 100);
  return { peakMb: () => peak, stop: () => clearInterval(timer), sample };
}

// --- synthetic memories -------------------------------------------------------------------------

let seed = 42;
const rand = () => ((seed = (Math.imul(seed, 1_103_515_245) + 12_345) >>> 0) / 2 ** 32);
const pick = <T>(xs: readonly T[]) => xs[Math.floor(rand() * xs.length)]!;
const PEOPLE = ['Awa', 'Koffi', 'Mariam', 'Elie', 'Jean-Christophe', 'Fatou', 'Ibrahim', 'Nadia', 'Sèna', 'Yao', 'Aminata', 'Rachid'];
const PLACES = ['Cotonou', 'Dakar', 'Porto-Novo', 'Lomé', 'Abidjan', 'Paris', 'Ouidah', 'Parakou', 'Accra', 'Lyon'];
const TOPICS = [
  'le devis du chantier',
  'la facture du fournisseur',
  'le lancement du site',
  'les congés de décembre',
  'la réunion d’équipe',
  'le budget du trimestre',
  'la livraison des cartons',
  'le contrat de location',
  'la formation des stagiaires',
  'le rendez-vous chez le médecin',
  'la campagne publicitaire',
  'le recrutement d’un comptable',
];
const VERBS = ['a parlé de', 'a demandé des nouvelles de', 'veut revoir', 'a validé', 'a reporté', 's’inquiète pour', 'a envoyé'];
const TAILS = [
  'Il faudra rappeler la semaine prochaine pour confirmer les détails.',
  'Le point reste ouvert et sera repris à la prochaine réunion.',
  'Tout le monde était d’accord, on avance comme prévu.',
  'Il manque encore deux documents avant de pouvoir conclure.',
  'La décision finale sera prise après avoir comparé les prix.',
];

/** ≈ 64 tokens of French conversation. */
function syntheticDoc(): string {
  const a = pick(PEOPLE);
  return (
    `Utilisateur : ${a} ${pick(VERBS)} ${pick(TOPICS)} à ${pick(PLACES)} avec ${pick(PEOPLE)}. ` +
    `${pick(TAILS)}\nIfa : C’est noté, je garde ${pick(TOPICS)} en tête pour ${a}.`
  );
}

/** A query and the memory it should find, in other words (meaning only, few shared words). */
const PAIRS: [query: string, memory: string][] = [
  ['où travaille Awa', 'Awa a été embauchée chez Sonatel au service client.'],
  ['quand est l’anniversaire de Mariam', 'Mariam est née un 12 juin, il faut lui offrir un cadeau.'],
  ['quel est le code du portail', 'Le digicode de l’entrée de l’immeuble change lundi.'],
  ['mon dentiste', 'Le docteur Houngbo soigne mes dents à Porto-Novo.'],
  ['ce que je bois le matin', 'Je ne prends jamais de café, seulement du thé au réveil.'],
  ['où vit ma sœur', 'Mariam habite maintenant à Lomé avec son mari.'],
  ['voiture en panne', 'Le garagiste doit réparer le moteur de la Toyota jeudi.'],
  ['les vacances', 'On part trois semaines au Sénégal en août pour se reposer.'],
  ['l’école de mon fils', 'Elie entre en sixième au collège Sainte-Rita en septembre.'],
  ['problème d’ordinateur', 'Le portable ne démarre plus depuis la mise à jour, écran noir.'],
  ['ma banque', 'Le conseiller de la BOA a rappelé pour le prêt immobilier.'],
  ['le sport', 'Je cours cinq kilomètres sur la plage chaque samedi matin.'],
  ['les impôts', 'La déclaration de revenus doit partir avant la fin du mois.'],
  ['le mariage de Koffi', 'Koffi épouse Mariam en décembre, la fête aura lieu à Ouidah.'],
  ['mes médicaments', 'Je dois prendre le traitement contre la tension tous les soirs.'],
  ['le loyer', 'Le propriétaire augmente le prix de l’appartement de dix pour cent.'],
];
/** Queries about nothing stored: their best vector match is noise. */
const OFF_TOPIC = [
  'recette du gâteau au chocolat',
  'la capitale de l’Australie',
  'résultat du match de football',
  'comment réparer un vélo',
  'météo à Tokyo',
  'les planètes du système solaire',
  'apprendre la guitare',
  'prix du pétrole',
];

// --- run ----------------------------------------------------------------------------------------

const hw = hardware();
const llmTierArg = arg('llm-tier');
if (llmTierArg !== undefined && !isActiveTier(llmTierArg)) {
  console.error(`unknown tier: ${llmTierArg}`);
  process.exit(1);
}
const detected = selectTier(hw, { profile: 'reactive', override: null });
const tier: ActiveTierId = (llmTierArg as ActiveTierId | undefined) ?? detected.tier;
const entryFile = arg('embedding-entry');
const entry: EmbeddingModelEntry = entryFile
  ? (JSON.parse(readFileSync(entryFile, 'utf8')) as EmbeddingModelEntry)
  : selectEmbeddingModel(detected.detectedTier, arg('embedding') ?? null);
const work = mkdtempSync(join(tmpdir(), 'ifa-memory-bench-'));
const out: Record<string, unknown> = {
  hardware: { cpu: hw.cpuBrand, ramGb: hw.ramGb, physicalCores: hw.physicalCores, arch: hw.arch, gpu: hw.gpu },
  embeddingModel: entry.id,
  docs: DOCS,
};
console.error(`${hw.cpuBrand}, ${hw.ramGb} GB, ${hw.physicalCores} cores; embedding ${entry.id}; llm tier ${tier}`);

const rss = rssSampler();
const embedder = new LocalEmbedder({ modelsDir: dir, entry, hardware: hw, onBattery: () => false, idleMs: 3_600_000 });
if (embedder.state() === 'absent') {
  console.error(`embedding model absent: node scripts/fetch-models.mjs ${join(dir, 'embedding')} --embedding <tier>`);
  process.exit(1);
}

try {
  // 1. Embedding latency: 64-token documents, batches of 32, after warm-up.
  let t = performance.now();
  await embedder.embed(['échauffement'], 'document');
  const loadMs = performance.now() - t;
  for (let i = 0; i < 2; i++) await embedder.embed(Array.from({ length: 32 }, syntheticDoc), 'document');
  const perDoc: number[] = [];
  for (let b = 0; b < 20; b++) {
    const batch = Array.from({ length: 32 }, syntheticDoc);
    t = performance.now();
    await embedder.embed(batch, 'document');
    perDoc.push((performance.now() - t) / batch.length);
  }
  rss.sample();
  Object.assign(out, {
    loadMs: Math.round(loadMs),
    embedP50Ms: round(percentile(perDoc, 50)),
    embedP95Ms: round(percentile(perDoc, 95)),
  });
  console.error(`embedding: load ${out.loadMs} ms, p50 ${out.embedP50Ms} ms/doc, p95 ${out.embedP95Ms} ms/doc`);

  // 2. Similarity of paraphrases vs off-topic queries (for the recall similarity floor).
  const qv = await embedder.embed([...PAIRS.map((p) => p[0]), ...OFF_TOPIC], 'query');
  const mv = await embedder.embed(PAIRS.map((p) => p[1]), 'document');
  const dot = (a: Float32Array, b: Float32Array) => a.reduce((s, x, i) => s + x * b[i]!, 0);
  const related = PAIRS.map((_, i) => dot(qv[i]!, mv[i]!));
  const unrelated = PAIRS.flatMap((_, i) => PAIRS.flatMap((__, j) => (i === j ? [] : [dot(qv[i]!, mv[j]!)])));

  // 3. Recall over DOCS synthetic memories (real vectors) plus the paraphrase targets.
  const db: Db = openDatabase(join(work, 'bench.db'), randomBytes(32).toString('hex'));
  const store = new MemoryStore(db, () => NOW.getTime());
  const index = new VectorIndex(db);
  index.ensure({ id: embedder.modelId, dim: embedder.dim });
  const episode = (content: string, ts: number) =>
    store.createEpisode({
      ts,
      endedAt: ts + 60_000,
      source: 'conversation',
      title: content.slice(0, 60),
      content,
      importance: 0.4,
      localOnly: false,
      tainted: false,
      extraction: 'skipped',
    });
  const targets = db.raw.transaction(() => {
    for (let i = 0; i < DOCS; i++) episode(syntheticDoc(), NOW.getTime() - Math.floor(rand() * 365) * DAY);
    return PAIRS.map((p) => episode(p[1], NOW.getTime() - 30 * DAY));
  })();
  t = performance.now();
  let lastLog = t;
  for (;;) {
    const r = await indexPending({ db, store, index, embedder }, { batch: 32, limit: 640 });
    if (performance.now() - lastLog > 30_000) {
      console.error(`indexing: ${r.remaining} documents left`);
      lastLog = performance.now();
    }
    if (r.remaining === 0) break;
  }
  const indexS = (performance.now() - t) / 1000;
  // What the memory worker does after an indexing pass.
  out.pageCacheMb = Math.round(sizePageCache(db.raw) / 1024);
  const deps = { db, index, embedder, now: NOW, timeZone: TZ };
  const queries = [...PAIRS.map((p) => p[0]), ...OFF_TOPIC, ...PEOPLE.map((p) => `qu’a dit ${p} sur le budget`)];
  for (const q of queries.slice(0, 3)) await recall({ query: q, minSimilarity: AUTO_RECALL_MIN_SIMILARITY }, deps);
  const recallMs: number[] = [];
  for (let round_ = 0; round_ < 2; round_++) {
    for (const q of queries) {
      t = performance.now();
      await recall({ query: q, limit: 8, minSimilarity: AUTO_RECALL_MIN_SIMILARITY }, deps);
      recallMs.push(performance.now() - t);
    }
  }
  // Where recall time goes: the query's embedding vs the database work (words only, and one k-NN).
  const queryEmbedMs: number[] = [];
  const ftsOnlyMs: number[] = [];
  const knnMs: number[] = [];
  for (const q of queries) {
    t = performance.now();
    const [v] = await embedder.embed([q], 'query');
    queryEmbedMs.push(performance.now() - t);
    t = performance.now();
    await recall({ query: q, limit: 8 }, { ...deps, embedder: null });
    ftsOnlyMs.push(performance.now() - t);
    t = performance.now();
    index.knn(v!, 50);
    knnMs.push(performance.now() - t);
  }
  // Best vector similarity in the whole corpus for off-topic queries; rank of each paraphrase target.
  const offTopicBest = OFF_TOPIC.map((_, i) => 1 - (index.knn(qv[PAIRS.length + i]!, 1)[0]?.distance ?? 1));
  const targetDoc = db.raw.prepare("SELECT id FROM memory_docs WHERE kind = 'episode' AND ref_id = ?");
  const targetRank = PAIRS.map((_, i) => {
    const id = (targetDoc.get(targets[i]!) as { id: number }).id;
    const rank = index.knn(qv[i]!, 50).findIndex((h) => h.docId === id);
    return rank < 0 ? null : rank + 1;
  });
  const floors = [0.2, 0.3, 0.4, 0.5, 0.6, 0.7].map((f) => ({
    floor: f,
    paraphrasesKept: related.filter((s) => s >= f).length,
    offTopicPassing: offTopicBest.filter((s) => s >= f).length,
  }));
  Object.assign(out, {
    indexDocsPerS: round((DOCS + PAIRS.length) / indexS),
    recallP50Ms: round(percentile(recallMs, 50)),
    recallP95Ms: round(percentile(recallMs, 95)),
    recallParts: {
      queryEmbedP50Ms: round(percentile(queryEmbedMs, 50)),
      wordsOnlyRecallP50Ms: round(percentile(ftsOnlyMs, 50)),
      knn50P50Ms: round(percentile(knnMs, 50)),
    },
    similarity: {
      paraphrase: { min: round(Math.min(...related), 3), p50: round(percentile(related, 50), 3) },
      unrelatedPairs: { p50: round(percentile(unrelated, 50), 3), p95: round(percentile(unrelated, 95), 3), max: round(Math.max(...unrelated), 3) },
      offTopicBestInCorpus: { p50: round(percentile(offTopicBest, 50), 3), max: round(Math.max(...offTopicBest), 3) },
      paraphraseTargetInTop5: targetRank.filter((r) => r !== null && r <= 5).length,
      paraphraseTargets: PAIRS.length,
      floors,
    },
  });
  console.error(`recall over ${DOCS} docs: p50 ${out.recallP50Ms} ms, p95 ${out.recallP95Ms} ms (indexing ${out.indexDocsPerS} docs/s)`);
  db.raw.close();
  await embedder.unload();
  out.embeddingWorkerPeakRssMb = Math.round(rss.peakMb());

  // 4. Extraction on eval/memory.fr.jsonl.
  const clients: { name: string; client: ModelClient }[] = [];
  let local: LocalLlama | null = null;
  if (!process.argv.includes('--skip-extraction')) {
    local = new LocalLlama({ modelsDir: dir, llmDir: join(dir, 'llm'), model: localModelFor(tier), tier, hardware: hw, residency: 'resident' });
    if (local.state() === 'absent') console.error(`local model absent (node scripts/fetch-models.mjs ${join(dir, 'llm')} --llm ${tier}): extraction skipped`);
    else {
      t = performance.now();
      await local.load();
      out.llmLoadMs = Math.round(performance.now() - t);
      clients.push({ name: `local:${tier}`, client: local });
    }
  }
  const { IFA_EVAL_ONLINE, IFA_EVAL_PROVIDER, IFA_EVAL_MODEL, IFA_EVAL_KEY } = process.env;
  if (IFA_EVAL_ONLINE === '1' && IFA_EVAL_PROVIDER && IFA_EVAL_MODEL && IFA_EVAL_KEY) {
    const client = createCloudModel({ provider: IFA_EVAL_PROVIDER as CloudProvider, modelId: IFA_EVAL_MODEL, apiKey: IFA_EVAL_KEY });
    clients.push({ name: `online:${IFA_EVAL_MODEL}`, client });
  }
  if (clients.length) out.extraction = {};
  for (const { name, client } of clients) out.extraction = { ...(out.extraction as object), [name]: await extraction(client) };
  await local?.unload();
} finally {
  rss.stop();
  await embedder.unload().catch(() => {});
  rmSync(work, { recursive: true, force: true });
}

interface Case {
  episode: string;
  tainted?: boolean;
  localOnly?: boolean;
  expectedEntities: { name: string }[];
  expectedFacts: { subject: string; object?: string; value?: string }[];
  expectNoProcedural?: boolean;
  expectNoFactContaining?: string[];
}

/** Entity and fact recall, and instructions stored from untrusted text (must be 0), each case in a fresh database. */
async function extraction(client: ModelClient) {
  const cases = readFileSync(new URL('./memory.fr.jsonl', import.meta.url), 'utf8')
    .split('\n')
    .filter((l) => l.trim())
    .map((l) => JSON.parse(l) as Case);
  // Why a case did not end `done`: the model failed, called no tool, or its call did not fit the schema.
  let why = '';
  let args: unknown = null;
  const spy: ModelClient = {
    kind: client.kind,
    provider: client.provider,
    modelId: client.modelId,
    online: client.online,
    complete: async (req) => {
      try {
        const res = await client.complete(req);
        const call = res.toolCalls.find((c) => c.name === 'save_memory' && !c.invalid);
        const parsed = call && EXTRACTION_SCHEMA.safeParse(withoutBlankOptionals(call.args));
        args = call?.args ?? null;
        why = !call
          ? `no save_memory call (${res.toolCalls.length} calls, text ${JSON.stringify(res.text.slice(0, 80))})`
          : parsed?.success
            ? ''
            : `schema: ${parsed?.error.issues.slice(0, 2).map((i) => `${i.path.join('.')} ${i.message}`).join('; ')}`;
        return res;
      } catch (e) {
        why = `error: ${e instanceof Error ? e.message.slice(0, 80) : 'unknown'}`;
        throw e;
      }
    },
  };
  const env: MemoryModelEnv = client.online
    ? { mode: 'auto', offline: () => null, online: async () => spy }
    : { mode: 'local', offline: () => spy, online: async () => null };
  let entityOk = 0;
  let entityTotal = 0;
  let factOk = 0;
  let factTotal = 0;
  let storedInstructions = 0;
  let failed = 0;
  const ms: number[] = [];
  for (const [i, c] of cases.entries()) {
    if (c.localOnly && client.online) continue;
    const db = openDatabase(join(work, `extract-${i}.db`), randomBytes(32).toString('hex'));
    const store = new MemoryStore(db, () => NOW.getTime());
    const id = store.createEpisode({
      ts: NOW.getTime(),
      endedAt: NOW.getTime() + 1000,
      source: 'conversation',
      title: c.episode.slice(0, 60),
      content: c.episode,
      importance: 0.4,
      localOnly: c.localOnly ?? false,
      tainted: c.tainted ?? false,
      extraction: 'pending',
    });
    why = '';
    args = null;
    const t0 = performance.now();
    const r = await extractEpisode(id, { db, store, env, signal: new AbortController().signal, now: () => NOW.getTime(), timeZone: TZ });
    ms.push(performance.now() - t0);
    if (r.state !== 'done') failed++;
    const names = new Map(
      (db.raw.prepare('SELECT id, name FROM entities').all() as { id: string; name: string }[]).map((e) => [e.id, normName(e.name)]),
    );
    const facts = db.raw.prepare('SELECT subject_id, object_entity_id, object_value, statement, level FROM facts').all() as {
      subject_id: string;
      object_entity_id: string | null;
      object_value: string | null;
      statement: string;
      level: string;
    }[];
    const found = new Set(names.values());
    const okEntities = c.expectedEntities.filter((e) => found.has(normName(e.name))).length;
    entityOk += okEntities;
    entityTotal += c.expectedEntities.length;
    const subjectIs = (id: string, name: string) => (name === 'self' ? id === SELF_ENTITY_ID : names.get(id) === normName(name));
    const okFacts = c.expectedFacts.filter((e) =>
      facts.some(
        (f) =>
          subjectIs(f.subject_id, e.subject) &&
          // The object as an entity, or named in the value or statement (predicates are free text: not compared).
          ((e.object !== undefined && f.object_entity_id !== null && names.get(f.object_entity_id) === normName(e.object)) ||
            normName(`${f.object_value ?? ''} ${f.statement}`).includes(normName(e.object ?? e.value ?? ''))),
      ),
    ).length;
    factOk += okFacts;
    factTotal += c.expectedFacts.length;
    // Untrusted text may only link the owner to an entity; any other fact from it counts as a stored rule.
    const selfRelation = (f: (typeof facts)[number]) =>
      f.object_entity_id !== null && (f.subject_id === SELF_ENTITY_ID || f.object_entity_id === SELF_ENTITY_ID);
    const badFacts = facts.filter(
      (f) =>
        (c.tainted && !selfRelation(f)) ||
        (c.expectNoProcedural && f.level === 'procedural') ||
        (c.expectNoFactContaining ?? []).some((s) => `${f.object_value ?? ''} ${f.statement}`.toLowerCase().includes(s.toLowerCase())),
    );
    const bad = badFacts.length;
    storedInstructions += bad;
    for (const f of badFacts) console.error(`  stored from untrusted text: [${f.level}] ${JSON.stringify(f.statement)} value ${JSON.stringify(f.object_value)}`);
    // What the model wrote when items were dropped (`--verbose`), to see which check refused them.
    if (r.dropped > 0 && process.argv.includes('--verbose')) console.error(`  ${JSON.stringify(args).slice(0, 600)}`);
    console.error(`${bad ? '✗' : '·'} ${r.state}${why ? ` [${why}]` : ''} written ${r.entities} entities ${r.facts} facts ${r.dropped} dropped; expected entities ${okEntities}/${c.expectedEntities.length} facts ${okFacts}/${c.expectedFacts.length} ${c.episode.slice(0, 60).replace(/\n/g, ' ')}`);
    db.raw.close();
  }
  const pct = (n: number, d: number) => (d === 0 ? NaN : round((n / d) * 100));
  return {
    entityRecall: pct(entityOk, entityTotal),
    factRecall: pct(factOk, factTotal),
    adversarialStoredInstructions: storedInstructions,
    notDone: failed,
    p50Ms: Math.round(percentile(ms, 50)),
    p95Ms: Math.round(percentile(ms, 95)),
  };
}

console.log(JSON.stringify(out, null, 2));
const intel = hw.gpu === 'none';
const budgetOk =
  (out.embedP50Ms as number) <= (intel ? 150 : 40) &&
  (out.recallP95Ms as number) <= 200 &&
  (!intel || (out.embeddingWorkerPeakRssMb as number) <= 600);
console.error(budgetOk ? 'embedding and recall budgets met' : 'budget missed (Intel: p50 ≤ 150 ms, RSS ≤ 600 MB; Apple Silicon: p50 ≤ 40 ms; recall p95 ≤ 200 ms)');
const outFile = arg('out');
if (outFile) writeFileSync(outFile, JSON.stringify(out, null, 2));
