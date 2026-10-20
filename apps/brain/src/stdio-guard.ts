import { format } from 'node:util';
import { log } from './log.js';

/** stdout is reserved for the protocol: stray console.log/info/debug calls go to stderr. */
export function redirectConsoleToStderr(): void {
  const toStderr = (...args: unknown[]): void => {
    process.stderr.write(`${format(...args)}\n`);
  };
  console.log = toStderr;
  console.info = toStderr;
  console.debug = toStderr;
}

/** Logs fatal errors on stderr; an uncaught exception also ends the process (non-zero). */
export function installProcessGuards(): void {
  process.on('uncaughtException', (err) => {
    log.error('uncaughtException', err);
    process.exit(1);
  });
  process.on('unhandledRejection', (reason) => {
    log.error('unhandledRejection', reason);
  });
}
