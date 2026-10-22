import { Credentials } from '../../screen/Credentials';
import { DeniedSites, MaxSteps } from '../../screen/DeniedSites';
import { PermissionsPanel } from '../../screen/PermissionsPanel';
import { TaskApps } from '../../screen/TaskApps';

/** « Contrôle de l'écran »: permissions, task apps and send grants, denied sites, maximum steps, credentials. */
export function Screen() {
  return (
    <>
      <PermissionsPanel />
      <TaskApps />
      <DeniedSites />
      <MaxSteps />
      <Credentials />
    </>
  );
}
