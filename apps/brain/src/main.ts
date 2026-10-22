// En premier : la console est masquée avant le chargement de tout autre module.
import './console-guard.js';
import { RpcServer } from './rpc/server.js';
import { log } from './log.js';
import { registerHandlers } from './handlers.js';
import { installProcessGuards } from './stdio-guard.js';
// Inlined by esbuild in the bundle, so the version works without package.json next to it.
import pkg from '../package.json' with { type: 'json' };

const { version } = pkg;

installProcessGuards();

const server = new RpcServer(process.stdin, process.stdout);
const ctx = registerHandlers(server, version);
server.start();

/** The core left: reminder timer stopped, current turn cancelled, local model process stopped (2 s at most). */
process.stdin.on('end', () => {
  log.info('stdin closed, exiting');
  const exit = () => process.exit(0);
  setTimeout(exit, 2_000).unref();
  ctx.daily?.close();
  void Promise.allSettled([ctx.agent?.close(), ctx.closeModules()]).finally(exit);
});
log.info(`brain ${version} ready`);
