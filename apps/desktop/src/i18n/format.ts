/** Remplace chaque `{nom}` de `template` par `vars.nom` (laissé tel quel s'il manque). */
export function fmt(template: string, vars: Record<string, string | number>): string {
  return template.replace(/\{(\w+)\}/g, (all, name: string) => (name in vars ? String(vars[name]) : all));
}

const money = new Intl.NumberFormat('fr-FR', { style: 'currency', currency: 'USD', maximumFractionDigits: 2 });
const bytes = new Intl.NumberFormat('fr-FR', { maximumFractionDigits: 1 });

/** Montant en dollars, à la française (`1,25 $US`). */
export const formatUsd = (n: number): string => money.format(n);

/** Taille lisible en Go ou Mo. */
export function formatBytes(n: number): string {
  if (n >= 1e9) return `${bytes.format(n / 1e9)} Go`;
  return `${bytes.format(n / 1e6)} Mo`;
}
