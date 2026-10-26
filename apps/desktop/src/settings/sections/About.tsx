import { useRef, useState } from 'react';
import fr from '../../i18n/fr.json';
import { DemoTour } from '../../demo/DemoTour';
import { BrandMark } from '../../ui/BrandMark';
import { Button } from '../../ui/Button';
import { SettingRow, SettingsGroup } from '../../ui/Group';
import { UpdateRow } from '../../updates/UpdateRow';
// The app's version (tauri.conf.json carries the same number) and its production dependencies.
import { dependencies, version } from '../../../package.json';
// The pinned models and runtimes Ifa downloads or bundles, with their licences.
import models from '../../../../../scripts/models.json';

const t = fr.settings.about;

/** Credited models: one line per name (both ONNX Runtime builds are one), licence as pinned. */
export function modelCredits(list: readonly { id: string; label?: string; license?: string }[]): { name: string; licence: string }[] {
  const seen = new Map<string, string>();
  for (const m of list) {
    const name = m.label ?? m.id;
    const licence = !m.license || m.license.startsWith('unresolved') ? t.licenceUnconfirmed : m.license;
    if (!seen.has(name)) seen.set(name, licence);
  }
  return [...seen].map(([name, licence]) => ({ name, licence }));
}

/** Third-party packages of the interface (ours, `@ifa/*`, left out). */
const COMPONENTS = Object.keys(dependencies).filter((d) => !d.startsWith('@ifa/'));

// shortcut: no public address yet, so the links are disabled placeholders; once they exist, open them through a core command that checks the URL.
const LINKS = [
  { id: 'about.website', label: t.website },
  { id: 'about.source', label: t.source },
  { id: 'about.support', label: t.support, hint: t.supportHint },
] as const;

/** « À propos »: version, licence, links, privacy, and the credits of what Ifa is built on. */
export function About() {
  const [demo, setDemo] = useState(false);
  const launch = useRef<HTMLButtonElement>(null);
  return (
    <>
      <div className="about-head">
        <BrandMark size="about" />
      </div>
      <SettingsGroup>
        <SettingRow id="about.version" label={t.versionLabel} control={<span className="row-value">{version}</span>} />
        <UpdateRow />
        <SettingRow id="about.licence" label={t.licence} control={<span className="row-value">{t.licenceValue}</span>} />
        <SettingRow id="about.privacy" label={t.privacy} hint={t.privacyHint} control={null} />
        <SettingRow
          id="about.demo"
          label={t.demo.label}
          hint={t.demo.hint}
          control={
            <Button variant="secondary" ref={launch} onClick={() => setDemo(true)} aria-describedby="about.demo-label">
              {t.demo.launch}
            </Button>
          }
        />
      </SettingsGroup>
      <SettingsGroup id="about.links" title={t.links}>
        {LINKS.map((l) => (
          <SettingRow
            key={l.id}
            id={l.id}
            label={l.label}
            hint={'hint' in l ? l.hint : undefined}
            control={
              <Button variant="secondary" disabled aria-describedby={`${l.id}-label`}>
                {t.soon}
              </Button>
            }
          />
        ))}
      </SettingsGroup>
      <SettingsGroup id="about.credits" title={t.credits} footer={t.creditsHint}>
        {modelCredits(models).map((m, i) => (
          <SettingRow key={m.name} id={`about.model_${i}`} label={m.name} control={<span className="row-value">{m.licence}</span>} />
        ))}
        <SettingRow id="about.components" label={t.components} hint={`${COMPONENTS.join(', ')}. ${t.componentsLicences}`} control={null} />
      </SettingsGroup>
      {demo && (
        <DemoTour
          onExit={() => {
            setDemo(false);
            launch.current?.focus();
          }}
        />
      )}
    </>
  );
}
