// Neutrino hero: the inside of a water Cherenkov detector.
// A cylinder lined with gold photomultiplier tubes, drawn in one fragment
// shader. Each forge event (a push, a read, a CI run, an approval) is a
// charged particle: its Cherenkov cone lights a ring of tubes, coloured by
// when the light arrived, and the HUD labels the ring.

const FEED = [
  { k: 0, t: 'ntr push', s: 'main · pre-receive rules · post-receive hook' },
  { k: 1, t: 'history', s: '100 commits of git.git · 8 ms' },
  { k: 2, t: 'ci · warm start', s: '.vzsave template restored · ~630 ms' },
  { k: 1, t: 'search', s: 'messages, authors, hashes · first 20 hits · 21 ms' },
  { k: 0, t: 'review', s: 'AST move detected · formatting folded' },
  { k: 2, t: 'merge', s: 'Face ID · Secure Enclave P-256 signature' },
  { k: 1, t: 'cache disk', s: 'vault.rs suite · 44.73 s → 4.40 s' },
  { k: 0, t: 'provenance', s: 'Ed25519 · SLSA L3 attestation' },
  { k: 2, t: 'memoize', s: 'verified result reused · 0 ms' },
  { k: 0, t: 'mirror', s: 'GitHub copy · at most a push behind' },
  { k: 1, t: 'refs', s: 'every branch & tag of git.git · 73 ms' },
  { k: 2, t: 'snapshot-on-fail', s: 'VM frozen · ntr run attach' },
];
const KCOL = ['#c9b8ff', '#8fe9ff', '#ffcf7a'];
const KNAME = ['git', 'reads', 'ci · trust'];

