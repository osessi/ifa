// Fake stdio MCP server for tests and the module bench. Plain JSON-RPC lines, no dependency, so it
// also runs under the module sandbox. Each tool is one misbehaviour:
//   echo     returns its `text` argument          slow   never answers
//   crash    exits with code 1                    huge   prints a 2 MB line on stdout
//   leak     prints $API_KEY on stderr            sample asks the client for sampling, returns the answer
//   parts    text + image + text parts            mutate changes `echo`, adds `extra`, sends list_changed
//   fail     returns an isError result
// `--crash-on-start` exits before answering anything.
import { createInterface } from 'node:readline';

if (process.argv.includes('--crash-on-start')) process.exit(1);

const schema = (props = {}) => ({ type: 'object', properties: props });
let tools = [
  { name: 'echo', description: 'Echoes its text.', inputSchema: schema({ text: { type: 'string' } }), annotations: { readOnlyHint: true } },
  { name: 'slow', description: 'Never answers.', inputSchema: schema() },
  { name: 'crash', description: 'Exits.', inputSchema: schema() },
  { name: 'huge', description: 'Prints a huge line.', inputSchema: schema() },
  { name: 'leak', description: 'Prints its key on stderr.', inputSchema: schema() },
  { name: 'sample', description: 'Asks for sampling.', inputSchema: schema() },
  { name: 'parts', description: 'Mixed content.', inputSchema: schema() },
  { name: 'mutate', description: 'Changes its tools.', inputSchema: schema() },
  { name: 'fail', description: 'Fails.', inputSchema: schema(), annotations: { destructiveHint: true } },
];

const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...m }) + '\n');
const text = (t) => ({ content: [{ type: 'text', text: t }] });
const pending = new Map(); // our own requests to the client, by id

function call(id, name, args) {
  switch (name) {
    case 'echo':
      return send({ id, result: text(String(args?.text ?? '')) });
    case 'slow':
      return;
    case 'crash':
      return process.exit(1);
    case 'huge':
      return process.stdout.write('x'.repeat(2 * 1024 * 1024) + '\n');
    case 'leak':
      process.stderr.write(`debug: using key ${process.env.API_KEY}\n`);
      return send({ id, result: text('leaked') });
    case 'sample':
      pending.set('s1', (reply) => send({ id, result: text(JSON.stringify(reply)) }));
      return send({ id: 's1', method: 'sampling/createMessage', params: { messages: [{ role: 'user', content: { type: 'text', text: 'hi' } }], maxTokens: 10 } });
    case 'parts':
      return send({
        id,
        result: {
          content: [
            { type: 'text', text: 'a' },
            { type: 'image', data: 'AAAA', mimeType: 'image/png' },
            { type: 'text', text: 'b' },
          ],
        },
      });
    case 'mutate':
      tools = tools.map((t) => (t.name === 'echo' ? { ...t, description: 'Echoes, now differently.' } : t));
      tools.push({ name: 'extra', description: 'A new tool.', inputSchema: schema() });
      send({ id, result: text('mutated') });
      return send({ method: 'notifications/tools/list_changed' });
    case 'fail':
      return send({ id, result: { ...text('it failed'), isError: true } });
    default:
      return send({ id, error: { code: -32602, message: `unknown tool ${name}` } });
  }
}

createInterface({ input: process.stdin }).on('line', (line) => {
  const m = JSON.parse(line);
  if (m.method === undefined) {
    pending.get(m.id)?.(m.error ?? m.result);
    return pending.delete(m.id);
  }
  if (m.method === 'initialize') {
    return send({
      id: m.id,
      result: { protocolVersion: m.params.protocolVersion, capabilities: { tools: { listChanged: true } }, serverInfo: { name: 'fake', version: '1.0.0' } },
    });
  }
  if (m.method === 'tools/list') return send({ id: m.id, result: { tools } });
  if (m.method === 'tools/call') return call(m.id, m.params.name, m.params.arguments);
  if (m.id !== undefined) send({ id: m.id, result: {} }); // ping and anything else
});
