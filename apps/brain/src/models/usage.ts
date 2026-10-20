import type { Db } from '../db/open.js';
import { getSetting } from '../settings/store.js';
import { catalogEntry } from './catalog.js';
import type { ModelProvider, Role } from './types.js';

export interface UsageRecord {
  /** Millisecondes depuis l'époque Unix. */
  ts: number;
  turnId: string;
  role: Role;
  provider: ModelProvider;
  model: string;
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

/** Coût en dollars d'après le catalogue ; `null` si le modèle ou son prix est inconnu. */
export function costUsd(provider: ModelProvider, model: string, inputTokens: number, outputTokens: number): number | null {
  const entry = catalogEntry(model, provider);
  if (!entry || entry.priceInPerM === null || entry.priceOutPerM === null) return null;
  return (inputTokens * entry.priceInPerM + outputTokens * entry.priceOutPerM) / 1_000_000;
}

/** Enregistre un appel et rend son coût (`null` : inconnu). */
export function recordUsage(db: Db, record: UsageRecord): number | null {
  const cost = costUsd(record.provider, record.model, record.inputTokens, record.outputTokens);
  db.raw
    .prepare(
      `INSERT INTO model_usage (ts, turn_id, role, provider, model, input_tokens, output_tokens, cost_usd)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?)`,
    )
    .run(record.ts, record.turnId, record.role, record.provider, record.model, record.inputTokens, record.outputTokens, cost);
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