const VERT = `attribute vec2 a;void main(){gl_Position=vec4(a,0.,1.);}`;
const FRAG = `
precision highp float;
uniform vec2 uRes;
uniform float uTime, uTanHalf, uPix;
uniform vec3 uCam, uFwd, uRight, uUp;
uniform vec4 uP[4];
uniform vec4 uD[4];
uniform vec4 uX[4];
#define RAD 1.0
#define HGT 1.2
const float SP = 6.2831853 / 84.0;

float h12(vec2 p){ p = fract(p * vec2(123.34, 456.21)); p += dot(p, p + 45.32); return fract(p.x * p.y); }

vec4 hexc(vec2 p){
  const vec2 s = vec2(1.0, 1.7320508);
  vec4 hc = floor(vec4(p, p - vec2(0.5, 0.8660254)) / s.xyxy) + 0.5;
  vec4 h = vec4(p - hc.xy * s, p - (hc.zw + 0.5) * s);
  return dot(h.xy, h.xy) < dot(h.zw, h.zw) ? vec4(h.xy, hc.xy) : vec4(h.zw, hc.zw + 0.5);
}

vec3 kcol(float k, float tt){
  vec3 a = k < 0.5 ? vec3(0.72, 0.55, 1.00) : (k < 1.5 ? vec3(0.25, 0.90, 1.00) : vec3(1.00, 0.74, 0.25));
  vec3 b = k < 0.5 ? vec3(0.36, 0.34, 1.00) : (k < 1.5 ? vec3(0.22, 0.50, 1.00) : vec3(1.00, 0.36, 0.22));
  return mix(a, b, tt);
}

vec2 segRay(vec3 ro, vec3 rd, vec3 a, vec3 b){
  vec3 ba = b - a; vec3 oa = ro - a;
  float d1 = dot(rd, ba), d2 = dot(ba, ba), d3 = dot(rd, oa), d4 = dot(ba, oa);
  float s = clamp((d4 - d1 * d3) / max(d2 - d1 * d1, 1e-5), 0.0, 1.0);
  vec3 q = a + ba * s;
  float tr = max(dot(q - ro, rd), 0.0);
  return vec2(length(ro + rd * tr - q), tr);
}

void main(){
  vec2 uv = (gl_FragCoord.xy - 0.5 * uRes) / uRes.y;
  vec3 ro = uCam;
  vec3 rd = normalize(uFwd + (uv.x * uRight + uv.y * uUp) * 2.0 * uTanHalf);

  float qa = max(rd.x * rd.x + rd.z * rd.z, 1e-5);
  float qb = 2.0 * (ro.x * rd.x + ro.z * rd.z);
  float qc = ro.x * ro.x + ro.z * ro.z - RAD * RAD;
  float t = (-qb + sqrt(max(qb * qb - 4.0 * qa * qc, 0.0))) / (2.0 * qa);
  vec3 p = ro + rd * t;
  float isCap = step(HGT, abs(p.y));
  vec3 N, T, B; vec2 s2;
  if (isCap > 0.5) {
    float sy = sign(rd.y);
    t = (sy * HGT - ro.y) / rd.y; p = ro + rd * t;
    N = vec3(0.0, -sy, 0.0); T = vec3(1.0, 0.0, 0.0); B = vec3(0.0, 0.0, 1.0); s2 = p.xz;
  } else {
    float ang = atan(p.z, p.x);
    N = -vec3(p.x, 0.0, p.z) / RAD; T = vec3(-sin(ang), 0.0, cos(ang)); B = vec3(0.0, 1.0, 0.0);
    s2 = vec2(ang * RAD, p.y);
  }

  vec4 hx = hexc(s2 / SP);
  vec2 lo = hx.xy, id = hx.zw;
  vec2 cs = id * vec2(1.0, 1.7320508) * SP;
  vec3 pc = isCap > 0.5 ? vec3(cs.x, p.y, cs.y) : vec3(cos(cs.x / RAD) * RAD, cs.y, sin(cs.x / RAD) * RAD);
  float valid = isCap > 0.5 ? step(length(pc.xz), RAD - 0.6 * SP) : step(abs(pc.y), HGT - 0.55 * SP);
  if (isCap > 0.5) id += vec2(311.0, 173.0) * sign(p.y);

  float rr = length(lo);
  float ndv = max(dot(-rd, N), 0.18);
  float aa = clamp(t * uPix / SP / ndv, 0.004, 0.25);
  float tubeR = 0.405;
  float dome = (1.0 - smoothstep(tubeR - aa, tubeR + aa, rr)) * valid;

  vec2 ln = lo / tubeR; float l2 = min(dot(ln, ln), 1.0);
  vec3 nL = normalize(vec3(ln * 0.92, sqrt(max(1.0 - l2 * 0.85, 0.0))));
  vec3 n = normalize(T * nL.x + B * nL.y + N * nL.z);
  vec3 V = -rd;

  vec3 lp = uCam + vec3(0.22, 0.32, 0.05);
  vec3 L = lp - p; float dl = length(L); L /= dl;
  float lit = 1.0 / (1.0 + dl * dl * 0.6);
  float spec = pow(max(dot(n, normalize(L + V)), 0.0), 110.0);
  float diff = max(dot(n, L), 0.0);
  float fres = pow(1.0 - max(dot(n, V), 0.0), 3.0);

  vec3 amber = mix(vec3(0.05, 0.032, 0.012), vec3(0.42, 0.29, 0.09), smoothstep(0.05, 0.95, l2));
  vec3 tube = (amber * (0.3 + diff * 1.1) + vec3(0.70, 0.52, 0.22) * fres * 0.55) * lit * 1.5
            + vec3(1.0, 0.93, 0.78) * spec * lit * 2.6;
  float sheetLight = max(dot(N, L), 0.0) * lit;
  vec3 col = vec3(0.006, 0.008, 0.016) + vec3(0.020, 0.024, 0.045) * sheetLight;
  float rim = (1.0 - smoothstep(0.0, aa + 0.01, abs(rr - 0.438) - 0.012)) * valid;
  col += vec3(0.10, 0.10, 0.13) * rim * lit;
  col = mix(col, tube, dome);

  vec3 emit = vec3(0.0);
  vec3 glow = vec3(0.0);
  for (int i = 0; i < 4; i++) {
    if (uD[i].w < -0.5) continue;
    vec3 P = uP[i].xyz; float t0 = uP[i].w;
    vec3 D = uD[i].xyz; float k = uD[i].w; float seed = uX[i].w;
    vec3 w = pc - P; float dist = length(w);
    float ang = acos(clamp(dot(w / dist, D), -1.0, 1.0)) + (h12(id + seed) - 0.5) * uX[i].y;
    float th = 0.7330;
    float band = smoothstep(th + 0.035, th - 0.005, ang) * smoothstep(th - uX[i].x, th - uX[i].x * 0.45, ang);
    float age = uTime - (t0 + dist * 0.34);
    float on = step(0.0, age) * (exp(-age * 0.72) + 0.8 * exp(-age * 8.0));
    float occ = step(h12(id * 1.37 + seed * 7.1), 0.84);
    float q = band * on * occ * uX[i].z * valid;
    emit += kcol(k, clamp((th - ang) / uX[i].x, 0.0, 1.0)) * q;

    float ta = uTime - t0;
    float len = min(ta * 1.4, 0.55);
    vec2 sr = segRay(ro, rd, P, P + D * len);
    float fade = exp(-ta * 1.2) * step(0.0, ta) * step(sr.y, t);
    glow += mix(vec3(0.55, 0.85, 1.0), kcol(k, 0.0), 0.4) * (exp(-sr.x * sr.x / 0.00012) * 0.9 + exp(-sr.x * 38.0) * 0.22) * fade;
  }
  float halo = smoothstep(0.66, 0.36, rr);
  col += emit * (dome * (1.2 + 1.0 * (1.0 - l2)) + halo * 0.45);
  col += emit * emit * dome * 0.12;

  float dn = step(0.9978, h12(id + floor(uTime * 5.0) * 0.137));
  col += vec3(0.62, 0.56, 1.0) * dn * dome * 0.45;

  vec3 fogC = vec3(0.004, 0.010, 0.026);
  col = mix(col, fogC, 1.0 - exp(-t * 0.22));
  col += glow;
  col += vec3(0.010, 0.018, 0.040) * pow(max(dot(rd, normalize(lp - ro + vec3(0.0, 0.6, -1.2))), 0.0), 6.0);

  col = 1.0 - exp(-col * 1.4);
  col = pow(col, vec3(0.94));
  float vig = smoothstep(1.35, 0.25, length(uv * vec2(0.85, 1.15)));
  col *= mix(0.28, 1.0, vig);
  col += (h12(gl_FragCoord.xy + fract(uTime * 7.0) * 91.0) - 0.5) * 0.022;
  gl_FragColor = vec4(max(col, 0.0), 1.0);
}`;

