import { isVisible } from '../filters';
import { NEAR_DAY, NEAR_MONTH, lodVisible } from '../spiral';
import { EMPTY_TYPE } from '../store';

/**
 * Uniforms shared by nodes and edges (one object, so one update reaches both). Days are float days since
 * `BASE_DAY_MS`; `uImpCut` hides the least important entities and moments when quality lowers the budget.
 */
export function sceneUniforms() {
  return {
    uFrom: { value: -1e9 },
    uTo: { value: 1e9 },
    uTypeMask: { value: 0x7fffffff },
    uCamPos: { value: [0, 0, 0] as number[] },
    uNearDay: { value: NEAR_DAY },
    uNearMonth: { value: NEAR_MONTH },
    uToday: { value: 0 },
    uImpCut: { value: -1 },
    /** Opacity outside the focus (1 = nothing focused). */
    uDim: { value: 1 },
    uHover: { value: -1 },
    /** View depth of the focused node (0 = no focus softening). */
    uFocusZ: { value: 0 },
  };
}
export type SceneUniforms = ReturnType<typeof sceneUniforms>;

/** Age of a node for its level of detail (whole days from its newest day); the GLSL `shown` uses the same. */
export const lodAge = (lastDay: number, today: number) => Math.max(0, Math.floor(today + 1 - lastDay));

/**
 * CPU mirror of the GLSL `shown` (picking and labels): type and time filters, the quality cut (`imp` ≥ 2 for
 * summaries, always kept; `hi` keeps the focus and what it relates to) and the level of detail by camera distance.
 */
export function shownCpu(
  n: { typeIndex: number; firstDay: number; lastDay: number; lod: number; imp: number; hi: number; camDistance: number },
  u: SceneUniforms,
): boolean {
  if (n.typeIndex >= EMPTY_TYPE) return false;
  if (!isVisible(n, { mask: u.uTypeMask.value, from: u.uFrom.value, to: u.uTo.value })) return false;
  if (n.hi < 0.5 && n.imp < u.uImpCut.value) return false;
  return lodVisible(n.lod, lodAge(n.lastDay, u.uToday.value), n.camDistance);
}

const SHOWN = /* glsl */ `
  uniform float uFrom;
  uniform float uTo;
  uniform int uTypeMask;
  uniform vec3 uCamPos;
  uniform float uNearDay;
  uniform float uNearMonth;
  uniform float uToday;
  uniform float uImpCut;
  uniform float uDim;

  bool shown(float type, float first, float last, float lod, float imp, float hi, vec3 pos) {
    int t = int(type + 0.5);
    if (t >= ${EMPTY_TYPE} || ((uTypeMask >> t) & 1) == 0) return false;
    if (first > uTo || last < uFrom) return false;
    if (hi < 0.5 && imp < uImpCut) return false;
    float age = max(0.0, floor(uToday + 1.0 - last));
    float cam = distance(uCamPos, pos);
    bool far = age > 182.0 && cam > uNearMonth;
    int l = int(lod + 0.5);
    if (l == 2) return far;
    if (l == 1) return !far;
    return age <= 28.0 || cam < uNearDay;
  }
`;

/** Depth range (world units) around the focused node that stays sharp; it softens fully at twice that. */
export const FOCUS_RANGE = 6;

/** Camera-facing quad per instance; hidden instances collapse outside the clip volume. */
export const NODE_VERTEX = /* glsl */ `
  ${SHOWN}
  uniform float uHover;
  uniform float uFocusZ;
  attribute vec3 aPos;
  attribute vec4 aSpan;   // firstDay, lastDay, typeIndex, lod
  attribute vec4 aLook;   // r, g, b, size
  attribute vec3 aMeta;   // importance (2 = summary), flags, highlight (0 rest, 1 related, 2 focus)
  varying vec2 vUv;
  varying vec3 vColor;
  varying float vAlpha;
  varying float vFlags;
  varying float vGold;
  varying float vSoft;

  void main() {
    if (!shown(aSpan.z, aSpan.x, aSpan.y, aSpan.w, aMeta.x, aMeta.z, aPos)) {
      gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
      return;
    }
    float size = aLook.w * (aMeta.z > 1.5 ? 1.35 : 1.0) * (float(gl_InstanceID) == uHover ? 1.5 : 1.0);
    vec4 mv = viewMatrix * vec4(aPos, 1.0);
    // Depth of field without a depth buffer: away from the focus plane, a node softens and spreads a little.
    vSoft = uFocusZ > 0.0 && aMeta.z < 1.5 ? smoothstep(${FOCUS_RANGE.toFixed(1)}, ${(2 * FOCUS_RANGE).toFixed(1)}, abs(-mv.z - uFocusZ)) : 0.0;
    size *= 1.0 + 0.6 * vSoft;
    mv.xy += position.xy * size;
    gl_Position = projectionMatrix * mv;
    vUv = position.xy * 2.0;
    vColor = aLook.rgb;
    vAlpha = aMeta.z > 0.5 ? 1.0 : uDim;
    vFlags = aMeta.y;
    vGold = aMeta.x > 1.5 ? 1.0 : 0.0;
  }
`;

