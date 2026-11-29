// Builds cogs-rs/crates/cogs-app/worlds/minimal-dub-house.json — the start world: "Minimal Dub House", 123 bpm in A dorian.
// node cogs-rs/crates/cogs-app/worlds/make-minimal-dub-house.js
//
// A small machine that sounds finished on the first tap: a 24t motor (one bar a turn) drives four 48t discs (two bars a
// turn) in a cross, one role each. Built from scratch: every voice is designed here.
// - South: the beat, read straight down the middle. A tight low kick under a beater click, and a clap with a snare snap
//   inside it, on two and four.
// - North: the donk bass, an additive wave whose 5th harmonic is nearly as loud as its fundamental, bouncing on the
//   offbeats with octave jumps and swung pickups: A for a bar, then D.
// - West: dub chord stabs, A9sus then D9, in a dotted-eighth ping-pong delay area; an LFO disc opens and closes
//   their filter over sixteen bars.
// - East: the groove. A laid-back offbeat open hat, a swung 16th shaker, a rim, and a conga thrown into a dotted-quarter
//   delay area.
// The groove swings 59% on the sixteenths, with the offbeat hats and percussion a further 8.5 ms late.
// Kick, clap and bass sound in the middle of the stage (centre of the stereo picture); chords sit left, hats right.
// Space comes from the two delays; the room reverb is nearly dry.

const fs = require('fs'), path = require('path');
const TAU = Math.PI * 2, TOOTH = 12;
const R = n => n * TOOTH / TAU;
const wrap = a => ((a % TAU) + TAU) % TAU;
const BPM = 123, BAR = 1 / 16; // a sixteenth, in bars
// Swing lives in the pin angles (a disc's steps only guide editing; S has no swing setting). Times here are in sixteenths.
const SWING = 0.18;      // every second sixteenth is this much of a sixteenth late: 59% swing, 22 ms at 123 bpm
const LATE = 0.07;       // offbeat eighths of the hats and percussion laid back a further 8.5 ms
const BASS_LATE = 0.03;  // the bass's offbeats only a touch, 3.7 ms, so it stays tight to the kick
const CLAP_LATE = 0.035; // the clap 4 ms behind the beat
const START = 1 / 256;   // every pin a hair after its step, so the downbeat at t = 0 sounds on the first tap
const sw = (s, late = 0) => START + ((s % 2 ? s + SWING : s) + late) * BAR;

const W = {
  S: {
    bpm: BPM, beats: 4, seed: 11, meshTol: 4, coaxTol: 6, snapTol: 16,
    vRef: 500, velCurve: 0.72, master: 1.1, lookahead: 0.2, maxStep: 0.05,
    zoom: 1, windows: 0, ids: 0, ratios: 1, grid: 0, gridBase: 32, gridSet: 0
  },
  // a small, nearly dry room: the delays give the space
  SPACE: {
    dry: 1, mode: 0, color: 1, wet: 0.05, predelay: 10, decay: 0.9, size: 0.35,
    attack: 0.1, early: 0.6, late: 0.6, modRate: 0.4, modDepth: 0.3,
    highCut: 7000, lowCut: 420, bassMult: 0.5, bassXover: 300,
    highShelf: -6, highFreq: 4000, earlyLate: 0.5, width: 1.1,
    shimmer: 0, shimmerPitch: 12, freeze: 0
  },
  climax: {
    on: 1, drive: 1.6, sat: 26, classA: 1, excite: 1.2, air: 1.0, airFreq: 11000,
    low: 1.0, lowFreq: 60, high: 0, highFreq: 3000, mix: 1, out: 2
  },
  view: { x: 0, y: 0 },
  cogs: [], arms: [], pads: [], readers: [], belts: [], cams: [], pits: [], probes: [], fields: [], lfos: []
};

let nid = 1;
const id = () => nid++;

