/**
 * GLSL of the orb (WebGL2). One full-screen pass draws everything — the glass sphere and its
 * nebula, the eyes, the agumaga beads — in linear HDR with premultiplied alpha; a small bloom
 * (bright pass, two blurred levels) and a composite pass (ACES tone mapping, sRGB, dithering)
 * finish it. Colours come from uniforms only (`look.ts`).
 */

export const FULLSCREEN_VERTEX = /* glsl */ `
in vec3 position;
out vec2 vUv;
void main() {
  vUv = position.xy;
  gl_Position = vec4(position.xy, 0.0, 1.0);
}
`;

/** Half-extent of the view in sphere radii: room for the glow, the living contour and the beads. */
export const VIEW = 1.2;

/** Shader defines per quality tier. */
export const TIER_DEFINES = {
  high: { STEPS: 26, OCT: 4, OCT2: 3 },
  low: { STEPS: 14, OCT: 3, OCT2: 2 },
} as const;

export const ORB_FRAGMENT = /* glsl */ `
precision highp float;
precision highp sampler3D;
in vec2 vUv;
out vec4 outColor;

uniform sampler3D uNoise;
uniform float uTime, uSpin, uEnergy, uWob, uVoice, uShake;
// Breathing and drop swell times the gulp's squash (x, y); a lean toward a dragged file.
uniform vec2 uScale, uShift;
// Mouth opening toward a dragged file (0: no mouth).
uniform float uMouth;
uniform vec2 uLook;
uniform vec3 uA1, uA2, uTone, uWhite, uPupil, uBead;
uniform float uToneAmt, uIris, uMarks, uMarkAngle, uOpen, uSquint, uDim, uSat;
uniform float uHappy, uBounce, uBeads, uBeadAngle, uSparks, uSparkAngle;
uniform int uEyes;

const float VIEW = ${VIEW.toFixed(2)};

float hash3(vec3 p) {
  p = fract(p * 0.3183099 + 0.1);
  p *= 17.0;
  return fract(p.x * p.y * p.z * (p.x + p.y + p.z));
}

// Smooth value noise baked in a 64³ texture, period 16 lattice cells.
float noise(vec3 p) { return texture(uNoise, p * (1.0 / 16.0)).r; }

const mat3 OCTAVE = mat3(0.00, 0.80, 0.60, -0.80, 0.36, -0.48, -0.60, -0.48, 0.64);

float fbm(vec3 p, int octaves) {
  float s = 0.0, a = 0.5;
  for (int i = 0; i < 4; i++) {
    if (i >= octaves) break;
    s += a * noise(p);
    p = OCTAVE * p * 2.03;
    a *= 0.5;
  }
  return s;
}

mat3 rotY(float a) { float c = cos(a), s = sin(a); return mat3(c, 0.0, -s, 0.0, 1.0, 0.0, s, 0.0, c); }
mat3 rotX(float a) { float c = cos(a), s = sin(a); return mat3(1.0, 0.0, 0.0, 0.0, c, s, 0.0, -s, c); }

// Analytic anti-aliasing of a signed distance (crisp at any device resolution).
float fill(float d) { return clamp(0.5 - d / max(fwidth(d), 1e-5), 0.0, 1.0); }

float sdRoundBox(vec2 p, vec2 b, float r) {
  vec2 q = abs(p) - b + r;
  return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

// Arc symmetric about +y, aperture sc = (sin, cos), radius ra, half thickness rb (round caps).
float sdArc(vec2 p, vec2 sc, float ra, float rb) {
  p.x = abs(p.x);
  return ((sc.y * p.x > sc.x * p.y) ? length(p - sc * ra) : abs(length(p) - ra)) - rb;
}

float sdSegment(vec2 p, vec2 a, vec2 b) {
  vec2 pa = p - a, ba = b - a;
  return length(pa - ba * clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0));
}

// Eye outline in its own frame (x across, y up), lids at 'open'.
float eyeShape(vec2 p, float open) {
  if (uEyes == 2) {
    vec2 b = vec2(0.065, max(0.118 * open, 0.012));
    return sdRoundBox(p, b, min(b.x, b.y));
  }
  if (uEyes == 1) {
    vec2 b = vec2(0.143, max(0.105 * open, 0.010));
    return sdRoundBox(p, b, min(0.084, b.y));
  }
  vec2 r = vec2(0.161, max(0.100 * open, 0.010));
  float d = (length(p / r) - 1.0) * min(r.x, r.y);
  // Smiling lower lid: the bottom of the almond rises in the middle.
  float lid = -r.y + uSquint * r.y * 1.5 * (1.0 - clamp((p.x * p.x) / (r.x * r.x), 0.0, 1.0));
  return max(d, lid - p.y);
}

// Composites one eye over 'col'. c = centre on the sphere's front (sphere radii).
void eye(inout vec3 col, vec2 q, vec2 c) {
  float zz = sqrt(max(0.05, 1.0 - dot(c, c)));
  float fore = max(0.55, zz);
  // Foreshortened along the radial direction: an eye near the rim leans with the sphere.
  vec2 d = length(c) > 0.01 ? normalize(c) : vec2(1.0, 0.0);
  vec2 p = q - c;
  vec2 t = vec2(-d.y, d.x);
  vec2 local = d * (dot(p, d) / fore) + t * dot(p, t);

  float open = uOpen;
  float shape = eyeShape(local, open);
  float white = fill(shape) * (1.0 - uHappy);

  vec2 po = uLook * vec2(0.046, 0.030);
  vec2 lp = local - po;
  float irisOn = uIris * smoothstep(0.35, 0.6, open);
  float iris = fill(length(lp) - 0.078) * irisOn;
  float pupil = fill(length(lp) - 0.041 * min(1.0, open * 1.4));
  vec3 e = uWhite;
  e = mix(e, uTone * mix(0.45, 1.05, smoothstep(0.035, 0.078, length(lp))), iris);
  e = mix(e, uPupil, pupil);
  // Four Du-like marks turning in the iris while Ifa thinks or acts.
  if (uMarks > 0.001) {
    float a = atan(lp.y, lp.x) - uMarkAngle;
    float k = floor(a / 1.5707963 + 0.5) * 1.5707963 + uMarkAngle;
    vec2 dir = vec2(cos(k), sin(k));
    float m = fill(sdSegment(lp, dir * 0.058, dir * 0.072) - 0.0055);
    e = mix(e, uPupil, m * uMarks * irisOn);
  }
  float glint = fill(length(lp - vec2(-0.017, 0.021)) - 0.013) * smoothstep(0.3, 0.6, open);
  e = mix(e, uWhite * 1.05, glint);
  // Lid shadow at the top of the eye: it sits in the sphere, not on it.
  e *= mix(1.0, 0.8, smoothstep(-0.02, 0.09 * open, local.y));
  col = mix(col, e, white);

  // Happy eyes ^ ^ after a click.
  if (uHappy > 0.001) {
    vec2 hp = q - c - vec2(0.0, -0.05 + uBounce);
    hp = vec2(hp.x / fore, hp.y);
    float arc = fill(sdArc(hp, vec2(0.891, 0.454), 0.135, 0.024));
    col = mix(col, uWhite, arc * uHappy);
  }
}

// One agumaga bead: shaded little brass sphere.
vec4 bead(vec2 q, vec2 c, float rad) {
  vec2 p = (q - c) / rad;
  float r2 = dot(p, p);
  float a = fill((sqrt(r2) - 1.0) * rad);
  // Shading on the bead's own disc only (far pixels would overflow the specular power).
  vec2 pc = p / max(1.0, sqrt(r2));
  vec3 n = vec3(pc, sqrt(max(0.0, 1.0 - dot(pc, pc))));
  float lit = 0.35 + 0.65 * max(0.0, dot(n, normalize(vec3(-0.5, 0.6, 0.65))));
  vec3 c3 = uBead * lit + vec3(1.0) * pow(max(0.0, dot(n, normalize(vec3(-0.35, 0.45, 0.82)))), 40.0) * 1.6;
  return vec4(c3 * a, a);
}

void main() {
  vec2 q0 = vUv * VIEW / uScale;
  q0.x -= uShake;
  q0 -= uShift;
  vec2 tilt = uLook;
  float ang = atan(q0.y, q0.x);
  // Living contour: low, smooth waves whose size follows the voice; calm circle at rest.
  float edge = 1.0 + uWob * ((0.008 + 0.022 * uVoice) * sin(ang * 3.0 + uTime * 1.6)
                           + (0.005 + 0.014 * uVoice) * sin(ang * 4.0 - uTime * 2.1 + 1.3));
  vec2 q = q0 / edge;
  float r = length(q);
  // Coverage of the sphere, anti-aliased on the deformed contour.
  float inside = clamp(0.5 - (r - 1.0) / max(fwidth(r), 1e-5), 0.0, 1.0);

  vec3 a1 = uA1, a2 = uA2;
  vec3 toned = mix(a1, uTone, uToneAmt * 0.55);

  // Beads ring (tilted), positions shared by the behind and front passes.
  vec4 beadsBack = vec4(0.0), beadsFront = vec4(0.0);
  if (uBeads > 0.001) {
    for (int i = 0; i < 8; i++) {
      float t = uBeadAngle + float(i) * 0.7853982;
      vec3 bp = vec3(cos(t) * 1.07, 0.0, sin(t) * 1.07);
      bp = rotX(0.42 + tilt.y * 0.2) * rotY(tilt.x * 0.3) * bp;
      float rad = 0.052 * (1.0 + bp.z * 0.18);
      vec4 b = bead(q0, bp.xy, rad) * uBeads;
      if (bp.z < 0.0) beadsBack += b * (1.0 - beadsBack.a);
      else beadsFront += b * (1.0 - beadsFront.a);
    }
  }

  vec3 col = vec3(0.0);
  if (r < 1.02) {
    float rr = min(r, 0.9999);
    float z = sqrt(1.0 - rr * rr);
    vec3 nrm = vec3(q, z);
    mat3 R = rotY(uSpin + tilt.x * 0.5) * rotX(0.25 - tilt.y * 0.4 + sin(uTime * 0.21) * 0.08);

    // The nebula: clouds and depth stars inside a rotating volume.
    float trans = 1.0;
    float jitter = hash3(vec3(gl_FragCoord.xy, 1.0));
    for (int i = 0; i < STEPS; i++) {
      float k = (float(i) + jitter) / float(STEPS);
      vec3 pos = R * vec3(q, mix(z, -z, k));
      float d = fbm(pos * 2.1 + vec3(0.0, uTime * 0.035, 0.0), OCT);
      float d2 = fbm(pos * 3.7 - vec3(uTime * 0.045, 0.0, 0.0), OCT2);
      float dens = smoothstep(0.46, 0.88, d) * 0.55 + smoothstep(0.60, 0.92, d2) * 0.35;
      vec3 c = mix(a1, a2, smoothstep(0.40, 0.90, d2)) * (1.25 + uEnergy * 0.8)
             + vec3(0.92, 0.94, 1.0) * smoothstep(0.80, 0.97, d) * 0.9;
      c = mix(c, uTone * 1.5, uToneAmt * smoothstep(0.55, 0.9, d2) * 0.5);
      // Stars on fixed depths (no jitter): crisp points, not speckle.
      vec3 spos = R * vec3(q, mix(z, -z, (float(i) + 0.5) / float(STEPS)));
      vec3 cell = floor(spos * 26.0);
      float star = step(0.9965, hash3(cell)) * smoothstep(0.30, 0.0, length(fract(spos * 26.0) - 0.5));
      float twinkle = 0.6 + 0.4 * sin(uTime * 3.0 + hash3(cell) * 30.0);
      col += trans * (c * dens * (2.2 / float(STEPS)) + vec3(1.4) * star * twinkle * (1.0 + uEnergy));
      trans *= 1.0 - dens * (2.0 / float(STEPS));
    }
    // Beads behind the sphere, seen through the glass.
    col = mix(col, beadsBack.rgb / max(beadsBack.a, 1e-4) * 0.55, beadsBack.a * 0.8);

    // Light focused through the ball onto its far side (caustic), opposite the key light.
    vec3 L = normalize(vec3(-0.45 + tilt.x * 0.3, 0.55 + tilt.y * 0.3, 0.7));
    col += mix(a2, toned, 0.5) * exp(-dot(q + L.xy * 0.62, q + L.xy * 0.62) * 9.0) * 0.22;
    col += vec3(0.010, 0.010, 0.018);

    // Eyes on the front of the sphere (under the glass: reflections glaze over them).
    vec2 eyeL = vec2(-0.26 + uLook.x * 0.15, 0.05 + uLook.y * 0.115);
    vec2 eyeR = vec2(0.26 + uLook.x * 0.15, 0.05 + uLook.y * 0.115);
    eye(col, q, eyeL);
    eye(col, q, eyeR);

    // A mouth under the eyes, only while a file is offered: a soft dark oval with a warm inside.
    if (uMouth > 0.001) {
      vec2 mc = vec2(uLook.x * 0.15, -0.27 + uLook.y * 0.115);
      vec2 mr = vec2(0.13 + 0.03 * uMouth, 0.012 + 0.12 * uMouth);
      float md = length((q - mc) / mr) - 1.0;
      float mouth = clamp(0.5 - md / max(fwidth(md), 1e-4), 0.0, 1.0) * smoothstep(0.0, 0.15, uMouth);
      vec3 mouthCol = mix(uPupil, uTone * 0.35, smoothstep(0.2, -0.9, (q.y - mc.y) / mr.y));
      col = mix(col, mouthCol, mouth);
    }

    // Glass: chromatic fresnel rim, environment reflection, speculars.
    float f = 1.0 - z;
    vec3 rim = vec3(pow(f, 2.2), pow(f, 2.6), pow(f, 3.0)) * vec3(1.0, 0.9, 1.25) * 0.5;
    col += rim + toned * pow(f, 2.4) * 0.7;
    vec3 refl = vec3(2.0 * z * nrm.x, 2.0 * z * nrm.y, 2.0 * z * z - 1.0);
    float sky = smoothstep(-0.2, 0.9, refl.y);
    col += mix(vec3(0.0), vec3(0.55, 0.6, 0.75), sky) * pow(f, 2.0) * 0.08;
    // Key and fill speculars, drifting slowly.
    vec3 L2 = normalize(vec3(0.5 + sin(uTime * 0.3) * 0.05, -0.4, 0.75));
    col += vec3(1.0) * pow(max(0.0, dot(nrm, L)), 320.0) * 1.1;
    col += vec3(1.0) * pow(max(0.0, dot(nrm, L)), 18.0) * 0.05;
    // Crescent of light along the upper rim, the classic glass cue.
    float cres = smoothstep(0.80, 0.975, r) * (1.0 - smoothstep(0.975, 1.0, r))
               * smoothstep(0.25, 0.95, dot(q / max(r, 1e-4), normalize(L.xy)));
    col += vec3(0.85, 0.9, 1.0) * cres * 0.45;
    col += vec3(1.0) * pow(max(0.0, dot(nrm, L2)), 260.0) * 0.28;
    // Thin bright rim line, slightly split in colour.
    float line = smoothstep(0.90, 0.995, r);
    col += vec3(line * 0.16, line * 0.17, smoothstep(0.88, 0.99, r) * 0.24) * (0.8 + uEnergy * 0.4);
  }

  // State desaturation and darkening (error, offline).
  float luma = dot(col, vec3(0.2126, 0.7152, 0.0722));
  col = mix(vec3(luma), col, uSat) * (1.0 - uDim);

  // Soft halo outside the sphere (the bloom adds the rest).
  float halo = exp(-max(r - 1.0, 0.0) * 13.0) * (0.08 + uEnergy * 0.08) * (1.0 - inside) * (1.0 - uDim);
  vec3 hcol = mix(a1, uTone, uToneAmt * 0.7) * halo;

  vec4 o = vec4(col * inside, inside);
  o = beadsBack * (1.0 - o.a) + o;
  o.rgb += hcol;
  o.a = max(o.a, min(1.0, dot(hcol, vec3(0.33)) * 2.0));
  o = beadsFront + o * (1.0 - beadsFront.a);

  // Acting: three short arcs of the state's colour racing round the sphere, brightest at their head.
  if (uSparks > 0.001) {
    float rs = length(q0);
    float band = 1.0 - smoothstep(0.016, 0.016 + fwidth(rs) * 1.5, abs(rs - 1.12));
    float seg = fract((atan(q0.y, q0.x) - uSparkAngle) / 6.2831853 * 3.0);
    float arc = smoothstep(0.0, 0.03, seg) * (1.0 - smoothstep(0.26, 0.30, seg));
    float s = band * arc * (0.25 + 0.75 * seg / 0.30) * uSparks * (1.0 - uDim);
    o.rgb += uTone * 1.6 * s;
    o.a = max(o.a, s);
  }
  outColor = o;
}
`;

