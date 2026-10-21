// Faux cerveau pour les tests du superviseur. Usage : node fake-brain.mjs <mode> [args]
//   noisy                  écrit une ligne non JSON puis répond au ping
//   exit                   quitte immédiatement (code 1)
//   mute                   lit stdin sans jamais répondre
//   ping-error             répond une erreur JSON-RPC à system.ping, puis comme healthy
//   init-error             répond une erreur JSON-RPC à brain.init
//   healthy                répond à system.ping, brain.init, test.lastInit, test.env, test.pid, test.exit
//   calls-core             comme healthy ; `core.trigger {method}` envoie une requête « b1 » au cœur,
//                          `echo.last` rend sa réponse (résultat ou erreur) dès qu'elle arrive
//   (all modes) received requests are kept; `test.requests` returns them; `agent.cancel` and `triggers.fire` answer
//                          { ok: true }; `triggers.config` returns one tap binding (`listen`, 2 knocks anywhere)
//   (tous modes) les notifications reçues (sans id) sont gardées ; `test.notifications` les rend ;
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
let coreReply = null; // réponse du cœur à la requête « b1 » (mode calls-core)
let waitingEcho = null; // id de la requête echo.last en attente
const received = []; // notifications du cœur, telles que reçues
const requests = []; // requests from the core (method and params)
const sendEcho = (id) => send({ jsonrpc: '2.0', id, result: coreReply.error ? { error: coreReply.error } : { result: coreReply.result } });

createInterface({ input: process.stdin }).on('line', (line) => {
  if (mode === 'mute') return;
  const req = JSON.parse(line);
  if (req.method === undefined && req.id === 'b1') {
    coreReply = req;
    if (waitingEcho !== null) sendEcho(waitingEcho);
    return;
  }
  if (req.method !== undefined && !('id' in req)) {
    received.push(req);
    if (req.method === 'test.notify') send({ jsonrpc: '2.0', method: 'test.notified', params: req.params });
    return;
  }
  const reply = (result) => send({ jsonrpc: '2.0', id: req.id, result });
  if (!req.method.startsWith('test.')) requests.push({ method: req.method, params: req.params ?? null });
  switch (req.method) {
    case 'agent.cancel':
      return reply({ ok: true });
    case 'triggers.config':
      return reply({
        taps: { enabled: true, sensitivity: 0.5, sideAvailable: false, bindings: [{ id: 'listen', pattern: { count: 2, side: 'any' }, action: { kind: 'builtin', id: 'listen' } }] },
        hotkeys: [],
      });
    case 'triggers.fire':
      return reply({ ok: true });
    case 'test.requests':
      return reply(requests);
    case 'system.ping':
      if (mode === 'ping-error') return send({ jsonrpc: '2.0', id: req.id, error: { code: -32603, message: 'Internal error' } });
      return reply({ pong: true, version: 'fake' });
    case 'brain.init':
      if (mode === 'init-error') return send({ jsonrpc: '2.0', id: req.id, error: { code: -32002, message: 'Database is locked' } });
      lastInit = req.params;
      return reply({ ok: true });
    case 'core.trigger':
      send({ jsonrpc: '2.0', id: 'b1', method: req.params.method });
      return reply({ ok: true });
    case 'echo.last':
      if (coreReply) return sendEcho(req.id);
      waitingEcho = req.id;
      return;
    case 'test.notifications':
      return reply(received);
    case 'test.lastInit':
      return reply(lastInit);
    case 'test.env':
      return reply({ nodeOptions: process.env.NODE_OPTIONS ?? null, path: process.env.PATH ?? null });
    case 'test.pid':
      return reply(process.pid);
    case 'test.exit':
      return process.exit(1);
    default:
      return send({ jsonrpc: '2.0', id: req.id, error: { code: -32601, message: 'Method not found' } });
  }
});
