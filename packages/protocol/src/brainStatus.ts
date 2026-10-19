/** Lifecycle of the brain sidecar as reported by the Rust core. Mirrors the serde enum. */
export type BrainStatus =
  | { kind: 'starting' }
  | { kind: 'ready' }
  | { kind: 'restarting'; attempt: number; delayMs: number }
  | { kind: 'failed'; message: string };
