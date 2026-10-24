// Worker thread of `extractBounded`: parses one dropped file's bytes and posts the result (never its text in a log).
import { parentPort, workerData } from 'node:worker_threads';
import { extractText, type FileKind } from './extract.js';

const { data, kind, name } = workerData as { data: Uint8Array; kind: FileKind; name: string };
extractText(Buffer.from(data), kind, name).then(
  (result) => parentPort!.postMessage({ ok: true, result }),
  () => parentPort!.postMessage({ ok: false }),
);
