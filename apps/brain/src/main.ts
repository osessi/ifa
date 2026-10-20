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
registerHandlers(server, version);
server.start();

process.stdin.on('end', () => {
  log.info('stdin closed, exiting');
  process.exit(0);
});
log.info(`brain ${version} ready`);
