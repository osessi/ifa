// The Ifa app icon ("Chapelet"): the glass nebula orb with glowing almond eyes, inside a tilted
// orbit of brass strokes in Du rows (I, II, II, I), on the macOS icon grid. Real-time three.js
// scene rendered once at 2048 px, composited on the squircle and downsampled to the 1024 master.
// Deterministic: seeded grain, fixed time; render.mjs drives it headless.
import * as THREE from 'three';
import { mergeVertices } from 'three/addons/utils/BufferGeometryUtils.js';

const BODY = 1648; // the 824 px body of the 1024 grid, at 2x
const R = 1.42; // orb radius (scene units)

/** Small seeded PRNG (mulberry32): the background grain is the same on every run. */
function rng(seed) {
  return () => {
    seed = (seed + 0x6d2b79f5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const rgba = (hex, a) => {
  const n = parseInt(hex.slice(1), 16);
  return `rgba(${n >> 16},${(n >> 8) & 255},${n & 255},${a})`;
};

function canvasTexture(draw, w, h = w) {
  const cv = document.createElement('canvas');
  cv.width = w;
  cv.height = h;
  draw(cv.getContext('2d'), w, h);
  const t = new THREE.CanvasTexture(cv);
  t.colorSpace = THREE.SRGBColorSpace;
  return t;
}

/** Backdrop: vertical gradient, soft glows, light grain against banding. */
function backdropTexture() {
  const rand = rng(7);
  return canvasTexture((g, s) => {
    const lin = g.createLinearGradient(0, 0, 0, s);
    lin.addColorStop(0, '#221d4f');
    lin.addColorStop(0.6, '#120f2c');
    lin.addColorStop(1, '#09070f');
    g.fillStyle = lin;
    g.fillRect(0, 0, s, s);
    for (const [x, y, r, c, a] of [[0.5, 0.5, 0.55, '#5b5bd6', 0.45], [0.5, 0.75, 0.4, '#e0662f', 0.2]]) {
      const rg = g.createRadialGradient(x * s, y * s, 0, x * s, y * s, r * s);
      rg.addColorStop(0, rgba(c, a));
      rg.addColorStop(1, rgba(c, 0));
      g.fillStyle = rg;
      g.fillRect(0, 0, s, s);
    }
    const img = g.getImageData(0, 0, s, s);
    for (let i = 0; i < img.data.length; i += 4) {
      const n = (rand() - 0.5) * 3;
      img.data[i] += n;
      img.data[i + 1] += n;
      img.data[i + 2] += n;
    }
    g.putImageData(img, 0, 0);
  }, 1024);
}

/** A soft radial sprite (glows, painted gloss, wall shadow). */
function sprite(color, alpha) {
  const map = canvasTexture((g, s) => {
    const rg = g.createRadialGradient(s / 2, s / 2, 0, s / 2, s / 2, s / 2);
    rg.addColorStop(0, rgba(color, alpha));
    rg.addColorStop(0.45, rgba(color, alpha * 0.45));
    rg.addColorStop(1, rgba(color, 0));
    g.fillStyle = rg;
    g.fillRect(0, 0, s, s);
  }, 256);
  return new THREE.Mesh(
    new THREE.PlaneGeometry(1, 1),
    new THREE.MeshBasicMaterial({ map, transparent: true, depthWrite: false, toneMapped: false, premultipliedAlpha: true }),
  );
}

/** Studio light: a dim gradient dome and soft rounded light boxes (no hard window reflections). */
function studioEnvironment(renderer) {
  const room = new THREE.Scene();
  room.add(
    new THREE.Mesh(
      new THREE.SphereGeometry(30, 32, 16),
      new THREE.ShaderMaterial({
        side: THREE.BackSide,
        uniforms: { top: { value: new THREE.Color('#3a3a4a') }, bot: { value: new THREE.Color('#140f2e') } },
        vertexShader: 'varying vec3 p; void main(){ p = normalize(position); gl_Position = projectionMatrix*modelViewMatrix*vec4(position,1.0); }',
        fragmentShader: 'uniform vec3 top; uniform vec3 bot; varying vec3 p; void main(){ gl_FragColor = vec4(mix(bot, top, smoothstep(-0.6, 0.8, p.y))*0.6, 1.0); }',
      }),
    ),
  );
  const box = canvasTexture((g) => {
    g.filter = 'blur(22px)';
    g.fillStyle = '#fff';
    g.beginPath();
    g.roundRect(46, 60, 164, 136, 68);
    g.fill();
  }, 256);
  const panel = (w, h, pos, color, intensity) => {
    const m = new THREE.Mesh(
      new THREE.PlaneGeometry(w, h),
      new THREE.MeshBasicMaterial({ color: new THREE.Color(color).multiplyScalar(intensity), alphaMap: box, transparent: true, side: THREE.DoubleSide }),
    );
    m.position.copy(pos);
    m.lookAt(0, 0, 0);
    room.add(m);
  };
  panel(9, 7, new THREE.Vector3(-8, 9, 10), '#ffffff', 0.9);
  panel(5, 14, new THREE.Vector3(13, 1, -3), '#ffd9a0', 3.2);
  panel(14, 4, new THREE.Vector3(0, -12, 6), '#ffd9a0', 0.9);
  panel(4, 4, new THREE.Vector3(8, 6, 10), '#ffffff', 1.2);
  const pm = new THREE.PMREMGenerator(renderer);
  const env = pm.fromScene(room, 0.02).texture;
  pm.dispose();
  return env;
}

// The nebula inside the glass: three fbm layers fake a volume; stars; indigo fresnel.
const NEBULA_VERT = `varying vec3 vP; varying vec3 vN; varying vec3 vV;
void main(){ vP = position; vN = normalize(normalMatrix*normal); vec4 mv = modelViewMatrix*vec4(position,1.0); vV = normalize(-mv.xyz); gl_Position = projectionMatrix*mv; }`;
const NEBULA_FRAG = `uniform float uT; uniform vec3 uA; uniform vec3 uB; uniform vec3 uC;
varying vec3 vP; varying vec3 vN; varying vec3 vV;
float h(vec3 p){ return fract(sin(dot(p, vec3(127.1,311.7,74.7)))*43758.5453); }
float n3(vec3 p){ vec3 i=floor(p), f=fract(p); f=f*f*(3.0-2.0*f);
  return mix(mix(mix(h(i),h(i+vec3(1,0,0)),f.x),mix(h(i+vec3(0,1,0)),h(i+vec3(1,1,0)),f.x),f.y),
             mix(mix(h(i+vec3(0,0,1)),h(i+vec3(1,0,1)),f.x),mix(h(i+vec3(0,1,1)),h(i+vec3(1,1,1)),f.x),f.y),f.z); }
float fbm(vec3 p){ float a=0.5, s=0.0; for(int i=0;i<5;i++){ s+=a*n3(p); p*=2.03; a*=0.5; } return s; }
void main(){
  vec3 p = normalize(vP);
  float fr = 1.0 - max(dot(vN, vV), 0.0);
  vec3 col = vec3(0.02, 0.02, 0.07) + uA*0.22*fbm(p*1.1+3.0);
  for (int k=0;k<3;k++){
    float d = float(k)*0.33;
    vec3 q = p*(1.6+d) + vec3(0.0, uT*0.05, d*3.1);
    float a = fbm(q*1.3);
    float b = fbm(q*2.4 + 7.0);
    float cloud = smoothstep(0.45, 0.78, a);
    vec3 c = mix(uA, uB, smoothstep(0.35, 0.8, b));
    c = mix(c, uC*1.4, smoothstep(0.5, 0.8, b) * smoothstep(0.2, -0.6, p.y - p.x*0.5));
    col += c * cloud * (1.0 - d*0.35);
  }
  vec3 cell = floor(p*38.0);
  float st = step(0.985, h(cell)) * smoothstep(0.32, 0.0, length(fract(p*38.0)-0.5));
  col += vec3(1.0,0.97,0.92)*st*1.6;
  col += uA * pow(fr, 2.5) * 0.9;
  gl_FragColor = vec4(col, 1.0);
}`;

function geometry(geo) {
  geo.deleteAttribute('normal');
  geo.deleteAttribute('uv');
  const m = mergeVertices(geo, 1e-4);
  m.computeVertexNormals();
  return m;
}

/** Surface point and normal under screen position (x, y), seen from the camera side. */
function surfaceAt(mesh, x, y) {
  mesh.updateMatrixWorld(true);
  const hit = new THREE.Raycaster(new THREE.Vector3(x, y, 20), new THREE.Vector3(0, 0, -1)).intersectObject(mesh, false)[0];
  return { p: hit.point, n: hit.face.normal.clone().transformDirection(mesh.matrixWorld) };
}

function stickTo(obj, p, n) {
  obj.position.copy(p);
  obj.quaternion.setFromUnitVectors(new THREE.Vector3(0, 0, 1), n.clone().normalize());
}

/** One glowing almond eye: shaded warm white, with a soft glow over it. */
function eye(w, h) {
  const s = new THREE.Shape();
  s.moveTo(-w, 0);
  s.bezierCurveTo(-w * 0.62, h * 1.36, w * 0.62, h * 1.36, w, 0);
  s.bezierCurveTo(w * 0.62, -h * 1.3, -w * 0.62, -h * 1.3, -w, 0);
  const geo = new THREE.ExtrudeGeometry(s, { depth: 0.01, bevelEnabled: true, bevelThickness: h * 0.35, bevelSize: h * 0.12, bevelSegments: 8, curveSegments: 32 });
  geo.center();
  const g = new THREE.Group();
  g.add(new THREE.Mesh(geo, new THREE.MeshPhysicalMaterial({ color: '#fff4e4', emissive: '#fff1dc', emissiveIntensity: 0.85, roughness: 0.15, clearcoat: 1, clearcoatRoughness: 0.05 })));
  const glow = sprite('#fff2dc', 0.32);
  glow.scale.set(w * 4.2, h * 5.0, 1);
  glow.position.z = h * 0.6;
  glow.material.depthTest = false;
  glow.renderOrder = 10;
  g.add(glow);
  return g;
}

function orb() {
  const group = new THREE.Group();
  const nebula = new THREE.ShaderMaterial({
    vertexShader: NEBULA_VERT,
    fragmentShader: NEBULA_FRAG,
    uniforms: { uT: { value: 0.6 }, uA: { value: new THREE.Color('#5b5bd6') }, uB: { value: new THREE.Color('#7a55e0') }, uC: { value: new THREE.Color('#c39a2e') } },
  });
  const inner = new THREE.Mesh(new THREE.SphereGeometry(R * 0.99, 96, 72), nebula);
  inner.rotation.y = 0.6 * 0.05;
  group.add(inner);
  const shell = new THREE.Mesh(
    new THREE.SphereGeometry(R, 128, 96),
    new THREE.MeshPhysicalMaterial({
      color: '#ffffff', roughness: 0, metalness: 0, transmission: 1, thickness: 0, ior: 1.33,
      clearcoat: 0, iridescence: 0.55, iridescenceIOR: 1.35, iridescenceThicknessRange: [180, 520],
      specularIntensity: 1, envMapIntensity: 1.2, attenuationColor: '#cfd0ff', attenuationDistance: 6,
    }),
  );
  group.add(shell);
  // Indigo rim light: the glass edge glows like the live orb.
  const rim = new THREE.Mesh(
    new THREE.SphereGeometry(R * 1.002, 96, 72),
    new THREE.ShaderMaterial({
      transparent: true, depthWrite: false, blending: THREE.AdditiveBlending, toneMapped: false,
      uniforms: { uCol: { value: new THREE.Color('#8f8cff') } },
      vertexShader: 'varying vec3 vN; varying vec3 vV; void main(){ vN = normalize(normalMatrix*normal); vec4 mv = modelViewMatrix*vec4(position,1.0); vV = normalize(-mv.xyz); gl_Position = projectionMatrix*mv; }',
      fragmentShader: 'uniform vec3 uCol; varying vec3 vN; varying vec3 vV; void main(){ float f = 1.0 - max(dot(vN, vV), 0.0); float a = pow(f, 3.0) * (0.55 + 0.45 * smoothstep(-0.6, 0.6, vN.x + vN.y)); gl_FragColor = vec4(uCol * a * 1.3, 1.0); }',
    }),
  );
  rim.renderOrder = 5;
  group.add(rim);
  // Painted key-light gloss, top left.
  const gloss = sprite('#ffffff', 0.95);
  gloss.material.blending = THREE.AdditiveBlending;
  const g = surfaceAt(shell, -0.4 * R, 0.52 * R);
  stickTo(gloss, g.p.add(g.n.clone().multiplyScalar(0.01)), g.n);
  gloss.rotateZ(Math.atan2(0.4, 0.52) + Math.PI / 2);
  gloss.scale.set(0.78 * R, 0.36 * R, 1);
  gloss.renderOrder = 8;
  group.add(gloss);
  for (const side of [-1, 1]) {
    const e = eye(R * 0.16, R * 0.105);
    const { p, n } = surfaceAt(shell, side * 0.3 * R, 0.07 * R);
    stickTo(e, p.add(n.clone().multiplyScalar(-0.02)), n.lerp(new THREE.Vector3(0, 0, 1), 0.35));
    group.add(e);
  }
  return group;
}

/** The tilted orbit: brass strokes in Du rows I, II, II, I and a faint track. */
function orbit() {
  const ring = new THREE.Group();
  const brass = new THREE.MeshPhysicalMaterial({ color: '#f0c063', metalness: 0.8, roughness: 0.28, clearcoat: 0.8, envMapIntensity: 2.5, emissive: '#7a5214', emissiveIntensity: 0.6 });
  const pill = new THREE.CapsuleGeometry(0.1, 0.3, 8, 24);
  const orbitR = R * 1.3;
  [1, 2, 2, 1].forEach((count, k) => {
    for (let j = 0; j < count; j++) {
      const a = (k / 4) * Math.PI * 2 + (j - (count - 1) / 2) * 0.17;
      const m = new THREE.Mesh(pill, brass);
      m.position.set(Math.cos(a) * orbitR, 0, Math.sin(a) * orbitR);
      m.rotation.set(0, -a, 0);
      ring.add(m);
    }
  });
  const track = new THREE.Mesh(
    new THREE.TorusGeometry(orbitR, 0.018, 8, 200),
    new THREE.MeshBasicMaterial({ color: '#e6c27a', transparent: true, opacity: 0.35, toneMapped: false }),
  );
  track.rotation.x = Math.PI / 2;
  ring.add(track);
  ring.rotation.set(0.38, 0.6 * 0.25 - 0.15, -0.16);
  return ring;
}

/** macOS superellipse body (n = 4.6), as in the previous vector master. */
function squircle(g, x0, y0, s) {
  const n = 4.6, a = s / 2, cx = x0 + a, cy = y0 + a;
  g.beginPath();
  for (let i = 0; i <= 720; i++) {
    const t = (i / 720) * Math.PI * 2;
    const ct = Math.cos(t), st = Math.sin(t);
    const x = cx + a * Math.sign(ct) * Math.abs(ct) ** (2 / n);
    const y = cy + a * Math.sign(st) * Math.abs(st) ** (2 / n);
    i ? g.lineTo(x, y) : g.moveTo(x, y);
  }
  g.closePath();
}

/** Renders the icon and returns the 1024 px master as a PNG data URL. */
export function renderIcon() {
  const gl = document.createElement('canvas');
  const renderer = new THREE.WebGLRenderer({ canvas: gl, antialias: true, preserveDrawingBuffer: true });
  renderer.setPixelRatio(1);
  renderer.setSize(BODY, BODY, false);
  renderer.toneMapping = THREE.NeutralToneMapping;
  renderer.outputColorSpace = THREE.SRGBColorSpace;
  const scene = new THREE.Scene();
  scene.environment = studioEnvironment(renderer);
  const cam = new THREE.PerspectiveCamera(30, 1, 0.1, 100);
  cam.position.set(0, 0.25, 10);
  cam.lookAt(0, 0, 0);

  // Opaque backdrop wall, so the glass transmission sees it.
  const half = Math.tan(THREE.MathUtils.degToRad(15)) * 13 * 1.2;
  const back = new THREE.Mesh(new THREE.PlaneGeometry(half * 2, half * 2), new THREE.MeshBasicMaterial({ map: backdropTexture(), toneMapped: false }));
  back.position.set(0, 0.25 * 1.3 - 0.1, -3);
  scene.add(back);
  const shadow = sprite('#000000', 0.55);
  shadow.position.set(0, -0.55, -2.9);
  shadow.scale.set(4.4, 3.0, 1);
  scene.add(shadow);

  const subject = orb();
  subject.add(orbit());
  scene.add(subject);
  const key = new THREE.DirectionalLight('#ffffff', 1.4);
  key.position.set(-4, 6, 6);
  const rimLight = new THREE.DirectionalLight('#ffd9a0', 1.2);
  rimLight.position.set(5, 2, -4);
  scene.add(key, rimLight, new THREE.AmbientLight('#ffffff', 0.15));
  renderer.render(scene, cam);

  // Squircle with the macOS drop shadow and a light bevel, at 2048, then halved.
  const big = document.createElement('canvas');
  big.width = big.height = 2048;
  const g = big.getContext('2d');
  g.save();
  g.shadowColor = 'rgba(0,0,0,0.42)';
  g.shadowBlur = 56;
  g.shadowOffsetY = 24;
  squircle(g, 200, 200, BODY);
  g.fillStyle = '#000';
  g.fill();
  g.restore();
  g.save();
  squircle(g, 200, 200, BODY);
  g.clip();
  g.drawImage(gl, 200, 200, BODY, BODY);
  const bevel = g.createLinearGradient(0, 200, 0, 200 + BODY);
  bevel.addColorStop(0, 'rgba(255,255,255,0.32)');
  bevel.addColorStop(0.25, 'rgba(255,255,255,0.05)');
  bevel.addColorStop(0.75, 'rgba(0,0,0,0)');
  bevel.addColorStop(1, 'rgba(0,0,0,0.25)');
  g.strokeStyle = bevel;
  g.lineWidth = 5;
  squircle(g, 200, 200, BODY);
  g.stroke();
  g.restore();

  const out = document.createElement('canvas');
  out.width = out.height = 1024;
  const o = out.getContext('2d');
  o.imageSmoothingQuality = 'high';
  o.drawImage(big, 0, 0, 1024, 1024);
  return out.toDataURL('image/png');
}
