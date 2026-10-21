import { Bloom, DepthOfField, EffectComposer, Vignette } from '@react-three/postprocessing';
import type { Quality } from '../quality';

/**
 * Bloom and vignette, plus depth of field while a node is focused (high tier only). No composer at all when
 * bloom is off and there is no depth of field: the scene then renders straight to the screen.
 */
export function Effects({ quality, focusPos }: { quality: Quality; focusPos: [number, number, number] | null }) {
  const dof = quality.dof && focusPos !== null;
  if (quality.bloom === 'off' && !dof) return null;
  return (
    // Depth of field reads a depth copy that a multisampled blit cannot make (ANGLE): no MSAA while it is on.
    <EffectComposer multisampling={dof ? 0 : quality.msaa} enableNormalPass={false}>
      {quality.bloom !== 'off' ? (
        <Bloom luminanceThreshold={0.6} intensity={0.9} mipmapBlur resolutionScale={quality.bloom === 'full' ? 1 : 0.5} />
      ) : (
        <></>
      )}
      {dof ? <DepthOfField target={focusPos!} worldFocusRange={8} bokehScale={2} /> : <></>}
      <Vignette offset={0.3} darkness={0.6} />
    </EffectComposer>
  );
}
