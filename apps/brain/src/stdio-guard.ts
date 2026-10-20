import { format } from 'node:util';
import { log } from './log.js';
import { redact } from './log/redact.js';

/**
 * stdout is reserved for the protocol: every console method writes to stderr instead.
 * stderr ends up in the app log, so each line is masked first (an SDK error may quote a key).
 */
export function redirectConsoleToStderr(): void {
  const toStderr = (...args: unknown[]): void => {
    process.stderr.write(`${redact(format(...args))}\n`);
  };
  console.log = toStderr;
  console.info = toStderr;
  console.debug = toStderr;
  console.warn = toStderr;
  console.error = toStderr;
  console.trace = (...args: unknown[]): void => {
    const stack = new Error().stack?.split('\n').slice(2).join('\n') ?? '';
    toStderr(`Trace: ${format(...args)}\n${stack}`);
  };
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
