/** Codes météo WMO d'Open-Meteo → libellés français courts. */
export const WMO_FR: Readonly<Record<number, string>> = {
  0: 'ciel dégagé',
  1: 'plutôt dégagé',
  2: 'partiellement nuageux',
  3: 'couvert',
  45: 'brouillard',
  48: 'brouillard givrant',
  51: 'bruine légère',
  53: 'bruine',
  55: 'bruine dense',
  56: 'bruine verglaçante',
  57: 'bruine verglaçante dense',
  61: 'pluie faible',
  63: 'pluie',
  65: 'forte pluie',
  66: 'pluie verglaçante',
  67: 'forte pluie verglaçante',
  71: 'neige faible',
  73: 'neige',
  75: 'forte neige',
  77: 'grains de neige',
  80: 'averses légères',
  81: 'averses',
  82: 'averses violentes',
  85: 'averses de neige',
  86: 'fortes averses de neige',
  95: 'orage',
  96: 'orage avec grêle',
  99: 'orage avec forte grêle',
};

/** Libellé d'un code ; code inconnu → « temps inconnu ». */
export const wmoLabel = (code: number | null | undefined): string =>
  (code !== null && code !== undefined ? WMO_FR[code] : undefined) ?? 'temps inconnu';
