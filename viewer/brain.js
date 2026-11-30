/* Cortex « Cerveau » : rendu WebGL2 du graphe du code, sans dépendance.
 * Une couche = un appel de dessin : halos de dossiers, halos de fichiers, arêtes (LINES indexées),
 * nœuds (quads instanciés), lueurs des nœuds allumés. Les données viennent du blob binaire de
 * `src/brain.rs` ; ce fichier sert aussi tel quel dans l'export HTML autonome.
 * Aucun nœud ni lien n'est inventé : tout ce qui est dessiné vient du blob. */
(function () {
'use strict';
const KIND_NAMES = ['function', 'method', 'class', 'struct', 'interface', 'enum', 'type', 'const', 'other'];
/* teintes ambre sur fond quasi noir */
const KIND_RGB = [[255, 176, 77], [255, 198, 120], [255, 236, 205], [255, 142, 76], [255, 215, 161], [255, 122, 61], [224, 160, 112], [166, 106, 56], [122, 90, 58]];

function parse(buf) {
  const dv = new DataView(buf);
  if (String.fromCharCode(dv.getUint8(0), dv.getUint8(1), dv.getUint8(2), dv.getUint8(3)) !== 'CBRN') throw new Error('not a Cortex brain');
  const u = o => dv.getUint32(o, true), f = o => dv.getFloat32(o, true);
  const d = { n: u(8), e: u(12), nf: u(16), nd: u(20), total: u(24), hidden: u(28), extractMs: f(32), layoutMs: f(36), strLen: u(40), cached: u(44) === 1, totalFiles: u(48) };
  let o = 64;
  const take = (C, c) => { const a = new C(buf, o, c); o += Math.ceil(c * C.BYTES_PER_ELEMENT / 4) * 4; return a; };
  d.x = take(Float32Array, d.n); d.y = take(Float32Array, d.n); d.nodeFile = take(Uint32Array, d.n);
  d.kind = take(Uint8Array, d.n); d.rank = take(Uint8Array, d.n); d.edges = take(Uint32Array, 2 * d.e);
  d.fx = take(Float32Array, d.nf); d.fy = take(Float32Array, d.nf); d.fr = take(Float32Array, d.nf); d.fFolder = take(Uint32Array, d.nf); d.fN = take(Uint32Array, d.nf);
  d.dx = take(Float32Array, d.nd); d.dy = take(Float32Array, d.nd); d.dr = take(Float32Array, d.nd); d.dParent = take(Uint32Array, d.nd); d.dDepth = take(Uint8Array, d.nd); d.dN = take(Uint32Array, d.nd);
  const lines = new TextDecoder().decode(new Uint8Array(buf, o, d.strLen)).split('\n');
  d.filePath = lines.slice(0, d.nf); d.folderPath = lines.slice(d.nf, d.nf + d.nd); d.name = lines.slice(d.nf + d.nd, d.nf + d.nd + d.n);
  return d;
}

const VS_NODE = `#version 300 es
in vec2 a_c; in vec2 a_pos; in float a_size; in vec4 a_col;
uniform mat3 u_m; uniform vec2 u_res; uniform float u_zoom; uniform float u_min;
out vec2 v_uv; out vec4 v_col; out float v_px;
void main(){
  vec3 p = u_m * vec3(a_pos, 1.0);
  float r = max(u_min, a_size * u_zoom);
  v_px = r; v_uv = a_c; v_col = a_col;
  gl_Position = vec4(p.xy + a_c * r / (u_res * 0.5), 0.0, 1.0);
}`;
const FS_NODE = `#version 300 es
precision mediump float;
in vec2 v_uv; in vec4 v_col; in float v_px; uniform float u_gain;
out vec4 o;
void main(){
  float d = length(v_uv);
  float aa = 1.5 / max(v_px, 1.0);
  float a = 1.0 - smoothstep(1.0 - aa, 1.0, d);
  float dim = clamp(v_px / 2.2, 0.45, 1.0);
  o = vec4(v_col.rgb, a * dim * u_gain);
}`;
const VS_EDGE = `#version 300 es
in vec3 a_pos; uniform mat3 u_m; out float v_a;
void main(){ vec3 p = u_m * vec3(a_pos.xy, 1.0); v_a = a_pos.z; gl_Position = vec4(p.xy, 0.0, 1.0); }`;
const FS_FLAT = `#version 300 es
precision mediump float; in float v_a; uniform vec4 u_col; out vec4 o; void main(){ o = vec4(u_col.rgb, u_col.a * v_a); }`;
const VS_DISC = `#version 300 es
in vec2 a_c; in vec3 a_disc; uniform mat3 u_m; uniform vec2 u_res; uniform float u_zoom;
out vec2 v_uv; out float v_r;
void main(){
  vec3 p = u_m * vec3(a_disc.xy, 1.0);
  float r = a_disc.z * u_zoom;
  v_uv = a_c; v_r = max(r, 1.0);
  gl_Position = vec4(p.xy + a_c * r / (u_res * 0.5), 0.0, 1.0);
}`;
const FS_DISC = `#version 300 es
precision mediump float; in vec2 v_uv; in float v_r; uniform vec4 u_col; uniform vec2 u_fr; uniform float u_px; out vec4 o;
void main(){
  float d = length(v_uv);
  float w = clamp(u_px / v_r, 0.002, 0.3);
  float fill = u_fr.x * (1.0 - smoothstep(1.0 - w, 1.0, d));
  float ring = u_fr.y * smoothstep(1.0 - 2.0 * w, 1.0 - w, d) * (1.0 - smoothstep(1.0 - w, 1.0, d));
  o = vec4(u_col.rgb, fill + ring);
}`;
const VS_GLOW = `#version 300 es
in vec2 a_c; in vec4 a_g; uniform mat3 u_m; uniform vec2 u_res; uniform float u_zoom;
out vec2 v_uv; out float v_i; out float v_h;
void main(){
  vec3 p = u_m * vec3(a_g.xy, 1.0);
  float r = max(9.0, a_g.z * u_zoom * 2.6) * (0.55 + 0.9 * a_g.w);
  v_uv = a_c; v_i = a_g.w; v_h = a_g.z;
  gl_Position = vec4(p.xy + a_c * r / (u_res * 0.5), 0.0, 1.0);
}`;
const FS_GLOW = `#version 300 es
precision mediump float; in vec2 v_uv; in float v_i; uniform vec3 u_col; out vec4 o;
void main(){
  float d = length(v_uv);
  float g = exp(-d * d * 4.2) * v_i;
  float core = (1.0 - smoothstep(0.10, 0.20, d)) * min(1.0, v_i * 1.6);
  o = vec4(mix(u_col, vec3(1.0, 0.96, 0.88), core), clamp(g + core, 0.0, 1.0));
}`;

function compile(gl, type, src) {
  const s = gl.createShader(type); gl.shaderSource(s, src); gl.compileShader(s);
  if (!gl.getShaderParameter(s, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(s));
  return s;
}
function program(gl, vs, fs) {
  const p = gl.createProgram(); gl.attachShader(p, compile(gl, gl.VERTEX_SHADER, vs)); gl.attachShader(p, compile(gl, gl.FRAGMENT_SHADER, fs));
  gl.linkProgram(p);
  if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p));
  const u = {}; const n = gl.getProgramParameter(p, gl.ACTIVE_UNIFORMS);
  for (let i = 0; i < n; i++) { const a = gl.getActiveUniform(p, i); u[a.name] = gl.getUniformLocation(p, a.name); }
  return { p, u };
}

function create(opts) {
  const canvas = opts.canvas, ov = opts.overlay;
  const gl = canvas.getContext('webgl2', { antialias: false, alpha: false, powerPreference: 'high-performance', preserveDrawingBuffer: false });
  if (!gl) throw new Error('WebGL2 is not available');
  const octx = ov.getContext('2d');
  const BG = [0x11 / 255, 0x13 / 255, 0x1b / 255];
  const progs = { node: program(gl, VS_NODE, FS_NODE), edge: program(gl, VS_EDGE, FS_FLAT), disc: program(gl, VS_DISC, FS_DISC), glow: program(gl, VS_GLOW, FS_GLOW) };
  const quad = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, quad);
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 1, -1, -1, 1, 1, 1]), gl.STATIC_DRAW);

  const B = { d: null, vaos: {}, bufs: {}, cam: { cx: 0, cy: 0, zoom: 1, rot: 0 }, fit: 1, W: 1, H: 1, dpr: 1, dirty: true,
    hover: -1, sel: -1, act: [], trail: [], rotate: false, fps: { dts: [], last: 0 }, first: null, adj: null, grid: null, keyMap: null, fileMap: null, animating: null, showFps: false, t0: performance.now() };

  function attrib(prog, name, size, type, norm, divisor, buf, stride, offset) {
    const loc = gl.getAttribLocation(prog.p, name); if (loc < 0) return;
    gl.bindBuffer(gl.ARRAY_BUFFER, buf); gl.enableVertexAttribArray(loc);
    gl.vertexAttribPointer(loc, size, type, norm, stride || 0, offset || 0); gl.vertexAttribDivisor(loc, divisor);
  }
  function mkBuf(target, data, usage) { const b = gl.createBuffer(); gl.bindBuffer(target, b); gl.bufferData(target, data, usage || gl.STATIC_DRAW); return b; }

  function load(buf) {
    const t0 = performance.now();
    const d = parse(buf); B.d = d;
    const n = d.n, e = d.e;
    // degrés, voisins (CSR), taille et couleur des nœuds
    const deg = new Uint32Array(n + 1);
    for (let i = 0; i < 2 * e; i++) deg[d.edges[i]]++;
    const off = new Uint32Array(n + 1); for (let i = 0; i < n; i++) off[i + 1] = off[i] + deg[i];
    const cur = off.slice(0, n), nb = new Uint32Array(2 * e);
    for (let i = 0; i < e; i++) { const a = d.edges[2 * i], b = d.edges[2 * i + 1]; nb[cur[a]++] = b; nb[cur[b]++] = a; }
    B.adj = { off, nb }; d.deg = deg;
    const size = new Float32Array(n), col = new Uint8Array(4 * n), pos = new Float32Array(2 * n);
    // teinte par dossier de premier niveau : les grappes se lisent sans légende
    const top = new Uint32Array(d.nd);
    for (let i = 1; i < d.nd; i++) { let a = i; while (d.dParent[a] !== 0 && d.dParent[a] !== 0xFFFFFFFF) a = d.dParent[a]; top[i] = a; }
    const tints = [[255, 118, 48], [255, 150, 40], [255, 184, 80], [255, 214, 120], [240, 128, 72], [255, 168, 96]];
    const fileTint = new Uint8Array(d.nf);
    for (let f = 0; f < d.nf; f++) { const t = top[d.fFolder[f]] || 0; fileTint[f] = (t * 2654435761 >>> 0) % tints.length; }
    for (let i = 0; i < n; i++) {
      const k = d.kind[i] < 9 ? d.kind[i] : 8, kc = KIND_RGB[k], tc = tints[fileTint[d.nodeFile[i]]];
      const lum = (kc[0] * 0.3 + kc[1] * 0.59 + kc[2] * 0.11) / 200;
      size[i] = Math.min(0.62, 0.27 + 0.07 * Math.log2(1 + deg[i]));
      col[4 * i] = Math.min(255, tc[0] * lum); col[4 * i + 1] = Math.min(255, tc[1] * lum); col[4 * i + 2] = Math.min(255, tc[2] * lum); col[4 * i + 3] = 255;
      pos[2 * i] = d.x[i]; pos[2 * i + 1] = d.y[i];
    }
    // grille de sélection (tri par comptage)
    let minx = Infinity, miny = Infinity, maxx = -Infinity, maxy = -Infinity;
    for (let i = 0; i < n; i++) { const x = d.x[i], y = d.y[i]; if (x < minx) minx = x; if (x > maxx) maxx = x; if (y < miny) miny = y; if (y > maxy) maxy = y; }
    if (!isFinite(minx)) { minx = miny = -1; maxx = maxy = 1; }
    const cs = Math.max(1e-3, Math.sqrt(((maxx - minx) * (maxy - miny)) / Math.max(1, n / 3)));
    const gw = Math.max(1, Math.ceil((maxx - minx) / cs) + 1), gh = Math.max(1, Math.ceil((maxy - miny) / cs) + 1);
    const cstart = new Uint32Array(gw * gh + 1), cell = new Uint32Array(n);
    for (let i = 0; i < n; i++) { const c = ((d.y[i] - miny) / cs | 0) * gw + ((d.x[i] - minx) / cs | 0); cell[i] = c; cstart[c + 1]++; }
    for (let i = 0; i < gw * gh; i++) cstart[i + 1] += cstart[i];
    const fill = cstart.slice(0, gw * gh), items = new Uint32Array(n);
    for (let i = 0; i < n; i++) items[fill[cell[i]]++] = i;
    B.grid = { minx, miny, cs, gw, gh, cstart, items };
    // centre et cadrage (percentile 99 de la distance au centre : les isolés ne dictent pas le zoom)
    let sx = 0, sy = 0; for (let i = 0; i < n; i++) { sx += d.x[i]; sy += d.y[i]; }
    const cx = n ? sx / n : 0, cy = n ? sy / n : 0;
    const dist = new Float32Array(n); for (let i = 0; i < n; i++) dist[i] = Math.hypot(d.x[i] - cx, d.y[i] - cy);
    const sorted = dist.slice().sort(); const rmax = n ? Math.max(1, sorted[Math.min(n - 1, Math.floor(n * 0.975))]) : 1;
    B.home = { cx, cy, rmax };
    // index id -> nœud (pour allumer les symboles consultés par l'agent)
    const km = new Map();
    for (let i = 0; i < n; i++) km.set(d.filePath[d.nodeFile[i]] + '#' + d.name[i] + (d.rank[i] > 1 ? '~' + d.rank[i] : ''), i);
    B.keyMap = km;
    B.fileMap = new Map(d.filePath.map((p, i) => [p, i]));
    // tampons GPU
    for (const k in B.bufs) gl.deleteBuffer(B.bufs[k]);
    const bf = B.bufs = {};
    bf.pos = mkBuf(gl.ARRAY_BUFFER, pos); bf.size = mkBuf(gl.ARRAY_BUFFER, size); bf.col = mkBuf(gl.ARRAY_BUFFER, col);
    const ev = new Float32Array(6 * e);
    const lref = Math.max(1e-3, B.home.rmax * 0.035);
    for (let i = 0; i < e; i++) {
      const a = d.edges[2 * i], b = d.edges[2 * i + 1], xa = d.x[a], ya = d.y[a], xb = d.x[b], yb = d.y[b];
      const al = 1 / Math.pow(1 + Math.hypot(xa - xb, ya - yb) / lref, 0.75);
      ev[6 * i] = xa; ev[6 * i + 1] = ya; ev[6 * i + 2] = al; ev[6 * i + 3] = xb; ev[6 * i + 4] = yb; ev[6 * i + 5] = al;
    }
    bf.edges = mkBuf(gl.ARRAY_BUFFER, ev);
    const folders = new Float32Array(3 * d.nd), files = new Float32Array(3 * d.nf);
    for (let i = 0; i < d.nd; i++) { folders[3 * i] = d.dx[i]; folders[3 * i + 1] = d.dy[i]; folders[3 * i + 2] = i === 0 ? 0 : d.dr[i]; }
    for (let i = 0; i < d.nf; i++) { files[3 * i] = d.fx[i]; files[3 * i + 1] = d.fy[i]; files[3 * i + 2] = d.fr[i]; }
    bf.folders = mkBuf(gl.ARRAY_BUFFER, folders); bf.files = mkBuf(gl.ARRAY_BUFFER, files);
    bf.dyn = gl.createBuffer(); bf.dynLines = gl.createBuffer();
    // VAO
    const V = B.vaos;
    V.node = gl.createVertexArray(); gl.bindVertexArray(V.node);
    attrib(progs.node, 'a_c', 2, gl.FLOAT, false, 0, quad); attrib(progs.node, 'a_pos', 2, gl.FLOAT, false, 1, bf.pos);
    attrib(progs.node, 'a_size', 1, gl.FLOAT, false, 1, bf.size); attrib(progs.node, 'a_col', 4, gl.UNSIGNED_BYTE, true, 1, bf.col);
    V.edge = gl.createVertexArray(); gl.bindVertexArray(V.edge);
    attrib(progs.edge, 'a_pos', 3, gl.FLOAT, false, 0, bf.edges);
    V.folders = gl.createVertexArray(); gl.bindVertexArray(V.folders);
    attrib(progs.disc, 'a_c', 2, gl.FLOAT, false, 0, quad); attrib(progs.disc, 'a_disc', 3, gl.FLOAT, false, 1, bf.folders);
    V.files = gl.createVertexArray(); gl.bindVertexArray(V.files);
    attrib(progs.disc, 'a_c', 2, gl.FLOAT, false, 0, quad); attrib(progs.disc, 'a_disc', 3, gl.FLOAT, false, 1, bf.files);
    V.glow = gl.createVertexArray(); gl.bindVertexArray(V.glow);
    attrib(progs.glow, 'a_c', 2, gl.FLOAT, false, 0, quad); attrib(progs.glow, 'a_g', 4, gl.FLOAT, false, 1, bf.dyn);
    V.lines = gl.createVertexArray(); gl.bindVertexArray(V.lines);
    attrib(progs.edge, 'a_pos', 3, gl.FLOAT, false, 0, bf.dynLines);
    gl.bindVertexArray(null);
    B.hover = -1; B.sel = -1; B.act = []; B.trail = [];
    B.loadMs = performance.now() - t0;
    resize(); home(false);
    B.dirty = true;
    return d;
  }

  function resize() {
    const dpr = B.dprFixed || Math.min(window.devicePixelRatio || 1, 2);
    const r = canvas.parentElement.getBoundingClientRect();
    const W = Math.max(2, Math.round(r.width * dpr)), H = Math.max(2, Math.round(r.height * dpr));
    if (canvas.width !== W || canvas.height !== H) { canvas.width = W; canvas.height = H; ov.width = W; ov.height = H; }
    B.W = W; B.H = H; B.dpr = dpr; B.dirty = true;
  }
  function home(animate) {
    if (!B.d) return;
    if (animate) B.touched = false;
    const z = Math.min(B.W, B.H) / (2 * B.home.rmax) * 0.95;
    B.fit = z;
    const to = { cx: B.home.cx, cy: B.home.cy, zoom: z, rot: B.cam.rot };
    if (animate) { animateTo(to, 700); B.touched = false; } else Object.assign(B.cam, to);
    B.dirty = true;
  }
  function matrix(cam, W, H) {
    const c = Math.cos(cam.rot), s = Math.sin(cam.rot), z = cam.zoom;
    // écran (px) = z * R * (p - c) + (W/2, H/2) ; clip = (x/W*2-1, 1-y/H*2)
    const a = z * c, b = z * s;
    const tx = -(a * cam.cx - b * cam.cy), ty = -(b * cam.cx + a * cam.cy);
    // x_s = a*x - b*y + tx + W/2 ; y_s = b*x + a*y + ty + H/2
    const m = [
      2 * a / W, -2 * b / H, 0,
      -2 * b / W, -2 * a / H, 0,
      2 * (tx + W / 2) / W - 1, 1 - 2 * (ty + H / 2) / H, 1];
    return new Float32Array(m);
  }
  function toWorld(px, py, cam, W, H) {
    const c = Math.cos(cam.rot), s = Math.sin(cam.rot), z = cam.zoom;
    const x = (px - W / 2) / z, y = (py - H / 2) / z;
    return [cam.cx + c * x + s * y, cam.cy - s * x + c * y];
  }

  function animateTo(to, ms) {
    B.touched = true;
    const from = Object.assign({}, B.cam), t0 = performance.now();
    B.animating = { from, to, t0, ms };
    B.dirty = true;
  }
  function stepAnim(now) {
    const a = B.animating; if (!a) return;
    let t = Math.min(1, (now - a.t0) / a.ms); const e = t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2;
    const lz = Math.log(a.from.zoom) + (Math.log(a.to.zoom) - Math.log(a.from.zoom)) * e;
    B.cam.zoom = Math.exp(lz); B.cam.cx = a.from.cx + (a.to.cx - a.from.cx) * e; B.cam.cy = a.from.cy + (a.to.cy - a.from.cy) * e;
    if (a.to.rot !== undefined) B.cam.rot = a.from.rot + (a.to.rot - a.from.rot) * e;
    if (t >= 1) B.animating = null;
    B.dirty = true;
  }

  /* ───────── rendu ───────── */
  function setMat(p, m) { gl.uniformMatrix3fv(p.u.u_m, false, m); }
  function render(now, forExport) {
    const d = B.d; if (!d) return;
    const cam = B.cam, W = B.W, H = B.H, m = matrix(cam, W, H);
    gl.viewport(0, 0, W, H);
    gl.clearColor(BG[0], BG[1], BG[2], 1); gl.clear(gl.COLOR_BUFFER_BIT);
    gl.enable(gl.BLEND); gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    const rel = cam.zoom / B.fit;
    const dp = B.dpr;
    // 1. halos de dossiers (au loin) et de fichiers (en s'approchant)
    const P = progs.disc; gl.useProgram(P.p); setMat(P, m); gl.uniform2f(P.u.u_res, W, H); gl.uniform1f(P.u.u_zoom, cam.zoom); gl.uniform1f(P.u.u_px, 1.4 * dp);
    const fadeF = clamp01((rel - 1.2) / 3), fadeFout = 1 - clamp01((rel - 40) / 40);
    gl.uniform4f(P.u.u_col, 1.0, 0.59, 0.16, 1);
    gl.uniform2f(P.u.u_fr, 0.028 * (1 - 0.6 * clamp01((rel - 2) / 6)), 0.30);
    gl.bindVertexArray(B.vaos.folders); gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, d.nd);
    if (fadeF > 0) {
      gl.uniform2f(P.u.u_fr, 0.045 * fadeF * fadeFout, 0.30 * fadeF * fadeFout);
      gl.bindVertexArray(B.vaos.files); gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, d.nf);
    }
    // 2. arêtes : un seul appel, alpha selon le zoom et le nombre d'arêtes
    if (d.e) {
      const E = progs.edge; gl.useProgram(E.p); setMat(E, m);
      const a = Math.min(0.8, Math.max(0.03, 0.2 * Math.pow(Math.max(rel, 0.6), 0.45) / Math.pow(1 + d.e / 50000, 0.5)));
      gl.uniform4f(E.u.u_col, 1.0, 0.62, 0.22, a);
      gl.bindVertexArray(B.vaos.edge); gl.drawArrays(gl.LINES, 0, 2 * d.e);
    }
    // 3. nœuds
    const N = progs.node; gl.useProgram(N.p); setMat(N, m); gl.uniform2f(N.u.u_res, W, H); gl.uniform1f(N.u.u_zoom, cam.zoom);
    gl.uniform1f(N.u.u_min, 1.15 * dp); gl.uniform1f(N.u.u_gain, 0.10 + 0.90 * clamp01((rel - 1) / 18));
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE);
    gl.bindVertexArray(B.vaos.node); gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, d.n);
    gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    // 4. voisins éclairés (survol / sélection) : arêtes puis lueurs, dynamiques mais petites
    drawDynamic(now, m);
    gl.bindVertexArray(null);
    if (!forExport) labels(octx, W, H, cam, now); // le survol et les étiquettes sont dessinés par-dessus
  }
  function clamp01(x) { return x < 0 ? 0 : x > 1 ? 1 : x; }

  function drawDynamic(now, m) {
    const d = B.d, cam = B.cam, W = B.W, H = B.H;
    const focus = B.hover >= 0 ? B.hover : B.sel;
    const glow = [], lines = [];
    const push = (i, size, inten) => glow.push(d.x[i], d.y[i], size, inten);
    if (focus >= 0) {
      const { off, nb } = B.adj;
      const k = Math.min(off[focus + 1] - off[focus], 600);
      for (let j = 0; j < k; j++) {
        const t = nb[off[focus] + j];
        lines.push(d.x[focus], d.y[focus], 1, 0.62, 0.22, 0.85, d.x[t], d.y[t], 1, 0.62, 0.22, 0.85);
        push(t, Math.max(0.5, 0.27 + 0.07 * Math.log2(1 + d.deg[t])), 0.55);
      }
      push(focus, 0.9, 1.0);
    }
    if (B.sel >= 0 && B.sel !== focus) push(B.sel, 0.9, 0.9);
    // allumages (activité de l'agent) : décroissance exponentielle
    const keep = [];
    for (const a of B.act) {
      const age = (now - a.t) / 1000, inten = a.s * Math.exp(-age / 3.2);
      if (inten < 0.02) continue;
      keep.push(a);
      if (a.i >= 0) push(a.i, 1.1, Math.min(1.2, inten));
      else if (a.f >= 0) { glow.push(d.fx[a.f], d.fy[a.f], d.fr[a.f] * 0.35, Math.min(1.0, inten * 0.8)); }
    }
    B.act = keep;
    // sillage : segments entre les points d'attention successifs de l'agent
    for (let i = 1; i < B.trail.length; i++) {
      const p = B.trail[i - 1], q = B.trail[i], age = (now - q.t) / 1000, al = 0.9 * Math.exp(-age / 5);
      if (al < 0.03) continue;
      lines.push(p.x, p.y, 1, 0.78, 0.4, al, q.x, q.y, 1, 0.78, 0.4, al);
    }
    B.trail = B.trail.filter(q => (now - q.t) < 14000);
    if (lines.length) {
      const E = progs.edge; gl.useProgram(E.p); setMat(E, m);
      // lignes colorées par sommet : on réutilise le programme plat avec une couleur moyenne (alpha moyen)
      let a = 0; for (let i = 5; i < lines.length; i += 6) a += lines[i]; a = a / (lines.length / 6);
      gl.uniform4f(E.u.u_col, 1.0, 0.72, 0.32, Math.min(0.95, a));
      const arr = new Float32Array(lines.length / 6 * 3); for (let i = 0, j = 0; i < lines.length; i += 6) { arr[j++] = lines[i]; arr[j++] = lines[i + 1]; arr[j++] = 1; }
      gl.bindBuffer(gl.ARRAY_BUFFER, B.bufs.dynLines); gl.bufferData(gl.ARRAY_BUFFER, arr, gl.DYNAMIC_DRAW);
      gl.bindVertexArray(B.vaos.lines); gl.drawArrays(gl.LINES, 0, arr.length / 3);
    }
    if (glow.length) {
      const G = progs.glow; gl.useProgram(G.p); setMat(G, m); gl.uniform2f(G.u.u_res, W, H); gl.uniform1f(G.u.u_zoom, cam.zoom);
      gl.uniform3f(G.u.u_col, 1.0, 0.59, 0.16);
      gl.blendFunc(gl.SRC_ALPHA, gl.ONE);
      gl.bindBuffer(gl.ARRAY_BUFFER, B.bufs.dyn); gl.bufferData(gl.ARRAY_BUFFER, new Float32Array(glow), gl.DYNAMIC_DRAW);
      gl.bindVertexArray(B.vaos.glow); gl.drawArraysInstanced(gl.TRIANGLE_STRIP, 0, 4, glow.length / 4);
      gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
    }
  }

  /* ───────── étiquettes (niveaux de détail) ───────── */
  function worldToScreen(x, y, cam, W, H) {
    const c = Math.cos(cam.rot), s = Math.sin(cam.rot), z = cam.zoom, dx = x - cam.cx, dy = y - cam.cy;
    return [z * (c * dx - s * dy) + W / 2, z * (s * dx + c * dy) + H / 2];
  }
  function labels(ctx, W, H, cam, now) {
    ctx.clearRect(0, 0, W, H);
    const d = B.d; if (!d) return;
    const dp = B.dpr, used = [];
    const free = (x, y, w, h) => { for (const u of used) if (x < u[0] + u[2] && x + w > u[0] && y < u[1] + u[3] && y + h > u[1]) return false; used.push([x, y, w, h]); return true; };
    const text = (s, x, y, px, rgba, bold) => {
      ctx.font = (bold ? '600 ' : '') + px + 'px ui-monospace,Consolas,monospace';
      const w = ctx.measureText(s).width;
      if (!free(x - w / 2 - 3, y - px, w + 6, px + 6)) return false;
      ctx.lineWidth = 3 * dp; ctx.strokeStyle = 'rgba(17,19,27,.85)'; ctx.strokeText(s, x - w / 2, y);
      ctx.fillStyle = rgba; ctx.fillText(s, x - w / 2, y); return true;
    };
    const z = cam.zoom;
    // dossiers : du plus grand au plus petit, quand leur disque est lisible
    const order = [];
    for (let i = 1; i < d.nd; i++) { const r = d.dr[i] * z; if (r >= 30 * dp && r < Math.max(W, H) * 1.1) order.push(i); }
    order.sort((a, b) => d.dr[b] - d.dr[a]);
    let nl = 0;
    for (const i of order) {
      const [sx, sy] = worldToScreen(d.dx[i], d.dy[i], cam, W, H);
      if (sx < -50 || sy < -50 || sx > W + 50 || sy > H + 50) continue;
      const nm = d.folderPath[i].split('/').pop(), r = d.dr[i] * z;
      const px = Math.round(Math.max(11, Math.min(24, Math.sqrt(r / dp) * 1.35)) * dp);
      const strong = Math.min(1, r / (90 * dp));
      if (text(nm, sx, sy, px, 'rgba(255,196,130,' + (0.45 + 0.4 * strong) + ')', true) && ++nl > 70) break;
    }
    // fichiers
    if (z / B.fit > 3) {
      let c = 0;
      for (let i = 0; i < d.nf && c < 140; i++) {
        const r = d.fr[i] * z; if (r < 22 * dp) continue;
        const [sx, sy] = worldToScreen(d.fx[i], d.fy[i] - d.fr[i] * 0.0, cam, W, H);
        if (sx < 0 || sy < 0 || sx > W || sy > H) continue;
        const nm = d.filePath[i].split('/').pop();
        if (text(nm, sx, sy - r - 4 * dp, Math.round(11 * dp), 'rgba(235,225,210,.72)', false)) c++;
      }
    }
    // symboles : très près, les plus connectés d'abord (collisions écartées)
    if (z > 9) {
      const half = (Math.max(W, H) / z) * 0.75, ax = cam.cx, ay = cam.cy;
      const g = B.grid, cand = [];
      const x0 = Math.max(0, ((ax - half - g.minx) / g.cs) | 0), x1 = Math.min(g.gw - 1, ((ax + half - g.minx) / g.cs) | 0);
      const y0 = Math.max(0, ((ay - half - g.miny) / g.cs) | 0), y1 = Math.min(g.gh - 1, ((ay + half - g.miny) / g.cs) | 0);
      for (let cy = y0; cy <= y1 && cand.length < 6000; cy++) for (let cx = x0; cx <= x1; cx++) {
        const c = cy * g.gw + cx; for (let k = g.cstart[c]; k < g.cstart[c + 1]; k++) cand.push(g.items[k]);
      }
      cand.sort((a, b) => d.deg[b] - d.deg[a] || a - b);
      let c = 0;
      for (const i of cand) {
        const [sx, sy] = worldToScreen(d.x[i], d.y[i], cam, W, H);
        if (sx < 0 || sy < 0 || sx > W || sy > H) continue;
        const rr = Math.max(1.15 * dp, Math.min(0.62, 0.27 + 0.07 * Math.log2(1 + d.deg[i])) * z);
        if (text(d.name[i], sx, sy - rr - 3 * dp, Math.round(11 * dp), 'rgba(255,236,205,.92)', false) && ++c >= 260) break;
      }
    }
    // nœuds allumés : leur nom reste affiché tant qu'ils brillent
    for (const a of B.act) {
      if (a.i < 0) continue;
      const age = (now - a.t) / 1000, al = a.s * Math.exp(-age / 3.2); if (al < 0.15) continue;
      const [sx, sy] = worldToScreen(d.x[a.i], d.y[a.i], cam, W, H);
      if (sx < 0 || sy < 0 || sx > W || sy > H) continue;
      text(d.name[a.i], sx, sy - 16 * dp, Math.round(12 * dp), 'rgba(255,214,150,' + Math.min(1, al + 0.2) + ')', true);
    }
    // survol : nom du nœud
    const f = B.hover >= 0 ? B.hover : -1;
    if (f >= 0) {
      const [sx, sy] = worldToScreen(d.x[f], d.y[f], cam, W, H);
      text(d.name[f], sx, sy - 18 * dp, Math.round(13 * dp), 'rgba(255,255,255,.98)', true);
    }
    if (B.showFps) {
      const s = stats(); ctx.font = Math.round(12 * dp) + 'px ui-monospace,Consolas,monospace'; ctx.fillStyle = 'rgba(255,196,130,.9)';
      ctx.fillText(s.fps.toFixed(0) + ' fps · ' + s.p95.toFixed(1) + ' ms p95 · ' + fmt(d.n) + ' nodes · ' + fmt(d.e) + ' links', 12 * dp, H - 14 * dp);
    }
  }
  const fmt = n => n.toLocaleString(opts.locale || undefined);

  /* ───────── interaction ───────── */
  function pick(mx, my) {
    const d = B.d; if (!d || !B.grid) return -1;
    const cam = B.cam, dp = B.dpr, [wx, wy] = toWorld(mx * dp, my * dp, cam, B.W, B.H);
    const g = B.grid, rad = Math.max(8 * dp / cam.zoom, 0.0001);
    const x0 = Math.max(0, ((wx - rad - g.minx) / g.cs) | 0), x1 = Math.min(g.gw - 1, ((wx + rad - g.minx) / g.cs) | 0);
    const y0 = Math.max(0, ((wy - rad - g.miny) / g.cs) | 0), y1 = Math.min(g.gh - 1, ((wy + rad - g.miny) / g.cs) | 0);
    let best = -1, bd = Infinity;
    for (let cy = y0; cy <= y1; cy++) for (let cx = x0; cx <= x1; cx++) {
      const c = cy * g.gw + cx; if (c < 0 || c >= g.gw * g.gh) continue;
      for (let k = g.cstart[c]; k < g.cstart[c + 1]; k++) {
        const i = g.items[k], dx = d.x[i] - wx, dy = d.y[i] - wy, dd = dx * dx + dy * dy;
        if (dd < bd) { bd = dd; best = i; }
      }
    }
    return best >= 0 && Math.sqrt(bd) <= rad ? best : -1;
  }
  function info(i) {
    const d = B.d; if (!d || i < 0) return null;
    const path = d.filePath[d.nodeFile[i]], nm = d.name[i], rk = d.rank[i];
    const { off } = B.adj;
    // appelants / appelés : les arêtes sont (appelant, appelé)
    let out = 0, inn = 0;
    const nb = B.adj.nb;
    // le CSR est non orienté : on compte depuis la liste d'arêtes seulement à la demande (clic), sinon degré total
    return { idx: i, id: 'S:' + path + '#' + nm + (rk > 1 ? '~' + rk : ''), name: nm, path, kind: KIND_NAMES[d.kind[i]] || 'other', degree: d.deg[i], neighbors: off[i + 1] - off[i] };
  }
  let drag = null;
  function pos(e) { const r = ov.getBoundingClientRect(); return [e.clientX - r.left, e.clientY - r.top]; }
  ov.addEventListener('pointerdown', e => { B.touched = true; ov.setPointerCapture(e.pointerId); const [x, y] = pos(e); drag = { x, y, cx: B.cam.cx, cy: B.cam.cy, moved: false, t: performance.now() }; B.animating = null; });
  ov.addEventListener('pointermove', e => {
    const [x, y] = pos(e);
    if (drag) {
      const dp = B.dpr, dx = (x - drag.x) * dp, dy = (y - drag.y) * dp;
      if (Math.abs(dx) + Math.abs(dy) > 4) drag.moved = true;
      if (drag.moved) {
        const c = Math.cos(B.cam.rot), s = Math.sin(B.cam.rot), z = B.cam.zoom;
        B.cam.cx = drag.cx - (c * dx + s * dy) / z; B.cam.cy = drag.cy - (-s * dx + c * dy) / z; B.dirty = true; ov.style.cursor = 'grabbing';
      }
      return;
    }
    const h = pick(x, y);
    if (h !== B.hover) { B.hover = h; B.dirty = true; ov.style.cursor = h >= 0 ? 'pointer' : 'default'; opts.onHover && opts.onHover(info(h), x, y); }
  });
  ov.addEventListener('pointerup', e => {
    const [x, y] = pos(e); const was = drag; drag = null; ov.style.cursor = B.hover >= 0 ? 'pointer' : 'default';
    if (was && !was.moved) { const h = pick(x, y); B.sel = h; B.dirty = true; opts.onSelect && opts.onSelect(info(h)); }
  });
  ov.addEventListener('pointerleave', () => { if (B.hover >= 0) { B.hover = -1; B.dirty = true; opts.onHover && opts.onHover(null); } });
  ov.addEventListener('wheel', e => {
    e.preventDefault(); B.animating = null; B.touched = true;
    const [x, y] = pos(e), dp = B.dpr, cam = B.cam;
    const f = Math.exp(-e.deltaY * (e.ctrlKey ? 0.01 : 0.0016));
    const nz = Math.min(B.fit * 400, Math.max(B.fit * 0.45, cam.zoom * f));
    const [wx, wy] = toWorld(x * dp, y * dp, cam, B.W, B.H);
    cam.zoom = nz;
    const [wx2, wy2] = toWorld(x * dp, y * dp, cam, B.W, B.H);
    cam.cx += wx - wx2; cam.cy += wy - wy2; B.dirty = true;
  }, { passive: false });
  ov.addEventListener('dblclick', e => {
    const [x, y] = pos(e), h = pick(x, y);
    if (h >= 0) animateTo({ cx: B.d.x[h], cy: B.d.y[h], zoom: Math.max(B.cam.zoom, 26), rot: B.cam.rot }, 600);
    else home(true);
  });
  window.addEventListener('resize', () => { if (!canvas.isConnected) return; resize(); if (B.d) { if (B.touched) B.fit = Math.min(B.W, B.H) / (2 * B.home.rmax) * 0.95; else home(false); } });

  /* ───────── API ───────── */
  function indexOfId(id) {
    if (!B.keyMap) return -1;
    if (id.startsWith('S:')) { const i = B.keyMap.get(id.slice(2)); return i === undefined ? -1 : i; }
    return -1;
  }
  function stats() {
    const ds = B.fps.dts.slice(-240); if (!ds.length) return { fps: 0, p95: 0, avg: 0 };
    const avg = ds.reduce((a, b) => a + b, 0) / ds.length, s = ds.slice().sort((a, b) => a - b);
    return { fps: 1000 / avg, avg, p95: s[Math.min(s.length - 1, Math.floor(s.length * 0.95))] };
  }
  let raf = 0;
  function loop(now) {
    raf = requestAnimationFrame(loop);
    if (!canvas.isConnected || !B.d) return;
    if (B.fps.last) { const dt = now - B.fps.last; if (B.continuous || B.dirty) B.fps.dts.push(dt); if (B.fps.dts.length > 600) B.fps.dts.shift(); }
    B.fps.last = now;
    if (B.rotate) { B.cam.rot += (B.rotSpeed || 0.05) * ((B.fps.dts[B.fps.dts.length - 1] || 16) / 1000); B.dirty = true; }
    stepAnim(now);
    if (B.act.length || B.trail.length || B.continuous) B.dirty = true;
    if (!B.dirty) return;
    B.dirty = false;
    render(now);
    if (B.first === null) { B.first = performance.now() - B.t0; opts.onFirstFrame && opts.onFirstFrame(B.first); }
  }
  raf = requestAnimationFrame(loop);

  function light(ids, strength) {
    const now = performance.now(); let firstPos = null;
    for (const id of ids) {
      const s = strength || 1;
      if (id.startsWith('S:')) {
        const i = indexOfId(id); if (i < 0) continue;
        B.act.push({ i, f: -1, t: now, s });
        if (!firstPos) firstPos = { x: B.d.x[i], y: B.d.y[i], t: now };
      } else if (id.startsWith('F:')) {
        const f = B.fileMap && B.fileMap.get(id.slice(2)); if (f === undefined) continue;
        B.act.push({ i: -1, f, t: now, s: s * 0.8 });
        if (!firstPos) firstPos = { x: B.d.fx[f], y: B.d.fy[f], t: now };
      }
    }
    if (B.act.length > 500) B.act = B.act.slice(-500);
    if (firstPos) { B.trail.push(firstPos); if (B.trail.length > 24) B.trail.shift(); }
    B.dirty = true;
    return !!firstPos;
  }
  function focusId(id, zoom, instant) {
    const i = indexOfId(id); if (i < 0) return false;
    const to = { cx: B.d.x[i], cy: B.d.y[i], zoom: Math.max(zoom || 22, B.fit * 6), rot: B.cam.rot };
    B.sel = i; B.animating = null; B.touched = true;
    if (instant) { Object.assign(B.cam, to); B.dirty = true; } else animateTo(to, 700);
    return true;
  }

  /* rendu hors écran à une taille donnée (export PNG) */
  function renderTo(W, H) {
    const keep = { W: B.W, H: B.H, cw: canvas.width, ch: canvas.height, zoom: B.cam.zoom, dpr: B.dpr };
    const scale = W / B.W;
    canvas.width = W; canvas.height = H; ov.width = W; ov.height = H;
    B.W = W; B.H = H; B.dpr = B.dpr * scale; B.cam.zoom *= scale;
    const out = document.createElement('canvas'); out.width = W; out.height = H;
    const o2 = out.getContext('2d');
    render(performance.now(), true);
    o2.drawImage(canvas, 0, 0);
    const lab = document.createElement('canvas'); lab.width = W; lab.height = H;
    labels(lab.getContext('2d'), W, H, B.cam, performance.now());
    o2.drawImage(lab, 0, 0);
    B.W = keep.W; B.H = keep.H; B.dpr = keep.dpr; B.cam.zoom = keep.zoom; canvas.width = keep.cw; canvas.height = keep.ch; ov.width = keep.cw; ov.height = keep.ch;
    B.dirty = true;
    return out;
  }
  function exportPNG(width) {
    const w = width || 3840, h = Math.round(w * B.H / B.W);
    const c = renderTo(w, h);
    return new Promise(res => c.toBlob(res, 'image/png'));
  }

  /* mesure : trajet de caméra scripté, images mesurées par requestAnimationFrame */
  function bench(seconds) {
    return new Promise(res => {
      const t0 = performance.now(), dts = []; let last = 0;
      B.continuous = true; B.animating = null; home(false);
      const base = Object.assign({}, B.cam), near = Math.min(B.fit * 40, 40);
      const h = B.home;
      function tick(now) {
        if (last) dts.push(now - last); last = now;
        const t = (now - t0) / 1000, k = t / seconds;
        // zoom avant puis arrière avec un balayage latéral : toute la plage de niveaux de détail
        const e = 0.5 - 0.5 * Math.cos(k * 2 * Math.PI);
        B.cam.zoom = base.zoom * Math.pow(near / base.zoom, e);
        B.cam.cx = h.cx + Math.sin(k * 6.28) * h.rmax * 0.25 * (1 - e * 0.7); B.cam.cy = h.cy + Math.cos(k * 4.1) * h.rmax * 0.2 * (1 - e * 0.7);
        B.dirty = true;
        if (t < seconds) requestAnimationFrame(tick); else {
          B.continuous = false; home(false);
          dts.shift(); const s = dts.slice().sort((a, b) => a - b), avg = dts.reduce((a, b) => a + b, 0) / Math.max(1, dts.length);
          res({ frames: dts.length, avg_fps: 1000 / avg, avg_ms: avg, p50_ms: s[Math.floor(s.length * 0.5)], p95_ms: s[Math.floor(s.length * 0.95)], p99_ms: s[Math.floor(s.length * 0.99)], max_ms: s[s.length - 1],
            nodes: B.d.n, edges: B.d.e, first_frame_ms: B.first, load_ms: B.loadMs });
        }
      }
      requestAnimationFrame(tick);
    });
  }

  return {
    load, resize, home, light, focusId, exportPNG, bench, stats,
    get data() { return B.d; }, get firstFrameMs() { return B.first; }, get loadMs() { return B.loadMs; },
    select(i) { B.sel = i; B.dirty = true; }, indexOfId, info,
    setRotate(on, speed) { B.rotate = !!on; B.rotSpeed = speed; B.dirty = true; },
    setShowFps(on) { B.showFps = !!on; B.dirty = true; }, get showFps() { return B.showFps; },
    screenOf(i) { const d = B.d; const [x, y] = worldToScreen(d.x[i], d.y[i], B.cam, B.W, B.H); return [x / B.dpr, y / B.dpr]; },
    camera() { return Object.assign({}, B.cam); }, activeCount() { return B.act.length; },
    markStart() { B.t0 = performance.now(); B.first = null; B.dirty = true; },
    refresh() { resize(); if (B.d) { if (B.touched) B.fit = Math.min(B.W, B.H) / (2 * B.home.rmax) * 0.95; else home(false); } B.dirty = true; },
    destroy() { cancelAnimationFrame(raf); },
  };
}

