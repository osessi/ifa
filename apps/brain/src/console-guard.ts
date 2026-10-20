/**
 * Module d'entrée importé en tout premier par `main.ts` : les modules ES s'évaluent dans
 * l'ordre des imports, donc la console est masquée et détournée vers stderr avant qu'aucun
 * SDK (fournisseurs de modèles…) ne soit chargé ou ne garde une référence à `console`. Les
 * variables d'environnement des fournisseurs sont retirées au même moment.
 */
import { redirectConsoleToStderr, routeSdkWarnings, scrubProviderEnv } from './stdio-guard.js';

redirectConsoleToStderr();
routeSdkWarnings();
scrubProviderEnv();
