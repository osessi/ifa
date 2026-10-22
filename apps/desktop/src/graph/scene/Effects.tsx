import { Bloom, EffectComposer, Vignette } from '@react-three/postprocessing';
import type { Quality } from '../quality';

/**
 * Bloom and vignette. No composer at all when bloom is off: the scene then renders straight to the screen (with a
 * CSS vignette). The focus softening is in the node shader (`uFocusZ`), so focusing never rebuilds the composer.
 */
export function Effects({ quality }: { quality: Quality }) {
  if (quality.bloom === 'off') return null;
  return (
    <EffectComposer multisampling={quality.msaa} enableNormalPass={false}>
      <Bloom luminanceThreshold={0.6} intensity={0.9} mipmapBlur resolutionScale={quality.bloom === 'full' ? 1 : 0.5} />
      <Vignette offset={0.3} darkness={0.6} />
    </EffectComposer>
  );
}
