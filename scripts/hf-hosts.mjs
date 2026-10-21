// Hôtes Hugging Face permis pour télécharger un modèle (cerveau et scripts) : le site, et ses CDN
// vers lesquels `…/resolve/…` redirige (vérifié en octobre 2026 : `us.aws.cdn.hf.co`,
// `cas-bridge.xethub.hf.co`, anciennement `cdn-lfs*.huggingface.co` / `cdn-lfs*.hf.co`).
// https seulement, port par défaut, sans identifiants dans l'URL.
const HOSTS = [
  /^huggingface\.co$/,
  /^hf\.co$/,
  /^cdn-lfs(-[a-z0-9]+)*\.huggingface\.co$/,
  /^cdn-lfs(-[a-z0-9]+)*\.hf\.co$/,
  /^cas-bridge\.xethub\.hf\.co$/,
  /^([a-z0-9]+(-[a-z0-9]+)*\.)+cdn\.hf\.co$/,
];

/** @param {URL} url */
export function isAllowedHfHost(url) {
  if (url.protocol !== 'https:' || url.username || url.password || url.port) return false;
  const host = url.hostname.toLowerCase();
  return HOSTS.some((re) => re.test(host));
}