const T = {
  fr: { sym: 'symboles', links: 'appels résolus', files: 'fichiers', layout: 'mise en page calculée en', cache: 'depuis le cache', fresh: 'recalculée', hidden: 'imports et titres de docs non dessinés', fit: 'Cadrer', png: 'PNG', capture: 'Capture', fps: 'ips', total: 'au total' },
  en: { sym: 'symbols', links: 'resolved calls', files: 'files', layout: 'layout computed in', cache: 'from cache', fresh: 'fresh', hidden: 'imports and doc headings not drawn', fit: 'Fit', png: 'PNG', capture: 'Capture', fps: 'fps', total: 'in total' } };
function hudText(d, lang, locale) {
  const t = T[lang] || T.en, f = n => n.toLocaleString(locale || undefined);
  const ms = d.layoutMs + d.extractMs;
  let s = f(d.n) + ' ' + t.sym + ' · ' + f(d.e) + ' ' + t.links + ' · ' + f(d.nf) + ' ' + t.files + ' · ' + t.layout + ' ' + (ms < 10 ? ms.toFixed(1) : f(Math.round(ms))) + ' ms (' + (d.cached ? t.cache : t.fresh) + ')';
  if (d.hidden > 0) s += ' · ' + f(d.hidden) + ' ' + t.hidden;
  return s;
}

