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

export function SettingRow({ id, label, hint, control, children }: RowProps) {
  return (
    <div className="ui-row" id={id}>
      <div className="ui-row-main">
        <div className="ui-row-text">
          <span id={`${id}-label`}>{label}</span>
          {hint && <span className="ui-hint">{hint}</span>}
        </div>
        <div className="ui-row-control">{control}</div>
      </div>
      {children}
    </div>
  );
}
