import { useEffect, useRef, type ReactNode } from 'react';
import fr from '../i18n/fr.json';
import { Button } from '../ui/Button';

const t = fr.setup;

/** What the footer offers on every screen; `null` hides the button. */
export interface Nav {
  back: (() => void) | null;
  skip: (() => void) | null;
}

interface Props {
  title: string;
  body?: string;
  nav: Nav;
  onNext: () => void;
  nextLabel?: string;
  nextDisabled?: boolean;
  /** Content starts at the top (long screens) instead of being centred. */
  top?: boolean;
  /** Above the title (the orb on the welcome screen). */
  hero?: ReactNode;
  /** A secondary action before the primary button (« Tout régler »). */
  footerExtra?: ReactNode;
  children?: ReactNode;
}

/** One screen of the assistant: title, body, content, then « Retour », « Plus tard » and the
 *  primary « Continuer » (the only primary button of the screen). */
export function StepFrame({ title, body, nav, onNext, nextLabel, nextDisabled, top, hero, footerExtra, children }: Props) {
  const heading = useRef<HTMLHeadingElement>(null);
  // VoiceOver reads the new screen from its title.
  useEffect(() => heading.current?.focus({ preventScroll: true }), []);
  return (
    <>
      <div className="setup-body" data-top={top || undefined}>
        <div className="setup-step">
          {hero}
          <h1 ref={heading} tabIndex={-1} className="setup-title">
            {title}
          </h1>
          {body && <p className="setup-lead">{body}</p>}
          {children}
        </div>
      </div>
      <footer className="setup-footer">
        {nav.back && (
          <Button variant="plain" onClick={nav.back}>
            {t.back}
          </Button>
        )}
        <span className="setup-spacer" />
        {nav.skip && (
          <Button variant="secondary" onClick={nav.skip}>
            {t.later}
          </Button>
        )}
        {footerExtra}
        <Button variant="primary" disabled={nextDisabled} onClick={onNext}>
          {nextLabel ?? t.continue}
        </Button>
      </footer>
    </>
  );
}
