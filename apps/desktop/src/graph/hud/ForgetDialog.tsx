import type { ForgetTarget } from '@ifa/protocol';
import fr from '../../i18n/fr.json';
import { forgetConfirmText } from '../../memory/memoryLogic';
import { ConfirmDialog } from '../../ui/ConfirmDialog';
import type { Call } from './Inspector';
import { forgetCounts } from './inspectorLogic';

const m = fr.memory;

/** The house confirmation before forgetting one item; `memory_forget` only after its own click. */
export function ForgetDialog(p: {
  confirm: { target: ForgetTarget; id: string };
  call: Call;
  onClose: () => void;
  onDeleted: (target: ForgetTarget, id: string) => void;
  onFail: (e: unknown) => void;
}) {
  const { target, id } = p.confirm;
  return (
    <ConfirmDialog
      title={m.confirm.title}
      body={forgetConfirmText(forgetCounts(target))}
      confirmLabel={m.confirm.delete}
      destructive
      onCancel={p.onClose}
      onConfirm={async () => {
        try {
          await p.call('memory_forget', { targets: [target] });
          p.onClose();
          p.onDeleted(target, id);
        } catch (e) {
          p.onClose();
          p.onFail(e);
        }
      }}
    />
  );
}