/* ---------------- gearing ---------------- */
const cogs = [];
function cog(o) {
  const c = { id: id(), x: 0, y: 0, n: 24, motor: null, layer: 0, th: 0, track: null, k: 0, ...o };
  cogs.push(c);
  return c;
}
// b meshed onto a at world angle ang, its teeth phased into a's
function meshAt(a, b, ang) {
  const d = R(a.n) + R(b.n);
  b.x = a.x + Math.cos(ang) * d;
  b.y = a.y + Math.sin(ang) * d;
  const tooth = (ang - a.th) * a.n / TAU;
  b.th = wrap(ang + Math.PI - (0.5 - tooth) * TAU / b.n);
  b.k = -a.k * a.n / b.n;
}

const M = cog({ n: 24, motor: { rpm: BPM / 4, revs: 1 }, k: 1 });   // 1 bar a turn
const BASS = cog({ n: 48 }); meshAt(M, BASS, -Math.PI / 2);          // 2 bars a turn, north
const GROOVE = cog({ n: 48 }); meshAt(M, GROOVE, 0);                 // 2 bars a turn, east
const BEAT = cog({ n: 48 }); meshAt(M, BEAT, Math.PI / 2);           // 2 bars a turn, south
const CHORDS = cog({ n: 48 }); meshAt(M, CHORDS, Math.PI);           // 2 bars a turn, west

/* ---------------- discs, pins and readers ---------------- */
const SC = { minor: [0, 2, 3, 5, 7, 8, 10], dorian: [0, 2, 3, 5, 7, 9, 10], minpent: [0, 3, 5, 7, 10] };
const nRings = t => SC[t.scale].length * t.range;
const ringFrac = (t, i) => nRings(t) > 1 ? 0.25 + 0.65 * i / (nRings(t) - 1) : 0.6;
function disc(c, root, octave, range, scale) {
  c.track = { root, octave, range, scale, div: Math.round(16 / Math.abs(c.k)), dots: [] };
}
// a pin on disc c that reaches world angle phi at bar time t (in bars)
const pin = (c, phi, ring, t, len = 1, v = 1, p = 1) =>
  c.track.dots.push({ ring, a: +wrap(phi - c.th - TAU * c.k * t).toFixed(5), p, v, len });

function reader(c, phi, f0, f1, voice, extra = {}) {
  const r = R(c.n), ux = Math.cos(phi), uy = Math.sin(phi);
  const rd = {
    id: id(), on: c.id,
    x1: +(c.x + ux * f0 * r).toFixed(4), y1: +(c.y + uy * f0 * r).toFixed(4),
    x2: +(c.x + ux * f1 * r).toFixed(4), y2: +(c.y + uy * f1 * r).toFixed(4),
    voice, tines: 0, combBase: 60, combScale: 'major', ...extra
  };
  W.readers.push(rd);
  return rd;
}
const half = t => 0.65 / Math.max(1, nRings(t) - 1) / 2;
const laneReader = (c, phi, ring, voice) => {
  const f = ringFrac(c.track, ring), h = half(c.track) * 0.9;
  return reader(c, phi, f - h, f + h, voice);
};
const fullReader = (c, phi, voice) => {
  const t = c.track, h = half(t);
  return reader(c, phi, ringFrac(t, 0) - h, ringFrac(t, nRings(t) - 1) + h, voice);
};
// where a pin on ring `ring` of disc c sounds, read on the radial at phi
const hitAt = (c, phi, ring) => {
  const r = R(c.n) * ringFrac(c.track, ring);
  return [c.x + Math.cos(phi) * r, c.y + Math.sin(phi) * r];
};

