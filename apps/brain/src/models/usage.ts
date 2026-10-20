import type { Db } from '../db/open.js';
import { getSetting } from '../settings/store.js';
import { modelInfo, readCustomModels } from './custom.js';
import type { ModelInfo, ModelProvider, Role } from './types.js';

export interface UsageRecord {
  /** Millisecondes depuis l'époque Unix. */
  ts: number;
  turnId: string;
  role: Role;
  provider: ModelProvider;
  model: string;
  /** Point d'accès, pour `openai-compatible`. */
  baseUrl?: string;
  inputTokens: number;
  outputTokens: number;
}

export interface UsageRow {
  /** Jour local, `AAAA-MM-JJ`. */
  day: string;
  provider: string;
  model: string;
  inputTokens: number;
  outputTokens: number;
  /** `null` : prix inconnu (modèle hors catalogue ou prix non confirmé). */
  costUsd: number | null;
}

/**
 * Coût en dollars d'après la fiche (catalogue ou prix saisis par l'utilisateur) ; `null` si un
 * prix est inconnu. Tous les jetons d'entrée au prix de base (voir `CatalogEntry.priceInPerM`).
 */
export function costUsd(info: ModelInfo | null, inputTokens: number, outputTokens: number): number | null {
  if (!info || info.priceInPerM === null || info.priceOutPerM === null) return null;
  return (inputTokens * info.priceInPerM + outputTokens * info.priceOutPerM) / 1_000_000;
}

/** Enregistre un appel et rend son coût (`null` : inconnu). */
export function recordUsage(db: Db, record: UsageRecord): number | null {
  const custom = readCustomModels({ get: (key) => getSetting(db, key) });
  const { provider, model, baseUrl } = record;
  const cost = costUsd(modelInfo({ provider, model, ...(baseUrl ? { baseUrl } : {}) }, custom), record.inputTokens, record.outputTokens);
  db.raw
    .prepare(
      `INSERT INTO model_usage (ts, turn_id, role, provider, model, input_tokens, output_tokens, cost_usd)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
    )
    .run(record.ts, record.turnId, record.role, provider, model, record.inputTokens, record.outputTokens, cost);
  return cost;
}

/** Début du jour local de `now`, moins `daysBack` jours. */
function localDayStart(now: Date, daysBack = 0): number {
  return new Date(now.getFullYear(), now.getMonth(), now.getDate() - daysBack).getTime();
}

/** Dépense connue du jour local de `now` (les coûts inconnus ne comptent pas). */
export function todayCostUsd(db: Db, now: Date): number {
  const row = db.raw
    .prepare('SELECT COALESCE(SUM(cost_usd), 0) AS total FROM model_usage WHERE ts >= ?')
    .get(localDayStart(now)) as { total: number };
  return row.total;
}

/**
 * Consommation des `days` derniers jours locaux (aujourd'hui compris), par jour, fournisseur et
 * modèle, du plus récent au plus ancien. `costUsd` est nul si un appel du groupe a un coût inconnu.
 */
export function usageSummary(db: Db, days: number, now: Date = new Date()): UsageRow[] {
  return db.raw
    .prepare(
      `SELECT date(ts / 1000, 'unixepoch', 'localtime') AS day, provider, model,
              SUM(input_tokens) AS inputTokens, SUM(output_tokens) AS outputTokens,
              CASE WHEN COUNT(cost_usd) = COUNT(*) THEN SUM(cost_usd) END AS costUsd
       FROM model_usage WHERE ts >= ?
       GROUP BY day, provider, model
       ORDER BY day DESC, provider, model`,
    )
    .all(localDayStart(now, days - 1)) as UsageRow[];
}

/**
 * Plafond quotidien facultatif `models.daily_cap_usd` (défaut `null` : désactivé). Atteint
 * quand la dépense connue du jour l'égale ou le dépasse.
 */
export function capReached(db: Db, now: Date): boolean {
  const cap = getSetting(db, 'models.daily_cap_usd');
  if (typeof cap !== 'number' || !Number.isFinite(cap) || cap < 0) return false;
  return todayCostUsd(db, now) >= cap;
}