/** Bright pass and 4× downsample (4 bilinear taps cover a 4×4 block). */
export const BRIGHT_FRAGMENT = /* glsl */ `
precision highp float;
in vec2 vUv;
out vec4 outColor;
uniform sampler2D uSrc;
uniform vec2 uTexel;
void main() {
  vec2 uv = vUv * 0.5 + 0.5;
  vec4 s = texture(uSrc, uv + uTexel * vec2(-1.0, -1.0)) + texture(uSrc, uv + uTexel * vec2(1.0, -1.0))
         + texture(uSrc, uv + uTexel * vec2(-1.0, 1.0)) + texture(uSrc, uv + uTexel * vec2(1.0, 1.0));
  s *= 0.25;
  vec3 c = s.rgb;
  float l = max(c.r, max(c.g, c.b));
  // Soft knee: only what shines (highlights, eyes, stars, the rim) blooms.
  float w = smoothstep(0.7, 1.6, l);
  outColor = vec4(c * w, 0.0);
}
`;

/** Separable 9-tap gaussian in 5 bilinear fetches. */
export const BLUR_FRAGMENT = /* glsl */ `
precision highp float;
in vec2 vUv;
out vec4 outColor;
uniform sampler2D uSrc;
uniform vec2 uDir;
void main() {
  vec2 uv = vUv * 0.5 + 0.5;
  vec3 c = texture(uSrc, uv).rgb * 0.2270270;
  c += texture(uSrc, uv + uDir * 1.3846154).rgb * 0.3162162;
  c += texture(uSrc, uv - uDir * 1.3846154).rgb * 0.3162162;
  c += texture(uSrc, uv + uDir * 3.2307692).rgb * 0.0702703;
  c += texture(uSrc, uv - uDir * 3.2307692).rgb * 0.0702703;
  outColor = vec4(c, 0.0);
}
`;

