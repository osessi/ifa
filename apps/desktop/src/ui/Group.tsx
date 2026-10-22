import type { ReactNode } from 'react';

/** Grouped rows, as in macOS System Settings. */
export function SettingsGroup({ id, title, footer, children }: { id?: string; title?: string; footer?: string; children: ReactNode }) {
  return (
    <section className="ui-group" id={id}>
      {title && <h3 className="ui-group-title">{title}</h3>}
      <div className="ui-group-rows">{children}</div>
      {footer && <p className="ui-group-footer">{footer}</p>}
    </section>
  );
}

interface RowProps {
  /** Anchor used by the settings search and deep links. */
  id: string;
  label: string;
  hint?: string;
  control: ReactNode;
  children?: ReactNode;
}

/**
 * One setting: a group named by its label and described by its hint, so VoiceOver reads both on entering it; a
 * hint that changes (an error replacing it) is announced.
 */
export function SettingRow({ id, label, hint, control, children }: RowProps) {
  return (
    <div className="ui-row" id={id} role="group" aria-labelledby={`${id}-label`} aria-describedby={hint ? `${id}-hint` : undefined}>
      <div className="ui-row-main">
        <div className="ui-row-text">
          <span id={`${id}-label`}>{label}</span>
          {hint && (
            <span id={`${id}-hint`} className="ui-hint" aria-live="polite">
              {hint}
            </span>
          )}
        </div>
        <div className="ui-row-control">{control}</div>
      </div>
      {children}
    </div>
  );
}

/** The switch of a `SettingRow`, named by the row's label. */
export function RowSwitch({ rowId, checked, onChange, disabled }: { rowId: string; checked: boolean; onChange: (on: boolean) => void; disabled?: boolean }) {
  return (
    <button
      type="button"
      role="switch"
      className="ui-switch"
      aria-checked={checked}
      aria-labelledby={`${rowId}-label`}
      disabled={disabled}
      onClick={() => onChange(!checked)}
    />
  );
}
