// Faux cerveau pour les tests du superviseur. Usage : node fake-brain.mjs <mode> [args]
//   noisy                  écrit une ligne non JSON puis répond au ping
//   exit                   quitte immédiatement (code 1)
//   mute                   lit stdin sans jamais répondre
//   ping-error             répond une erreur JSON-RPC à system.ping, puis comme healthy
//   init-error             répond une erreur JSON-RPC à brain.init
//   healthy                répond à system.ping, brain.init, test.lastInit, test.env, test.pid, test.exit ;
//                          la notification test.notify est renvoyée en notification test.notified
//   flaky <fichier> <n>    quitte (code 1) lors des n premiers lancements, puis se comporte comme healthy
import { createInterface } from 'node:readline';
import { existsSync, readFileSync, writeFileSync } from 'node:fs';

const [mode, ...args] = process.argv.slice(2);

if (mode === 'exit') process.exit(1);

if (mode === 'flaky') {
  const [counterFile, failCount] = args;
  const launches = (existsSync(counterFile) ? Number(readFileSync(counterFile, 'utf8')) : 0) + 1;
  writeFileSync(counterFile, String(launches));
  if (launches <= Number(failCount)) process.exit(1);
}

if (mode === 'noisy') process.stdout.write('hello\n');

const send = (msg) => process.stdout.write(JSON.stringify(msg) + '\n');
let lastInit = null;

createInterface({ input: process.stdin }).on('line', (line) => {
  if (mode === 'mute') return;
  const req = JSON.parse(line);
  const reply = (result) => send({ jsonrpc: '2.0', id: req.id, result });
  switch (req.method) {
    case 'system.ping':
      if (mode === 'ping-error') return send({ jsonrpc: '2.0', id: req.id, error: { code: -32603, message: 'Internal error' } });
      return reply({ pong: true, version: 'fake' });
    case 'brain.init':
      if (mode === 'init-error') return send({ jsonrpc: '2.0', id: req.id, error: { code: -32002, message: 'Database is locked' } });
      lastInit = req.params;
      return reply({ ok: true });
    case 'test.lastInit':
      return reply(lastInit);
    case 'test.env':
      return reply({ nodeOptions: process.env.NODE_OPTIONS ?? null, path: process.env.PATH ?? null });
    case 'test.pid':
      return reply(process.pid);
    case 'test.exit':
      return process.exit(1);
    case 'test.notify':
      return send({ jsonrpc: '2.0', method: 'test.notified', params: req.params });
    default:
      return send({ jsonrpc: '2.0', id: req.id, error: { code: -32601, message: 'Method not found' } });
  }
});
