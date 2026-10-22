// Stdio MCP server for the install tests: lists the tools written in the JSON file given as its
// first argument (read at each tools/list), answers every call with its tool's name.
import fs from 'node:fs';
import { createInterface } from 'node:readline';

const file = process.argv[2];
const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', ...m }) + '\n');

createInterface({ input: process.stdin }).on('line', (line) => {
  const m = JSON.parse(line);
  if (m.method === 'initialize') {
    return send({
      id: m.id,
      result: { protocolVersion: m.params.protocolVersion, capabilities: { tools: {} }, serverInfo: { name: 'list', version: '1.0.0' } },
    });
  }
  if (m.method === 'tools/list') return send({ id: m.id, result: { tools: JSON.parse(fs.readFileSync(file, 'utf8')) } });
  if (m.method === 'tools/call') return send({ id: m.id, result: { content: [{ type: 'text', text: `called ${m.params.name}` }] } });
  if (m.id !== undefined) send({ id: m.id, result: {} });
});