/* ---------------- voices ---------------- */
const KNOBS = {
  kick: ['tune', 'sweep', 'pdecay', 'decay'], clap: ['cutoff', 'spread', 'decay'], hat: ['cutoff', 'decay'],
  rim: ['tune', 'decay'], wood: ['tune', 'decay'], tom: ['tune', 'sweep', 'pdecay', 'tone', 'decay'],
  snare: ['tune', 'tone', 'cutoff', 'decay']
};
// a drum with every knob of its kind set here: none is left to the kind's default
const drum = (kind, level, velSense, knobs) => {
  for (const k of KNOBS[kind]) if (typeof knobs[k] !== 'number') throw new Error(`${kind}: set ${k}`);
  return { level, velSense, ...Object.fromEntries(KNOBS[kind].map(k => [k, knobs[k]])), kind };
};
const osc = o => ({ on: true, table: 'basic', filter: 'lp24', warpMode: 'bend', warp2Mode: 'off', ...o });
function wave(name, p) {
  return {
    kind: 'wave', name, note: 60, octave: 0, semi: 0, level: 0.7, velSense: 0.3,
    osc: [0, 1, 2].map(i => p.osc[i] ? osc(p.osc[i]) : { on: false }),
    sub: p.sub || { level: 0, oct: -1 },
    noise: p.noise || { level: 0, color: 0.5 },
    tune: p.tune || {},
    env: p.env || [],
    lfo: p.lfo || [],
    macro: p.macro || [0, 0, 0, 0, 0, 0, 0, 0],
    macroNames: p.macroNames || [],
    mods: p.mods || [],
    voicing: p.voicing || { mode: 'poly', always: true },
    fx: p.fx || {},
    vol: p.vol ?? 0.8,
    glide: p.glide || 0,
    gate: p.gate ?? 0.3,
    ...(p.top || {})
  };
}

// Donk bass: one additive wave holding only odd partials, 1 : 0.22 : 0.9 : 0.12 for harmonics 1, 3, 5, 7. The 5th
// harmonic (two octaves and a major third up, 275 Hz on A1) is nearly as loud as the fundamental, which gives the hollow,
// woody "donk" and lets a phone speaker play a bass it cannot reach. A second oscillator is that 5th partial alone with a
// 45 ms decay: the knock on each note. A 30 ms envelope bends both down by 70 cents into the note. Mono, with a short
// glide, so the octave jumps slide.
const donk = wave('donk', {
  osc: [
    { table: 'harmonics', harm: [1, 0, 0.22, 0, 0.9, 0, 0.12], pos: 0, level: 0.85, filter: 'off',
      a: 0.001, d: 0.16, s: 0.22, r: 0.05 },
    { table: 'harmonics', harm: [0, 0, 0, 0, 1], pos: 0, level: 0.42, filter: 'off', a: 0.001, d: 0.045, s: 0, r: 0.03 }
  ],
  env: [{}, { a: 0, d: 0.03, s: 0, r: 0.02 }],
  macro: [0.5, 0, 0, 0, 0, 0, 0, 0],
  macroNames: ['knock'],
  mods: [
    { src: 'env2', dst: 'osc1.fine', amt: 0.35, bi: false, off: false },
    { src: 'env2', dst: 'osc2.fine', amt: 0.35, bi: false, off: false },
    { src: 'm1', dst: 'osc2.level', amt: 0.3, bi: false, off: false },
    { src: 'm1', dst: 'osc1.d', amt: 0.06, bi: false, off: false }
  ],
  voicing: { mode: 'mono', always: false },
  glide: 0.03, gate: 0.11,
  top: { level: 0.95, velSense: 0.35 }
});

// Dub stab: a wide saw-square blend through a resonant low-pass that blips open and shuts on each chord, with a quiet
// octave of sine on top for shine. m1 (turned by the LFO disc) opens the filter and lengthens the stab a little.
const chord = wave('dub stab', {
  osc: [
    { pos: 0.74, uni: 3, detune: 0.14, spread: 0.85, level: 0.62, filter: 'lp24', cut: 700, res: 0.38, drive: 0.1, key: 0.3,
      famt: 0.36, fd: 0.2, fs: 0, a: 0.002, d: 0.28, s: 0, r: 0.24 },
    { pos: 0, oct: 1, level: 0.12, filter: 'off', a: 0.002, d: 0.22, s: 0, r: 0.2 }
  ],
  noise: { level: 0.012, color: 0.3 },
  macro: [0.4, 0, 0, 0, 0, 0, 0, 0],
  macroNames: ['filter'],
  mods: [
    { src: 'm1', dst: 'osc1.cut', amt: 0.3, bi: false, off: false },
    { src: 'm1', dst: 'osc1.d', amt: 0.12, bi: false, off: false }
  ],
  fx: { chorus: { on: true, rate: 0.3, depth: 0.4, mix: 0.22 } },
  gate: 0.12,
  top: { level: 0.6, velSense: 0.25 }
});