const RAD = 1, HGT = 1.2, TH = 0.733;

function wallHit(o, d) {
  const a = Math.max(d[0] * d[0] + d[2] * d[2], 1e-5);
  const b = 2 * (o[0] * d[0] + o[2] * d[2]);
  const c = o[0] * o[0] + o[2] * o[2] - RAD * RAD;
  let t = (-b + Math.sqrt(Math.max(b * b - 4 * a * c, 0))) / (2 * a);
  let y = o[1] + d[1] * t;
  if (Math.abs(y) > HGT) t = (Math.sign(d[1]) * HGT - o[1]) / d[1];
  return t;
}
const add = (a, b, s = 1) => [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s];
const dot = (a, b) => a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
const norm = (a) => { const l = Math.hypot(a[0], a[1], a[2]) || 1; return [a[0] / l, a[1] / l, a[2] / l]; };
const cross = (a, b) => [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];

export function detector(hero, { reduce = false, onEvent = () => {} } = {}) {
  const cv = hero.querySelector('#det-gl');
  const hud = hero.querySelector('#det-hud');
  const gl = cv.getContext('webgl', { antialias: false, alpha: false, depth: false, stencil: false, powerPreference: 'high-performance', preserveDrawingBuffer: false });
  if (!gl) { hero.classList.add('no-gl'); return null; }

  const sh = (type, src) => { const s = gl.createShader(type); gl.shaderSource(s, src); gl.compileShader(s); if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) console.error(gl.getShaderInfoLog(s)); return s; };
  const prog = gl.createProgram();
  gl.attachShader(prog, sh(gl.VERTEX_SHADER, VERT));
  gl.attachShader(prog, sh(gl.FRAGMENT_SHADER, FRAG));
  gl.linkProgram(prog);
  if (!gl.getProgramParameter(prog, gl.LINK_STATUS)) { console.error(gl.getProgramInfoLog(prog)); hero.classList.add('no-gl'); return null; }
  gl.useProgram(prog);
  const buf = gl.createBuffer();
  gl.bindBuffer(gl.ARRAY_BUFFER, buf);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  const aLoc = gl.getAttribLocation(prog, 'a');
  gl.enableVertexAttribArray(aLoc);
  gl.vertexAttribPointer(aLoc, 2, gl.FLOAT, false, 0, 0);
  const U = {};
  for (const n of ['uRes', 'uTime', 'uTanHalf', 'uPix', 'uCam', 'uFwd', 'uRight', 'uUp', 'uP', 'uD', 'uX']) U[n] = gl.getUniformLocation(prog, n);

  const hx = hud.getContext('2d');
  let W = 0, H = 0, dpr = 1, quality = innerWidth < 720 ? 0.72 : 0.66;
  const tanHalf = Math.tan((72 * Math.PI) / 180 / 2);
  function size() {
    const r = hero.getBoundingClientRect();
    W = Math.max(1, Math.round(r.width)); H = Math.max(1, Math.round(r.height));
    dpr = Math.min(devicePixelRatio || 1, 2);
    cv.width = Math.round(W * dpr * quality); cv.height = Math.round(H * dpr * quality);
    hud.width = Math.round(W * dpr); hud.height = Math.round(H * dpr);
    gl.viewport(0, 0, cv.width, cv.height);
  }

  // Camera: low in the tank, looking across at the far wall and up toward the top cap.
  const ptr = { x: 0, y: 0, tx: 0, ty: 0 };
  const cam = { pos: [0, -0.5, 0.6], f: [0, 0, -1], r: [1, 0, 0], u: [0, 1, 0] };
  function camera(t) {
    ptr.x += (ptr.tx - ptr.x) * 0.04; ptr.y += (ptr.ty - ptr.y) * 0.04;
    const yaw = (reduce ? 0 : Math.sin(t * 0.045) * 0.22) + ptr.x * 0.14 + 0.06;
    const pitch = 0.3 + ptr.y * 0.07;
    cam.pos = [Math.sin(t * 0.03) * (reduce ? 0 : 0.05), -0.5, 0.6];
    cam.f = norm([Math.sin(yaw) * Math.cos(pitch), Math.sin(pitch), -Math.cos(yaw) * Math.cos(pitch)]);
    cam.r = norm(cross(cam.f, [0, 1, 0]));
    cam.u = cross(cam.r, cam.f);
  }
  const rayAt = (sx, sy) => { // css px -> world dir
    const ux = (sx - W / 2) / H, uy = (H / 2 - sy) / H;
    return norm(add(cam.f, add(cam.r.map((v) => v * ux), cam.u, uy), 2 * tanHalf));
  };
  const project = (X) => {
    const v = add(X, cam.pos, -1); const z = dot(v, cam.f);
    if (z <= 0.01) return null;
    return [W / 2 + (dot(v, cam.r) / z / (2 * tanHalf)) * H, H / 2 - (dot(v, cam.u) / z / (2 * tanHalf)) * H];
  };

  // Where HUD labels may sit: below the nav, right of the headline, above the event panel.
  const safe = (x, y) => {
    if (y < 92 || y > H - 70 || x < 16 || x > W - 120) return false;
    const hr = hero.getBoundingClientRect();
    const box = { l: x, t: y - 36, r: x + 360, b: y + 6 }; // where the label will be drawn
    if (box.r > W - 8) return false;
    for (const el of hero.querySelectorAll('[data-avoid]')) {
      const r = el.getBoundingClientRect();
      if (!r.width) continue;
      const o = { l: r.left - hr.left - 12, t: r.top - hr.top - 12, r: r.right - hr.left + 12, b: r.bottom - hr.top + 12 };
      if (box.l < o.r && box.r > o.l && box.t < o.b && box.b > o.t) return false;
    }
    return true;
  };

  // Events
  const slots = Array.from({ length: 4 }, () => null);
  let feedI = 0, evN = 412, lastSpawn = -10, quiet = false, stills = 0;
  const rnd = Math.random;
  function spawn(t, sx, sy, item) {
    let i = slots.findIndex((s) => !s);
    if (i < 0) { let o = 0; slots.forEach((s, j) => { if (s.t0 < slots[o].t0) o = j; }); i = o; }
    const phone = W < 720;
    if (sx == null) {
      sx = phone ? W * (0.18 + rnd() * 0.64) : W * (0.48 + rnd() * 0.44);
      sy = phone ? H * (0.12 + rnd() * 0.3) : H * (0.18 + rnd() * 0.5);
    }
    const dir = rayAt(sx, sy);
    // vertex a short way in front of the wall, so the ring reads as a ring
    const tw = wallHit(cam.pos, dir);
    const back = Math.min(tw * 0.7, 0.42 + rnd() * 0.42);
    const P = add(cam.pos, dir, Math.max(0.05, tw - back));
    const D = norm(add(dir, [(rnd() - 0.5) * 0.3, (rnd() - 0.5) * 0.24, (rnd() - 0.5) * 0.3]));
    item = item || FEED[feedI++ % FEED.length];
    const electron = rnd() < 0.35;
    const th = wallHit(P, D);
    const hit = add(P, D, th);
    // label anchor: a point on the ring that lands on screen, clear of the copy and the event panel
    const side = norm(cross(D, cam.u)), up2 = norm(cross(side, D));
    let edge = null, fallback = null;
    for (const deg of [60, 30, 90, 120, 0, 150, -30, 180, -60, -90]) {
      const a = (deg * Math.PI) / 180;
      const rd = norm(add(D.map((v) => v * Math.cos(TH)), add(side.map((v) => v * Math.cos(a)), up2, Math.sin(a)), Math.sin(TH)));
      const X = add(P, rd, wallHit(P, rd));
      const sp = project(X);
      if (!sp) continue;
      fallback = fallback || X;
      if (safe(sp[0], sp[1])) { edge = X; break; }
    }
    if (W < 720) edge = null; // no room beside the copy on phones: the event panel carries the label
    slots[i] = { P, D, t0: t, k: item.k, item, n: ++evN, hit, edge, dist: th,
      len: electron ? 0.26 : 0.13, fuzz: electron ? 0.12 : 0.03, gain: electron ? 1.05 : 1.3, seed: rnd() * 100 };
    lastSpawn = t;
    if (!quiet) onEvent({ n: evN, item, color: KCOL[item.k] });
    return slots[i];
  }

  const PU = new Float32Array(16), DU = new Float32Array(16), XU = new Float32Array(16);
  function upload(t) {
    for (let i = 0; i < 4; i++) {
      const s = slots[i];
      if (s && t - s.t0 > 4.6) slots[i] = null;
      const e = slots[i];
      if (!e) { DU[i * 4 + 3] = -1; continue; }
      PU.set([...e.P, e.t0], i * 4); DU.set([...e.D, e.k], i * 4); XU.set([e.len, e.fuzz, e.gain, e.seed], i * 4);
    }
    gl.uniform4fv(U.uP, PU); gl.uniform4fv(U.uD, DU); gl.uniform4fv(U.uX, XU);
  }

  const MONO = '500 10.5px "Geist Mono", ui-monospace, monospace';
  function drawHud(t) {
    hx.setTransform(dpr, 0, 0, dpr, 0, 0);
    hx.clearRect(0, 0, W, H);
    for (const e of slots) {
      if (!e) continue;
      const c = project(e.hit), a = e.edge && project(e.edge);
      if (!c) continue;
      const age = t - e.t0 - e.dist * 0.34;
      const alpha = Math.max(0, Math.min(1, age * 3)) * Math.max(0, Math.min(1, (3.6 - age) / 0.8));
      if (alpha <= 0.01) continue;
      const col = KCOL[e.k];
      hx.globalAlpha = alpha;
      // vertex crosshair at the ring centre
      hx.strokeStyle = col; hx.lineWidth = 1;
      const g = 7 + (1 - Math.min(1, age)) * 10;
      hx.beginPath();
      hx.moveTo(c[0] - g, c[1]); hx.lineTo(c[0] - 3, c[1]); hx.moveTo(c[0] + 3, c[1]); hx.lineTo(c[0] + g, c[1]);
      hx.moveTo(c[0], c[1] - g); hx.lineTo(c[0], c[1] - 3); hx.moveTo(c[0], c[1] + 3); hx.lineTo(c[0], c[1] + g);
      hx.stroke();
      if (!a) continue;
      // leader from the ring edge to the label
      const lx = Math.min(W - 16, Math.max(16, a[0] + 26)), ly = Math.max(96, a[1] - 22);
      hx.globalAlpha = alpha * 0.7;
      hx.beginPath(); hx.arc(a[0], a[1], 2.2, 0, Math.PI * 2); hx.fillStyle = col; hx.fill();
      hx.beginPath(); hx.moveTo(a[0], a[1]); hx.lineTo(lx - 6, ly + 4); hx.lineTo(lx, ly + 4); hx.stroke();
      hx.globalAlpha = alpha;
      hx.font = MONO; hx.textBaseline = 'alphabetic';
      const l1 = `EVT ${String(e.n).padStart(5, '0')} · ${e.item.t.toUpperCase()}`;
      const l2 = e.item.s;
      const w = Math.max(hx.measureText(l1).width, hx.measureText(l2).width);
      const bx = lx + w + 16 > W - 12 ? Math.max(12, W - 12 - w - 16) : lx;
      hx.fillStyle = 'rgba(4,5,10,.62)';
      hx.fillRect(bx, ly - 10, w + 16, 34);
      hx.fillStyle = col; hx.fillRect(bx, ly - 10, 2, 34);
      hx.fillText(l1, bx + 9, ly + 2);
      hx.fillStyle = 'rgba(228,224,240,.78)'; hx.fillText(l2, bx + 9, ly + 16);
    }
    hx.globalAlpha = 1;
  }

  const t00 = performance.now();
  let frames = 0, acc = 0, lastNow = 0;
  function frame(now) {
    const t = (now - t00) / 1000;
    camera(t);
    if (!reduce && t - lastSpawn > 1.75) spawn(t);
    gl.uniform2f(U.uRes, cv.width, cv.height);
    gl.uniform1f(U.uTime, t);
    gl.uniform1f(U.uTanHalf, tanHalf);
    gl.uniform1f(U.uPix, (2 * tanHalf) / cv.height);
    gl.uniform3fv(U.uCam, cam.pos); gl.uniform3fv(U.uFwd, cam.f); gl.uniform3fv(U.uRight, cam.r); gl.uniform3fv(U.uUp, cam.u);
    upload(t);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
    drawHud(t);
    // adaptive resolution: step down if frames are slow
    if (lastNow) { acc += now - lastNow; frames++; }
    lastNow = now;
    if (frames === 45) {
      const avg = acc / frames; frames = 0; acc = 0;
      if (avg > 24 && quality > 0.42) { quality *= 0.82; size(); }
    }
  }

  size();
  addEventListener('resize', () => { size(); if (reduce) still(); }, { passive: true });
  hero.addEventListener('pointermove', (e) => {
    const r = hero.getBoundingClientRect();
    ptr.tx = ((e.clientX - r.left) / r.width - 0.5) * 2; ptr.ty = -((e.clientY - r.top) / r.height - 0.5) * 2;
  }, { passive: true });
  hero.addEventListener('pointerleave', () => { ptr.tx = 0; ptr.ty = 0; });

  function still() { // reduced motion: one composed frame with rings in flight
    const t = 30;
    camera(t);
    slots.fill(null);
    quiet = stills++ > 0; evN = 412; // re-renders (resize, fonts) redraw the same three events
    [[0.62, 0.34, 0], [0.84, 0.62, 2], [0.36, 0.2, 1]].forEach(([x, y, f], j) => {
      const e = spawn(t, W * (W < 720 ? x - 0.15 : x), H * y, FEED[f]);
      e.t0 = t - 1.05 - j * 0.3;
    });
    quiet = false;
    lastNow = 0; frame(t00 + t * 1000);
  }

  let running = false, raf = 0, visible = true;
  const loop = (now) => { if (!running) return; frame(now); raf = requestAnimationFrame(loop); };
  const sync = () => {
    const want = !reduce && visible && !document.hidden;
    if (want && !running) { running = true; lastNow = 0; raf = requestAnimationFrame(loop); }
    if (!want && running) { running = false; cancelAnimationFrame(raf); }
  };
  new IntersectionObserver((es) => { visible = es[0].isIntersecting; sync(); }).observe(hero);
  document.addEventListener('visibilitychange', sync);
  if (reduce) { if (document.fonts) document.fonts.ready.then(still); still(); } else sync();

  return {
    fire(sx, sy) {
      const t = (performance.now() - t00) / 1000;
      if (reduce) { const tt = 30; const e = spawn(tt, sx, sy); e.t0 = tt - 1.05; lastNow = 0; frame(t00 + tt * 1000); return; }
      spawn(t, sx, sy);
    },
    legend: KNAME.map((n, i) => ({ n, c: KCOL[i] })),
  };
}
