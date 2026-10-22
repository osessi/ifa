import fr from '../../i18n/fr.json';
import { Awaiting } from './Awaiting';

/**
 * « Bô »: step 9's modules list, install, review and details.
 * STEP 9 PLACEHOLDER: at step 9's merge, ModulesSettings / ModuleInstall / ModuleDetails / OAuthSignIn
 * render here, every module- or server-provided string through `PlainText`, « tout Internet » in
 * `--danger`, removal through `ConfirmDialog`.
 */
export function Modules() {
  return <Awaiting id="modules.list" title={fr.settings.modules.title} />;
}