/* ---------------- the beat: south ---------------- */
// Every drum is built here, knob by knob, none at its kind's defaults, and the kick and clap are each two layers on
// their own rings: a tight low kick body under a 3.1 kHz beater click, and a clap with a short snare snap inside it.
disc(BEAT, 9, 2, 1, 'minpent'); // 5 rings: click 0, kick 1, clap 3, snap 4
const PS = Math.PI / 2; // straight down the middle
const CLICK = 0, KICK = 1, CLAP = 3, SNAP = 4;
laneReader(BEAT, PS, CLICK, drum('wood', 0.13, 0.1, { tune: 3100, decay: 0.012 }));
laneReader(BEAT, PS, KICK, drum('kick', 0.5, 0.15, { tune: 48, sweep: 4.6, pdecay: 0.026, decay: 0.36 }));
laneReader(BEAT, PS, CLAP, drum('clap', 1.9, 0.2, { cutoff: 1750, spread: 0.0085, decay: 0.28 }));
laneReader(BEAT, PS, SNAP, drum('snare', 0.26, 0.2, { tune: 240, tone: 0.15, cutoff: 2900, decay: 0.085 }));
for (const s of [0, 4, 8, 12, 16, 20, 24, 28]) { pin(BEAT, PS, KICK, sw(s), 1, 1); pin(BEAT, PS, CLICK, sw(s), 1, 1); }
// the clap sits a few ms behind the beat
for (const [s, v] of [[4, 0.9], [12, 0.86], [20, 0.9], [28, 0.88]]) {
  pin(BEAT, PS, CLAP, sw(s, CLAP_LATE), 1, v); pin(BEAT, PS, SNAP, sw(s, CLAP_LATE), 1, v);
}

/* ---------------- the groove: east ---------------- */
disc(GROOVE, 9, 4, 1, 'minpent'); // 5 rings: open hat 1, shaker 2, rim 3, conga 4
const PE = Math.PI / 2; // read on its south radial
const HAT = 1, SHAKER = 2, RIM = 3, CONGA = 4;
laneReader(GROOVE, PE, HAT, drum('hat', 0.22, 0.3, { cutoff: 8400, decay: 0.14 }));
laneReader(GROOVE, PE, SHAKER, drum('hat', 0.33, 0.55, { cutoff: 11800, decay: 0.024 }));
laneReader(GROOVE, PE, RIM, drum('rim', 0.32, 0.3, { tune: 1480, decay: 0.036 }));
laneReader(GROOVE, PE, CONGA, drum('tom', 0.19, 0.2, { tune: 300, sweep: 1.3, pdecay: 0.018, tone: 0.1, decay: 0.15 }));
// the offbeat eighths are laid back on top of the sixteenth swing
const groove = (ring, steps, v = 1, p = 1) => steps.forEach((s, i) =>
  pin(GROOVE, PE, ring, sw(s, s % 4 === 2 ? LATE : 0), 1, Array.isArray(v) ? v[i] : v, Array.isArray(p) ? p[i] : p));
groove(HAT, [2, 6, 10, 14, 18, 22, 26, 30], [0.8, 0.72, 0.82, 0.74, 0.8, 0.72, 0.84, 0.78]);
groove(SHAKER,
  [1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31],
  [0.5, 0.8, 0.46, 0.76, 0.5, 0.8, 0.46, 0.84, 0.5, 0.8, 0.46, 0.76, 0.5, 0.8, 0.5, 0.86],
  [0.85, 1, 0.85, 1, 0.85, 1, 0.85, 1, 0.85, 1, 0.85, 1, 0.85, 1, 0.85, 1]);
