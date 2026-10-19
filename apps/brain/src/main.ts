import { readFileSync } from 'node:fs';
import { RpcServer } from './rpc/server.js';
import { log } from './log.js';
import { registerHandlers } from './handlers.js';

const { version } = JSON.parse(
  readFileSync(new URL('../package.json', import.meta.url), 'utf8'),
) as { version: string };

const server = new RpcServer(process.stdin, process.stdout);
registerHandlers(server, version);
server.start();

process.stdin.on('end', () => {
  log.info('stdin closed, exiting');
  process.exit(0);
});
log.info(`brain ${version} ready`);