/** Scene + bloom, ACES tone mapping, sRGB, dithering; premultiplied alpha out. */
export const COMPOSITE_FRAGMENT = /* glsl */ `
precision highp float;
in vec2 vUv;
out vec4 outColor;
uniform sampler2D uScene, uBloomA, uBloomB;
uniform float uBloom, uFrame;
vec3 aces(vec3 x) { return clamp((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14), 0.0, 1.0); }
float hash(vec2 p) { return fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453); }
void main() {
  vec2 uv = vUv * 0.5 + 0.5;
  vec4 s = texture(uScene, uv);
  vec3 bloom = (texture(uBloomA, uv).rgb * 0.6 + texture(uBloomB, uv).rgb * 0.8) * uBloom;
  vec3 c = s.rgb + bloom;
  // Bloom outside the sphere adds its own coverage.
  float a = max(s.a, min(1.0, max(bloom.r, max(bloom.g, bloom.b)) * 1.2));
  vec3 straight = c / max(a, 1e-4);
  vec3 mapped = aces(straight * 1.05);
  vec3 srgb = pow(mapped, vec3(1.0 / 2.2));
  srgb += (hash(gl_FragCoord.xy + uFrame) - 0.5) / 255.0;
  outColor = vec4(clamp(srgb, 0.0, 1.0) * a, a);
}
`;
