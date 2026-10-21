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
      // Sorties hostiles : le cerveau doit tuer le processus et rester debout.
      if (text === 'bad-null') return void process.stdout.write('null\n');
      if (text === 'bad-noid') return void send({ id: request.id });
      if (text === 'bad-errnull') return void send({ id: request.id, error: null });
      if (text === 'bad-text') return void send({ id: request.id, text: 5 });
      if (text === 'bad-result') return void send({ id: request.id, result: { response: 'x' } });
      if (text === 'bad-big') return void send({ id: request.id, text: 'a'.repeat(2 * 1024 * 1024) });
      if (text === 'bad-endless') return void process.stdout.write('a'.repeat(3 * 1024 * 1024));
      if (text === 'bad-stream') {
        for (let i = 0; i < 400; i++) send({ id: request.id, text: 'b'.repeat(1024) });
        return;
      }
      if (text === 'stuck') return;
      // Répond normalement, puis s'arrête de lui-même (mort au repos).
      if (text === 'exit-after') setTimeout(() => process.exit(5), 20);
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
    case 'load_embedding':
      send({ id: request.id, result: {} });
      return;
    case 'embed': {
      // Vector [length, 1] per text, Float32 little-endian base64; `bad-vectors`: wrong count.
      if (request.texts[0] === 'bad-vectors') return void send({ id: request.id, result: { vectors: [] } });
      const vectors = request.texts.map((t) => {
        const b = Buffer.alloc(8);
        b.writeFloatLE(t.length, 0);
        b.writeFloatLE(1, 4);
        return b.toString('base64');
      });
      send({ id: request.id, result: { vectors } });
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
