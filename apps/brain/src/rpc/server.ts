import type { Readable, Writable } from 'node:stream';
import type { z } from 'zod';
import {
  ErrorCode,
  LineDecoder,
  MessageTooLargeError,
  coreMethods,
  encode,
  methods,
  notifications,
  brainNotifications,
  type BrainNotificationName,
  type CoreMethodName,
  type JsonRpcId,
  type MethodName,
  type NotificationName,
  activitySessionSchema,
} from '@ifa/protocol';
import { log } from '../log.js';

export type Handler<M extends MethodName> = (
  params: z.output<(typeof methods)[M]['params']>,
) => Promise<z.input<(typeof methods)[M]['result']>>;

export type NotificationHandler<N extends NotificationName> = (
  params: z.output<(typeof notifications)[N]['params']>,
) => void | Promise<void>;

/** Délai par défaut d'une requête du cerveau vers le cœur. */
export const DEFAULT_REQUEST_TIMEOUT_MS = 10_000;

type AnyHandler = (params: unknown) => Promise<unknown>;

/** Methods allowed before brain.init has succeeded. */
const PRE_INIT_METHODS = new Set<string>(['system.ping', 'brain.init']);

const isKnownNotification = (name: string): name is NotificationName =>
  Object.hasOwn(notifications, name);

const isKnownMethod = (name: string): name is MethodName => Object.hasOwn(methods, name);

/** Activity sessions are checked one by one: one bad session never sinks the batch. */
function parseNotification(method: NotificationName, params: unknown) {
  const schema = notifications[method].params;
  const parsed = schema.safeParse(params);
  if (parsed.success || method !== 'activity.sessions') return parsed;
  const sessions = (params as { sessions?: unknown } | null)?.sessions;
  if (!Array.isArray(sessions)) return parsed;
  const kept = sessions.filter((s) => activitySessionSchema.safeParse(s).success);
  log.warn(`activity.sessions: ${sessions.length - kept.length} invalid session(s) dropped`);
  return schema.safeParse({ ...(params as object), sessions: kept });
}

/** Thrown by a handler to return a specific JSON-RPC error code to the client. */
export class RpcError extends Error {
  constructor(
    readonly code: number,
    message: string,
  ) {
    super(message);
    this.name = 'RpcError';
  }
}

/** Erreur renvoyée par le cœur à une requête du cerveau (`-32000` : délai dépassé). */
export class RemoteError extends Error {
  constructor(
    readonly code: number,
    message: string,
    /** JSON-RPC `error.data` (e.g. the missing permission of a `screen.*` call). */
    readonly data?: unknown,
  ) {
    super(message);
    this.name = 'RemoteError';
  }
}

interface PendingRequest {
  method: CoreMethodName;
  resolve: (value: unknown) => void;
  reject: (reason: unknown) => void;
  timer: ReturnType<typeof setTimeout>;
}

export class RpcServer {
  private readonly notificationHandlers = new Map<string, ((params: unknown) => void | Promise<void>)[]>();
  private readonly pendingRequests = new Map<string, PendingRequest>();
  private nextRequestId = 1;
  private readonly handlers = new Map<string, AnyHandler>();
  private readonly decoder = new LineDecoder();
  private initialized = false;
  /** Lines are handled one at a time so responses keep request order. */
  private queue: Promise<void> = Promise.resolve();

  constructor(
    private readonly input: Readable,
    private readonly output: Writable,
  ) {}

  register<M extends MethodName>(method: M, handler: Handler<M>): void {
    this.handlers.set(method, handler as AnyHandler);
  }

  /** Called by the brain.init handler once the database is open. */
  markInitialized(): void {
    this.initialized = true;
  }

  isInitialized(): boolean {
    return this.initialized;
  }

  /** Notification entrante typée (cœur → cerveau). Plusieurs abonnés possibles, appelés dans l'ordre. */
  onNotification<N extends NotificationName>(method: N, handler: NotificationHandler<N>): void {
    const list = this.notificationHandlers.get(method) ?? [];
    list.push(handler as (params: unknown) => void | Promise<void>);
    this.notificationHandlers.set(method, list);
  }

