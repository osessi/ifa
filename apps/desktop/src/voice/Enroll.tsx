import { useState } from 'react';
import fr from '../i18n/fr.json';
import { Button } from '../ui/Button';
import { EnrollFlow } from './EnrollFlow';

const t = fr.voice.enroll;

/** Enrollment window, opened from the settings' voice section. */
export function Enroll() {
  const [done, setDone] = useState(false);
  const close = () => void import('@tauri-apps/api/window').then((w) => w.getCurrentWindow().close());
  return (
    <main className="enroll-window">
      <h1>{t.title}</h1>
      <EnrollFlow onDone={() => setDone(true)} />
      {done && (
        <>
          <p>{t.done}</p>
          <Button variant="primary" onClick={close}>
            {t.close}
          </Button>
        </>
      )}
    </main>
  );
}
