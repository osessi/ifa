import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import fr from '../../i18n/fr.json';
import { validateFirstName } from '../../daily/settingsLogic';
import { Field } from '../../ui/Field';
import { StepFrame, type Nav } from '../StepFrame';

const t = fr.setup.name;
const FIRST_NAME_KEY = 'user.first_name';

/** « Comment voulez-vous que je vous appelle ? »: the first name, optional, checked as in the settings. */
export function Name({ nav, onNext }: { nav: Nav; onNext: () => void }) {
  const [name, setName] = useState('');
  const [saved, setSaved] = useState('');
  const [invalid, setInvalid] = useState(false);

  useEffect(() => {
    invoke<unknown>('settings_get', { key: FIRST_NAME_KEY })
      .then((v) => {
        if (typeof v !== 'string') return;
        setName(v);
        setSaved(v);
      })
      .catch(() => undefined);
  }, []);

  const next = () => {
    const v = validateFirstName(name);
    if (v === null) return setInvalid(true);
    setInvalid(false);
    if (v !== saved) void invoke('setup_set', { key: FIRST_NAME_KEY, value: v || null }).catch(() => undefined);
    onNext();
  };

  return (
    <StepFrame title={t.title} body={t.body} nav={nav} onNext={next}>
      <div className="setup-field">
        <Field label={t.nameLabel} error={invalid ? t.nameInvalid : undefined}>
          <input
            type="text"
            value={name}
            autoComplete="given-name"
            spellCheck={false}
            placeholder={t.namePlaceholder}
            onChange={(e) => {
              setName(e.target.value);
              setInvalid(false);
            }}
            onKeyDown={(e) => {
              if (e.key === 'Enter') {
                e.preventDefault();
                next();
              }
            }}
          />
        </Field>
      </div>
    </StepFrame>
  );
}
