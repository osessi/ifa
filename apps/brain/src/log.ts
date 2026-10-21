import { redact } from './log/redact.js';

// stdout is reserved for the protocol: every log goes to stderr.
function write(level: string, args: unknown[]): void {
  const text = redact(
    args
      .map((a) =>
        a instanceof Error ? (a.stack ?? a.message) : typeof a === 'string' ? a : JSON.stringify(a),
      )
      .join(' '),
  );
  process.stderr.write(`[brain ${level}] ${text}\n`);
}

export const log = {
  info: (...args: unknown[]) => write('info', args),
  warn: (...args: unknown[]) => write('warn', args),
  error: (...args: unknown[]) => write('error', args),
};
