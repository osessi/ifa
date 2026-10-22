// TypeScript-function module fixture (what `tsc` would emit): served by Ifa's module host.
export function hello({ name }) {
  console.log('stdout belongs to the protocol: the host sends this to stderr');
  return `Hello, ${name}!`;
}

export async function sum({ a, b }) {
  return { total: a + b };
}

export function boom() {
  throw new Error('boom: ' + 'x'.repeat(1000));
}

export function envNames() {
  return Object.keys(process.env).sort();
}
