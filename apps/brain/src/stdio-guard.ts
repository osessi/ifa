import { Console } from 'node:console';
import { Writable } from 'node:stream';
import { log } from './log.js';
import { redact } from './log/redact.js';

/**
 * stdout is reserved for the protocol: every console method that prints (log, warn, error, dir,
 * dirxml, table, group, count, timeLog, assert, trace…) writes to stderr instead.
 * stderr ends up in the app log, so each chunk is masked first (an SDK error may quote a key).
 * The global methods are replaced by those of a Console whose two streams are that masked sink.
 */
export function redirectConsoleToStderr(): void {
  const sink = new Writable({
    write(chunk: Buffer | string, _encoding, done) {
      process.stderr.write(redact(String(chunk)));
      done();
    },
  });
  const masked = new Console({ stdout: sink, stderr: sink, colorMode: false });
  const target = console as unknown as Record<string, unknown>;
  for (const [name, value] of Object.entries(masked)) {
    if (typeof value === 'function') target[name] = value;
  }
}

/**
 * Avertissements du Vercel AI SDK (et des fournisseurs qui suivent la même convention) : par
 * défaut `process.emitWarning`, que Node imprime sur stderr sans masque. Ils passent ici par
 * le journal, masqué.
 */
export function routeSdkWarnings(): void {
  (globalThis as { AI_SDK_LOG_WARNINGS?: unknown }).AI_SDK_LOG_WARNINGS = (options: {
    warnings: unknown[];
    provider?: string;
    model?: string;
  }) => {
    for (const warning of options.warnings) {
      log.warn('ai-sdk', options.provider ?? '', options.model ?? '', warning);
    }
  };
}

const PROVIDER_ENV = /^(ANTHROPIC|OPENAI|DEEPSEEK|GOOGLE_GENERATIVE_AI|GOOGLE_VERTEX|MISTRAL|OPENROUTER|DASHSCOPE|AI_GATEWAY|OLLAMA)_|^VERCEL_OIDC_TOKEN$/;

/**
 * Retire les variables des fournisseurs (clés, URL de base…) : les SDK les liraient en repli.
 * Les clés ne viennent que du coffre, les URL que des réglages.
 */
export function scrubProviderEnv(env: NodeJS.ProcessEnv = process.env): void {
  for (const name of Object.keys(env)) {
    if (PROVIDER_ENV.test(name)) delete env[name];
  }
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
