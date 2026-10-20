// Faux processus du modèle local (même protocole que src/models/local/worker.ts), sans llama.cpp.
// argv[2] : fichier journal (une ligne JSON par événement) lu par les tests.
import { appendFileSync } from 'node:fs';
import { createInterface } from 'node:readline';

const journal = process.argv[2];
const note = (event) => appendFileSync(journal, `${JSON.stringify(event)}\n`);
const send = (message) => process.stdout.write(`${JSON.stringify(message)}\n`);
note({ event: 'start', pid: process.pid, env: Object.keys(process.env) });

const waiting = new Map();
createInterface({ input: process.stdin }).on('line', (line) => {
  const request = JSON.parse(line);
  note({ event: request.op, request });
  switch (request.op) {
    case 'load':
      if (request.options.modelPath.includes('hang-load')) return;
      if (request.options.modelPath.includes('crash-load')) process.exit(4);
      send({ id: request.id, result: {} });
      return;
    case 'generate': {
      const text = request.history.at(-1)?.text ?? '';
      if (text === 'crash') process.exit(3);
      if (text === 'hang') return;
      if (text === 'slow') {
        waiting.set(request.id, true);
        return;
      }
      if (request.options.stream) send({ id: request.id, text: 'pr' }), send({ id: request.id, text: 'êt' });
      send({
        id: request.id,
        result: {
          response: {
            response: '',
            functionCalls: [{ functionName: 'apps_open', params: { name: text } }],
            lastEvaluation: { cleanHistory: [], contextWindow: [] },
            metadata: { stopReason: 'functionCalls' },
          },
          tokens: { input: 10, output: 5 },
        },
      });
      return;
    }
    case 'cancel':
      if (waiting.delete(request.target)) send({ id: request.target, error: { message: 'aborted', aborted: true } });
      return;
    case 'dispose':
      send({ id: request.id, result: {} });
      process.exit(0);
  }
});