  /**
   * Envoie une notification au cœur. Ses paramètres sont vérifiés contre le protocole : une
   * notification non conforme est journalisée (sans son contenu) et abandonnée. Rend `true` si
   * elle est partie.
   */
  notify<N extends BrainNotificationName>(
    method: N,
    params: z.input<(typeof brainNotifications)[N]['params']>,
  ): boolean {
    const checked = brainNotifications[method].params.safeParse(params);
    if (!checked.success) {
      log.error(`notification ${method} violates protocol schema`);
      return false;
    }
    this.output.write(encode({ jsonrpc: '2.0', method, params: checked.data as object }));
    return true;
  }

  /**
   * Appelle le cœur. Identifiants sortants « b1 », « b2 »… (ceux du cœur sont numériques).
   * Rejette avec `RemoteError` : erreur du cœur, ou `-32000` si aucune réponse avant `timeoutMs`.
   */
  request<M extends CoreMethodName>(
    method: M,
    params: z.input<(typeof coreMethods)[M]['params']>,
    opts: { timeoutMs?: number } = {},
  ): Promise<z.output<(typeof coreMethods)[M]['result']>> {
    const checked = coreMethods[method].params.safeParse(params);
    if (!checked.success) return Promise.reject(checked.error);
    const parsed = checked.data;
    const id = `b${this.nextRequestId++}`;
    const message: Record<string, unknown> = { jsonrpc: '2.0', id, method };
    if (parsed !== undefined) message.params = parsed;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pendingRequests.delete(id);
        reject(new RemoteError(-32000, 'timeout'));
      }, opts.timeoutMs ?? DEFAULT_REQUEST_TIMEOUT_MS);
      this.pendingRequests.set(id, {
        method,
        resolve: resolve as (value: unknown) => void,
        reject,
        timer,
      });
      try {
        this.output.write(encode(message as never));
      } catch (e) {
        this.pendingRequests.delete(id);
        clearTimeout(timer);
        reject(e);
      }
    });
  }

  /** Flux d'entrée terminé : plus aucune réponse ne viendra, on libère les appels en attente. */
  private rejectAllPending(): void {
    for (const [id, pending] of this.pendingRequests) {
      this.pendingRequests.delete(id);
      clearTimeout(pending.timer);
      pending.reject(new RemoteError(-32001, 'connection closed'));
    }
  }

  start(): void {
    this.input.setEncoding('utf8');
    this.input.on('data', (chunk: string) => this.onChunk(chunk));
    this.input.on('end', () => this.rejectAllPending());
    this.input.on('close', () => this.rejectAllPending());
  }

  private onChunk(chunk: string): void {
    let lines: string[];
    try {
      lines = this.decoder.push(chunk);
    } catch (e) {
      if (!(e instanceof MessageTooLargeError)) throw e;
      lines = e.lines;
      this.enqueue(() => this.sendError(null, ErrorCode.InvalidRequest, 'Message too large'));
    }
    for (const line of lines) {
      // Les réponses du cœur sont résolues tout de suite, hors file : un gestionnaire qui attend
      // `request()` occupe la file et ne doit pas bloquer sa propre réponse.
      if (this.tryResolveResponse(line)) continue;
      this.enqueue(() => this.handleLine(line));
    }
  }

  private tryResolveResponse(line: string): boolean {
    let msg: unknown;
    try {
      msg = JSON.parse(line);
    } catch {
      return false;
    }
    const m = msg as Record<string, unknown> | null;
    if (typeof m !== 'object' || m === null || Array.isArray(m) || 'method' in m) return false;
    if (typeof m.id !== 'string' || !('result' in m || 'error' in m)) return false;
    const pending = this.pendingRequests.get(m.id);
    if (!pending) {
      log.warn(`response to unknown or expired request ${m.id}`);
      return true;
    }
    this.pendingRequests.delete(m.id);
    clearTimeout(pending.timer);
    if ('error' in m) {
      const e = (m.error ?? {}) as Record<string, unknown>;
      pending.reject(
        new RemoteError(
          typeof e.code === 'number' ? e.code : ErrorCode.Internal,
          typeof e.message === 'string' ? e.message : 'Remote error',
          e.data,
        ),
      );
      return true;
    }
    const checked = coreMethods[pending.method].result.safeParse(m.result);
    if (checked.success) pending.resolve(checked.data);
    else pending.reject(new RemoteError(ErrorCode.Internal, 'Invalid result from core'));
    return true;
  }

  private enqueue(task: () => Promise<void> | void): void {
    this.queue = this.queue.then(task).catch((e) => log.error('rpc task failed', e));
  }

  private async handleLine(line: string): Promise<void> {
    let msg: unknown;
    try {
      msg = JSON.parse(line);
    } catch {
      return this.sendError(null, ErrorCode.ParseError, 'Parse error');
    }

    // Envelope
    const m = msg as Record<string, unknown> | null;
    const validId = (v: unknown): v is string | number => typeof v === 'string' || typeof v === 'number';
    if (
      typeof m !== 'object' ||
      m === null ||
      Array.isArray(m) ||
      m.jsonrpc !== '2.0' ||
      typeof m.method !== 'string' ||
      ('id' in m && !validId(m.id))
    ) {
      const id = m && typeof m === 'object' && !Array.isArray(m) && validId(m.id) ? m.id : null;
      return this.sendError(id, ErrorCode.InvalidRequest, 'Invalid Request');
    }

    const method = m.method;
    const isNotification = !('id' in m);
    const id: JsonRpcId = isNotification ? null : (m.id as string | number);
    const reply = {
      error: (code: number, message: string) =>
        isNotification ? undefined : this.sendError(id, code, message),
      result: (result: unknown) => {
        if (!isNotification) this.output.write(encode({ jsonrpc: '2.0', id, result }));
      },
    };

    // Notification entrante typée (cœur → cerveau).
    if (isNotification && isKnownNotification(method)) {
      const subscribers = this.notificationHandlers.get(method);
      const parsed = parseNotification(method, m.params);
      if (!subscribers || !parsed.success) return;
      // Un abonné en échec n'empêche pas les suivants.
      for (const onNotification of subscribers) {
        try {
          await onNotification(parsed.data);
        } catch (e) {
          log.error(`notification handler ${method} failed`, e);
        }
      }
      return;
    }

    // Method known?
    const handler = this.handlers.get(method);
    if (!isKnownMethod(method) && !handler) {
      return reply.error(ErrorCode.MethodNotFound, 'Method not found');
    }

    // Params
    let params: unknown = m.params;
    if (isKnownMethod(method)) {
      const parsed = methods[method].params.safeParse(m.params);
      if (!parsed.success) return reply.error(ErrorCode.InvalidParams, 'Invalid params');
      params = parsed.data;
    }

    // Init gate
    if (!this.initialized && !PRE_INIT_METHODS.has(method)) {
      return reply.error(ErrorCode.NotInitialized, 'Brain not initialized');
    }

    if (!handler) return reply.error(ErrorCode.MethodNotFound, 'Method not found');

    try {
      const result = await handler(params);
      if (isKnownMethod(method)) {
        const checked = methods[method].result.safeParse(result);
        if (!checked.success) {
          log.error(`result of ${method} violates protocol schema`, checked.error.message);
          return reply.error(ErrorCode.Internal, 'Internal error');
        }
        return reply.result(checked.data);
      }
      return reply.result(result);
    } catch (e) {
      if (e instanceof RpcError) return reply.error(e.code, e.message);
      log.error(`handler ${method} failed`, e);
      return reply.error(ErrorCode.Internal, 'Internal error');
    }
  }

  private sendError(id: JsonRpcId, code: number, message: string): void {
    this.output.write(encode({ jsonrpc: '2.0', id, error: { code, message } }));
  }
}
