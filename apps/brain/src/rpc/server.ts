import type { Readable, Writable } from 'node:stream';
import type { z } from 'zod';
import {
  ErrorCode,
  LineDecoder,
  MessageTooLargeError,
  encode,
  methods,
  notifications,
  type JsonRpcId,
  type MethodName,
  type NotificationName,
} from '@ifa/protocol';
import { log } from '../log.js';

export type Handler<M extends MethodName> = (
  params: z.output<(typeof methods)[M]['params']>,
) => Promise<z.input<(typeof methods)[M]['result']>>;

type AnyHandler = (params: unknown) => Promise<unknown>;

/** Methods allowed before brain.init has succeeded. */
const PRE_INIT_METHODS = new Set<string>(['system.ping', 'brain.init']);

const isKnownMethod = (name: string): name is MethodName => Object.hasOwn(methods, name);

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

export class RpcServer {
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

  /**
   * Sends a notification to the core. Its params are checked against the protocol schema: an
   * invalid notification is logged (without its content) and dropped. Returns whether it was sent.
   */
  notify<N extends NotificationName>(method: N, params: z.input<(typeof notifications)[N]['params']>): boolean {
    const checked = notifications[method].params.safeParse(params);
    if (!checked.success) {
      log.error(`notification ${method} violates protocol schema`);
      return false;
    }
    this.output.write(encode({ jsonrpc: '2.0', method, params: checked.data }));
    return true;
  }

  start(): void {
    this.input.setEncoding('utf8');
    this.input.on('data', (chunk: string) => this.onChunk(chunk));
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
    for (const line of lines) this.enqueue(() => this.handleLine(line));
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
