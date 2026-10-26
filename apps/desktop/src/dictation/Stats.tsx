import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../i18n/fr.json';
import { fmt } from '../i18n/format';
import { SettingsGroup } from '../ui/Group';
import { PlainText } from '../ui/PlainText';
import { parseStats, type StatsSummary } from './rulesLogic';

const t = fr.dictation;
const number = new Intl.NumberFormat('fr-FR', { maximumFractionDigits: 0 });

/** « 42 min », « 3 h 05 ». */
export function savedText(minutes: number): string {
  const m = Math.round(minutes);
  return m < 60 ? fmt(t.stats.minutes, { n: m }) : fmt(t.stats.hours, { h: Math.floor(m / 60), m: String(m % 60).padStart(2, '0') });
}

/** The numbers, drawn as tiles; `stats` from the core (or a fixture in the gallery). */
export function StatsView({ stats }: { stats: StatsSummary | null | undefined }) {
  const tiles: [string, string][] = stats
    ? [
        [number.format(stats.words), t.stats.words],
        [number.format(stats.wordsPerMinute), t.stats.wpm],
        [savedText(stats.minutesSaved), t.stats.saved],
        [number.format(stats.streak), t.stats.streak],
        [number.format(stats.todayWords), t.stats.today],
      ]
    : [];
  return (
    <SettingsGroup id="dictation.stats" title={t.statsGroup} footer={t.statsHint}>
      {stats === null && <p className="hint">{t.stats.unavailable}</p>}
      {stats && stats.dictations === 0 && <p className="hint">{t.stats.none}</p>}
      {stats && stats.dictations > 0 && (
        <>
          <dl className="dict-tiles">
            {tiles.map(([value, label]) => (
              <div key={label} className="dict-tile">
                <dt>{label}</dt>
                <dd>{value}</dd>
              </div>
            ))}
          </dl>
          {stats.topApps.length > 0 && (
            <div className="dict-apps">
              <span className="dict-apps-title">{t.stats.topApps}</span>
              <ol className="list">
                {stats.topApps.map(([app, words]) => (
                  <li key={app} className="list-row">
                    <span className="dict-mono">
                      <PlainText value={app} max={60} />
                    </span>
                    <span className="row-value">{fmt(t.stats.appWords, { n: number.format(words) })}</span>
                  </li>
                ))}
              </ol>
            </div>
          )}
        </>
      )}
    </SettingsGroup>
  );
}

/** « Statistiques », read once when the section opens (no polling). */
export function DictationStats() {
  const [stats, setStats] = useState<StatsSummary | null | undefined>(undefined);
  useEffect(() => {
    invoke<unknown>('dictation_stats')
      .then((s) => setStats(parseStats(s)))
      .catch(() => setStats(null));
  }, []);
  return <StatsView stats={stats} />;
}
