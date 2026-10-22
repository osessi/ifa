import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../../i18n/fr.json';
import { fmt } from '../../i18n/format';
import { Button } from '../../ui/Button';
import { Kbd } from '../../ui/Kbd';
import { PlainText } from '../../ui/PlainText';
import { permissionCards, type SetupCtx } from '../flow';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.done;

/** Last screen: what was set up, « Tout régler » and « Commencer » (setup completed once). */
export function Done({ nav, ctx, shortcut }: { nav: Nav; ctx: SetupCtx; shortcut: string }) {
  const [firstName, setFirstName] = useState('');
  const [busy, setBusy] = useState(false);
  const sent = useRef(false);
  useEffect(() => {
    invoke<unknown>('settings_get', { key: 'user.first_name' })
      .then((v) => typeof v === 'string' && setFirstName(v))
      .catch(() => undefined);
  }, []);

  const start = () => {
    if (sent.current) return;
    sent.current = true;
    setBusy(true);
    // The core closes the window; on failure the owner can press again.
    void invoke('setup_complete').catch(() => {
      sent.current = false;
      setBusy(false);
    });
  };
  const cards = permissionCards(ctx);
  const presets: Record<string, { title: string }> = fr.setup.models.presets;
  // « Pro » holds both premium presets; the vendor is in the settings.
  const preset = ctx.preset === null ? '—' : (presets[ctx.preset === 'premium_openai' ? 'premium' : ctx.preset]?.title ?? t.custom);
  const [before, after] = t.body.split('{shortcut}');

  return (
    <StepFrame title={t.title} nav={nav} onNext={start} nextLabel={t.start} nextDisabled={busy} footerExtra={
      <Button variant="secondary" onClick={() => void invoke('settings_open', {}).catch(() => undefined)}>
        {t.settings}
      </Button>
    }>
      <p className="setup-lead">
        {before}
        <Kbd shortcut={shortcut} />
        {after}
      </p>
      <dl className="setup-summary" aria-label={t.summary}>
        <dt>{t.firstName}</dt>
        <dd>{firstName ? <PlainText value={firstName} max={40} /> : t.noFirstName}</dd>
        <dt>{t.preset}</dt>
        <dd>{preset}</dd>
        <dt>{t.voice}</dt>
        <dd>{ctx.enrolled ? t.voiceEnrolled : t.voiceNot}</dd>
        <dt>{t.permissions}</dt>
        <dd>{fmt(t.permissionsCount, { n: cards.filter((c) => ctx.permissions[c] === 'granted').length, total: cards.length })}</dd>
      </dl>
    </StepFrame>
  );
}