groove(RIM, [7, 13, 23, 26, 29], [0.8, 0.55, 0.8, 0.6, 0.5], [1, 0.6, 1, 0.7, 0.5]);
groove(CONGA, [14, 30], [0.85, 0.8]);

/* ---------------- donk bass: north ---------------- */
// A1 minor pentatonic, two octaves: 0=A1 1=C2 2=D2 3=E2 4=G2 5=A2 6=C3 7=D3 8=E3 9=G3
disc(BASS, 9, 1, 2, 'minpent');
const PN = -Math.PI / 2;
fullReader(BASS, PN, donk);
const A1 = 0, C2 = 1, D2 = 2, G2 = 4, A2 = 5, C3 = 6, D3 = 7;
// Off the kick all the way: the root on each offbeat, an octave jump on the swung sixteenth after it, and pickups on the
// late sixteenths that lean into the next beat. Bar 1 is A, bar 2 is D. Two ghost notes sound on some turns only.
// The pickups are chosen by their 5th harmonic: G2 rings a B, C3 an E, D3 an F#, each a note of the chords; E2 (whose
// 5th harmonic is a G#, against their G and A) is left out.
for (const [s, ring, v, p = 1] of [
  [2, A1, 0.95], [3, A2, 0.72], [6, A1, 0.9], [9, G2, 0.7], [10, A1, 0.92], [11, A2, 0.7], [13, C3, 0.66], [14, G2, 0.86],
  [15, C2, 0.5, 0.45],
  [18, D2, 0.95], [19, D3, 0.72], [22, D2, 0.9], [25, C3, 0.7], [26, D2, 0.92], [27, D3, 0.68], [29, C3, 0.64], [30, G2, 0.84],
  [31, D2, 0.5, 0.4]
]) pin(BASS, PN, ring, sw(s, s % 4 === 2 ? BASS_LATE : 0), 1, v, p);

/* ---------------- dub chords: west ---------------- */
// A3 dorian, two octaves: 0=A3 1=B3 2=C4 3=D4 4=E4 5=F#4 6=G4 7=A4 8=B4 9=C5 ...
disc(CHORDS, 9, 3, 2, 'dorian');
const PW = -Math.PI / 2; // read on its north radial
const CHORD_R = fullReader(CHORDS, PW, chord);
// No C over the A: the donk's 5th harmonic on A1 is a C#4, so the A chord leaves its third to the bass
const A9sus = [4, 6, 8, 10]; // E4 G4 B4 D5 over the A bass
const D9 = [4, 5, 7, 9];     // E4 F#4 A4 C5 over the D bass, its F# the 5th harmonic of D2; each voice steps down
// two ghost stabs, the top two notes of the coming chord a sixteenth early, each note sounding on some turns only
for (const [s, ch, v, p] of [
  [3, A9sus, 0.9, 1], [10, A9sus, 0.72, 1], [15, D9.slice(2), 0.5, 0.4],
  [19, D9, 0.9, 1], [26, D9, 0.72, 1], [31, A9sus.slice(2), 0.5, 0.45]
]) for (const ring of ch) pin(CHORDS, PW, ring, sw(s), 1, v, p);

/* ---------------- an LFO disc on the chords' filter: south-west ---------------- */
const SIXTEEN_BARS = 16 * 4 * 60 / BPM; // seconds
W.lfos.push({
  id: id(), x: -150, y: 150, r: 42, shape: 'sine', sync: 'free', rate: +(1 / SIXTEEN_BARS).toFixed(6), phase: 0.0,
  lo: 0.12, hi: 0.78, more: [{ to: 'reader:' + CHORD_R.id, macro: 1 }]
});