/* page autonome (export HTML) : le blob binaire est embarqué en base64, tout fonctionne hors ligne */
function standalone(b64, meta) {
  meta = meta || {};
  const lang = meta.lang === 'fr' ? 'fr' : 'en', t = T[lang];
  document.body.innerHTML = '<div class="cb-stage"><canvas id="cb-gl"></canvas><canvas id="cb-ov"></canvas></div><div class="cb-hud" id="cb-hud"></div><div class="cb-title">' + (meta.title || '') + '</div><div class="cb-info" id="cb-info" hidden></div>' +
    '<div class="cb-tools"><button id="cb-fit">' + t.fit + '</button><button id="cb-png">' + t.png + '</button><button id="cb-cap">' + t.capture + '</button><button id="cb-fps">' + t.fps + '</button></div>';
  const bin = atob(b64), buf = new ArrayBuffer(bin.length), u8 = new Uint8Array(buf);
  for (let i = 0; i < bin.length; i++) u8[i] = bin.charCodeAt(i);
  const info = document.getElementById('cb-info');
  const show = i => { if (!i) { info.hidden = true; return; } info.hidden = false; info.textContent = i.name + '  ·  ' + i.kind + '  ·  ' + i.path + '  ·  ' + i.degree + ' ' + (lang === 'fr' ? 'liens' : 'links'); };
  const br = create({ canvas: document.getElementById('cb-gl'), overlay: document.getElementById('cb-ov'), onHover: show, onSelect: show, locale: meta.locale });
  const d = br.load(buf);
  document.getElementById('cb-hud').textContent = hudText(d, lang, meta.locale) + (meta.generated ? ' · ' + meta.generated : '');
  document.getElementById('cb-fit').onclick = () => br.home(true);
  document.getElementById('cb-fps').onclick = () => br.setShowFps(!br.showFps);
  document.getElementById('cb-png').onclick = async () => { const b = await br.exportPNG(3840); const a = document.createElement('a'); a.href = URL.createObjectURL(b); a.download = 'cortex-brain.png'; a.click(); };
  const cap = on => { document.body.classList.toggle('cb-capture', on); br.setRotate(on, 0.05); if (on && document.documentElement.requestFullscreen) document.documentElement.requestFullscreen().catch(() => {}); if (!on && document.fullscreenElement) document.exitFullscreen(); br.refresh(); };
  document.getElementById('cb-cap').onclick = () => cap(!document.body.classList.contains('cb-capture'));
  document.addEventListener('keydown', e => { if (e.key === 'Escape' && document.body.classList.contains('cb-capture')) cap(false); });
  return br;
}

window.CortexBrain = { create, parse, hudText, standalone };
})();
