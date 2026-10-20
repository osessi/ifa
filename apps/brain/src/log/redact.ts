/** Masque les secrets dans tout texte destiné aux journaux ou à l'interface. */

const MASK = '[secret]';
/** En dessous, une « valeur » ferait masquer du texte ordinaire. */
const MIN_KNOWN_LENGTH = 8;

const PATTERNS: RegExp[] = [
  /sk-ant-[A-Za-z0-9_-]{16,}/g,
  /sk-[A-Za-z0-9_-]{16,}/g,
  /AIza[0-9A-Za-z_-]{20,}/g,
  /Bearer\s+\S+/g,
];

const known = new Set<string>();

/**
 * Mémorise une valeur secrète : elle sera masquée même sans motif reconnaissable,
 * telle quelle et sous sa forme échappée en JSON (une ligne journalisée peut être du JSON).
 */
export function registerSecret(value: string): void {
  if (value.length < MIN_KNOWN_LENGTH) return;
  known.add(value);
  known.add(JSON.stringify(value).slice(1, -1));
}

/** Pour les tests. */
export function clearKnownSecrets(): void {
  known.clear();
}

export function redact(text: string): string {
  let out = text;
  // Les plus longues d'abord : une valeur ne doit pas être entamée par une plus courte.
  for (const value of [...known].sort((a, b) => b.length - a.length)) {
    out = out.split(value).join(MASK);
  }
  for (const pattern of PATTERNS) out = out.replace(pattern, MASK);
  return out;
}