/* ---------------- FX areas: two dub delays, no reverb ---------------- */
const field = o => ({
  id: id(), x: 0, y: 0, r: 100, mode: 'delay', diffuse: 0.05, level: 0.8, insert: 0,
  sync: '1/8.', time: 0.375, fb: 0.45, tone: 0.5, ping: 1,
  size: 0.6, decay: 2.5, predelay: 10, verbMode: 0, verbColor: 2,
  kind: 'tube', drive: 0.5, ...o
});
{
  // the chord delay: centred on the chord reader, wide enough for every ring of it
  const [x0, y0] = hitAt(CHORDS, PW, 0), [x1, y1] = hitAt(CHORDS, PW, nRings(CHORDS.track) - 1);
  W.fields.push(field({ x: +((x0 + x1) / 2).toFixed(2), y: +((y0 + y1) / 2).toFixed(2), r: 56, sync: '1/8.', fb: 0.55, tone: 0.3, level: 0.85 }));
  // the conga's throw: just past the outer ring, so only the conga is in it
  const [tx, ty] = hitAt(GROOVE, PE, CONGA);
  W.fields.push(field({ x: +tx.toFixed(2), y: +(ty + 17).toFixed(2), r: 30, sync: '1/4.', fb: 0.42, tone: 0.38, level: 0.6 }));
}

/* ---------------- write ---------------- */
const round = x => +x.toFixed(6);
W.cogs = cogs.map(c => ({ id: c.id, x: round(c.x), y: round(c.y), n: c.n, motor: c.motor, layer: c.layer, th: round(c.th), track: c.track }));
const list = (k, a) => a.length ? `"${k}":[\n${a.map(x => '  ' + JSON.stringify(x)).join(',\n')}\n]` : `"${k}":[]`;
const json = '{' + [
  `"S":${JSON.stringify(W.S)}`,
  `"SPACE":${JSON.stringify(W.SPACE)}`,
  `"climax":${JSON.stringify(W.climax)}`,
  `"view":${JSON.stringify(W.view)}`,
  ...['cogs', 'arms', 'pads', 'readers', 'belts', 'cams', 'pits', 'probes', 'fields', 'lfos'].map(k => list(k, W[k]))
].join(',\n') + '}\n';

const out = process.env.OUT || path.join(__dirname, 'minimal-dub-house.json');
fs.writeFileSync(out, json);

// where things sound: the app's fit (stage bounds(): cogs, pads, readers, fields at 0.7 of their radius; LFO discs
// are not in it) and each reader's place in the stereo picture on a 390 px wide phone
if (process.env.REPORT) {
  let x0 = Infinity, x1 = -Infinity, y0 = Infinity, y1 = -Infinity;
  const add = (x, y, r) => { x0 = Math.min(x0, x - r); x1 = Math.max(x1, x + r); y0 = Math.min(y0, y - r); y1 = Math.max(y1, y + r); };
  for (const c of cogs) add(c.x, c.y, R(c.n) + 4);
  for (const r of W.readers) { add(r.x1, r.y1, 4); add(r.x2, r.y2, 4); }
  for (const f of W.fields) add(f.x, f.y, f.r * 0.7);
  const cx = (x0 + x1) / 2, cy = (y0 + y1) / 2, bw = x1 - x0, bh = y1 - y0;
  const cw = 390, top = 0, bot = 590, zoom = Math.min((cw - 24) / bw, (bot - top - 24) / bh);
  console.log('bounds', x0.toFixed(1), x1.toFixed(1), y0.toFixed(1), y1.toFixed(1), 'centre', cx.toFixed(1), cy.toFixed(1), 'zoom', zoom.toFixed(3));
  for (const l of W.lfos) console.log('lfo', l.id, 'inside bounds', l.x - l.r >= x0 && l.x + l.r <= x1 && l.y - l.r >= y0 && l.y + l.r <= y1);
  for (const r of W.readers) console.log('reader', r.id, r.voice.kind, r.voice.name || '', 'pan', (((r.x1 + r.x2) / 2 - cx) * zoom / (cw * 0.6)).toFixed(2));
  console.log('LISTEN', JSON.stringify({ vx: +cx.toFixed(1), vy: +(cy - ((top + bot) / 2 - 844 / 2) / zoom).toFixed(1), zoom: +zoom.toFixed(4), w: cw, h: 844, e: 0 }));
}
console.log('wrote', out, json.length, 'bytes');
