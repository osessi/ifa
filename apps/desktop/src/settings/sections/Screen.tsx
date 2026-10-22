import fr from '../../i18n/fr.json';
import { Credentials } from '../../screen/Credentials';
import { DeniedSites, MaxSteps } from '../../screen/DeniedSites';
import { PermissionsPanel } from '../../screen/PermissionsPanel';
import { Awaiting } from './Awaiting';

/** « Contrôle de l'écran »: permissions, task apps, denied sites, maximum steps, credentials. */
export function Screen() {
  return (
    <>
      <PermissionsPanel />
      {/* STEP 5 PLACEHOLDER: step 5's TaskApps replaces this group at its merge. */}
      <Awaiting id="screen.task_apps" title={fr.settings.screen.taskApps} />
      <DeniedSites />
      <MaxSteps />
      <Credentials />
    </>
  );
}
