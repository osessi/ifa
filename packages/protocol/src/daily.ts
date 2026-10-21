import { z } from 'zod';

/** Where a source's content may go: any model, the local model only, or never read. */
export const sourcePolicySchema = z.enum(['online', 'local', 'refuse']);
export type SourcePolicy = z.infer<typeof sourcePolicySchema>;
