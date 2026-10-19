import { describe, expect, it } from 'vitest';
import { ErrorCode } from '../src/index';

describe('ErrorCode', () => {
  it('has the agreed values', () => {
    expect(ErrorCode).toEqual({
      ParseError: -32700,
      InvalidRequest: -32600,
      MethodNotFound: -32601,
      InvalidParams: -32602,
      Internal: -32603,
      NotInitialized: -32001,
      DbLocked: -32002,
    });
  });
});