/** Soft core and halo; rim when pinned, dashed ring when local-only, a warmer glow for summaries. */
export const NODE_FRAGMENT = /* glsl */ `
  varying vec2 vUv;
  varying vec3 vColor;
  varying float vAlpha;
  varying float vFlags;
  varying float vGold;
  varying float vSoft;

  void main() {
    float d = length(vUv);
    if (d > 1.0) discard;
    // Out of focus: a wider, dimmer core under the bloom threshold (bokeh-like), the same overall glow.
    float core = smoothstep(0.3 + 0.45 * vSoft, 0.0, d) * (1.0 - 0.7 * vSoft);
    float halo = exp(-d * d * mix(5.0, 2.5, vSoft)) * (0.3 + 0.25 * vGold) * (1.0 - d);
    vec3 col = vColor * (core * 1.8 + halo);
    int flags = int(vFlags + 0.5);
    if ((flags & 1) != 0) col += vColor * smoothstep(0.05, 0.0, abs(d - 0.55)) * 0.9;
    if ((flags & 2) != 0) {
      float dash = step(0.5, fract(atan(vUv.y, vUv.x) * 1.9099));
      col += vec3(0.75) * dash * smoothstep(0.04, 0.0, abs(d - 0.72)) * 0.7;
    }
    gl_FragColor = vec4(col * vAlpha, 1.0);
    #include <colorspace_fragment>
  }
`;

/** One segment per edge; it shows only when both ends show. */
export const EDGE_VERTEX = /* glsl */ `
  ${SHOWN}
  attribute vec3 aOther;  // the other end's position
  attribute vec4 aSpanA;  // this end: firstDay, lastDay, typeIndex, lod
  attribute vec4 aSpanB;  // the other end
  attribute vec2 aImp;    // importance of this end, of the other
  attribute vec3 aHiA;    // highlight of this end, of the other, of the edge (1 of the focus, 0.5 between related)
  attribute vec4 aLook;   // r, g, b, alpha
  varying vec3 vColor;
  varying float vAlpha;

  void main() {
    bool ok = shown(aSpanA.z, aSpanA.x, aSpanA.y, aSpanA.w, aImp.x, aHiA.x, position)
      && shown(aSpanB.z, aSpanB.x, aSpanB.y, aSpanB.w, aImp.y, aHiA.y, aOther);
    gl_Position = ok ? projectionMatrix * viewMatrix * vec4(position, 1.0) : vec4(2.0, 2.0, 2.0, 1.0);
    vColor = aLook.rgb;
    vAlpha = aHiA.z > 0.75 ? min(0.9, aLook.a * 4.0) : aHiA.z > 0.25 ? aLook.a : aLook.a * uDim;
  }
`;

export const EDGE_FRAGMENT = /* glsl */ `
  varying vec3 vColor;
  varying float vAlpha;
  void main() {
    gl_FragColor = vec4(vColor * vAlpha, 1.0);
    #include <colorspace_fragment>
  }
`;

/** The rainbow arm: shown where its day lies inside the time filter (it grows during replay). */
export const ARM_VERTEX = /* glsl */ `
  uniform float uFrom;
  uniform float uTo;
  uniform float uToday;
  attribute vec3 aColor;
  attribute float aAge;
  attribute float aSide;
  varying vec3 vColor;
  varying float vSide;
  varying float vShown;

  void main() {
    float day = uToday - aAge;
    vShown = day >= uFrom - 1.0 && day <= uTo + 1.0 ? 1.0 : 0.0;
    vColor = aColor;
    vSide = aSide;
    gl_Position = projectionMatrix * viewMatrix * vec4(position, 1.0);
  }
`;

export const ARM_FRAGMENT = /* glsl */ `
  varying vec3 vColor;
  varying float vSide;
  varying float vShown;
  void main() {
    if (vShown < 0.5) discard;
    // Soft edges across the ribbon.
    float edge = 1.0 - abs(vSide);
    gl_FragColor = vec4(vColor * edge * edge, 1.0);
    #include <colorspace_fragment>
  }
`;

/** The faint glow of the disc around today, over the night background. */
export const GLOW_VERTEX = /* glsl */ `
  varying vec2 vUv;
  void main() {
    vUv = uv * 2.0 - 1.0;
    gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0);
  }
`;

export const GLOW_FRAGMENT = /* glsl */ `
  uniform vec3 uColor;
  varying vec2 vUv;
  void main() {
    float r = length(vUv);
    float a = 1.0 - smoothstep(0.0, 1.0, r);
    gl_FragColor = vec4(uColor, a * a);
    #include <colorspace_fragment>
  }
`;
