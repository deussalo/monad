// Builds cogs/src/default-world.json — the single showcase world: "Deep Dub House", 118 bpm in G minor.
// node cogs/worlds/make-dubhouse.js && node cogs/build.js
//
// Shows off what Cogs can do as one cohesive, hypnotic, warm late-night Berlin/Detroit dub house machine:
// - Central meshed cross on the universal ratio ladder: 24t motor (1 bar) driving three 48t (2-bar) discs
//   (drums below, deep analog dub bass right, smoky G-minor dub chord stabs left) + wood-block arm above.
// - West wing: meshed 96t (4-bar) Horizon wheel carrying a sculpted 4-bar Cam (sweeping dub chord & pad filters),
//   a velvety 4-bar atmospheric Horizon Pad, and a Cog Probe breathing hi-hat brightness over 4 bars.
// - East wing: Belt-driven 32t (4/3-bar polyrhythmic) Dub Harp satellite with a Modal Comb Reader and a flexing
//   arm strumming 3 tuned Gm harp strings (G4, Bb4, D5) into a dotted-eighth dub delay field.
// - South-East: Generative Dub Sphere (Ball Pit) gently stirred by a meshed 32t satellite arm, housing 5 Gm9
//   modal-bowl droplets in a chorus-space reverb field, with a Ball Probe morphing the Horizon Pad's wavetable.
// - South-West: Twin tempo-synced LFO Discs (4-bar sine + dotted-half smooth random) visibly turning synth macros
//   on the dub chords, dub bass, and horizon pad.
// - Spatial FX Fields: layered dotted-eighth & dotted-quarter tape delays, cavernous dub reverb, chorus-space
//   mist, and a subtle warm Class-A tube saturation halo around the dub bass.

const fs = require('fs'), path = require('path');
const TAU = Math.PI * 2, TOOTH = 12;
const R = n => n * TOOTH / TAU;
const wrap = a => ((a % TAU) + TAU) % TAU;
const BPM = 118, BAR = 1 / 16; // a sixteenth of a bar

const W = {
  S: {
    bpm: BPM, beats: 4, seed: 7, meshTol: 4, coaxTol: 6, snapTol: 16,
    vRef: 500, velCurve: 0.72, master: 0.72, lookahead: 0.2, maxStep: 0.05,
    zoom: 1, windows: 0, ids: 0, ratios: 1, grid: 0, gridBase: 32, gridSet: 0
  },
  // dark, wide dub room: low end kept clean (lowCut 240 Hz) so kick and sub stay tight
  SPACE: {
    dry: 1, mode: 0, color: 1, wet: 0.20, predelay: 26, decay: 2.8, size: 0.64,
    attack: 0.16, early: 0.62, late: 0.72, modRate: 0.28, modDepth: 0.34,
    highCut: 8600, lowCut: 240, bassMult: 0.68, bassXover: 200,
    highShelf: -6.5, highFreq: 3800, earlyLate: 0.66, width: 1.32,
    shimmer: 0, shimmerPitch: 12, freeze: 0
  },
  // warm analog console line amp: gentle Class-A saturation, round sub weight, silky top air
  climax: {
    on: 1, drive: 2.2, sat: 32, classA: 1, excite: 1.8, air: 1.4, airFreq: 10500,
    low: 1.2, lowFreq: 65, high: 0, highFreq: 3000, mix: 1, out: 0
  },
  view: { x: 20, y: -30 },
  cogs: [], arms: [], pads: [], readers: [], belts: [], strings: [],
  cams: [], pits: [], probes: [], fields: [], lfos: []
};

let nid = 1;
const id = () => nid++;
const from = n => { nid = n; };

/* ---------------- gearing ---------------- */
const cogs = [];
function cog(o) {
  const c = { id: id(), x: 0, y: 0, n: 24, motor: null, layer: 0, th: 0, track: null, k: 0, ...o };
  cogs.push(c);
  return c;
}
// b meshed onto a at world angle ang, teeth phased cleanly into a's
function meshAt(a, b, ang) {
  const d = R(a.n) + R(b.n);
  b.x = a.x + Math.cos(ang) * d;
  b.y = a.y + Math.sin(ang) * d;
  const tooth = (ang - a.th) * a.n / TAU;
  b.th = wrap(ang + Math.PI - (0.5 - tooth) * TAU / b.n);
  b.k = -a.k * a.n / b.n;
}
// b belt-driven from a at arbitrary (x, y)
function beltFrom(a, b, cross = false) {
  b.k = (cross ? -1 : 1) * a.k * a.n / b.n;
  W.belts.push({ id: id(), a: a.id, b: b.id, cross });
}

// Central cross (keeps core IDs 1, 2, 8, 10 for full test compatibility)
from(1);  const M = cog({ n: 24, motor: { rpm: BPM / 4, revs: 1 }, k: 1 }); // 1 bar/turn
from(2);  const DRUMS = cog({ n: 48 }); meshAt(M, DRUMS, Math.PI / 2);      // 2 bars/turn, south
from(8);  const BASS = cog({ n: 48 }); meshAt(M, BASS, 0);                  // 2 bars/turn, east
from(10); const CHORDS = cog({ n: 48 }); meshAt(M, CHORDS, Math.PI);        // 2 bars/turn, west

// West wing: majestic 96t (4-bar) Horizon wheel meshed up-left off CHORDS
from(20); const HORIZON = cog({ n: 96 }); meshAt(CHORDS, HORIZON, -1.92);   // 4 bars/turn, NW

// East wing: belt-driven 32t (4/3-bar polyrhythmic) Dub Harp satellite up-right from BASS
from(30); const HARP = cog({ n: 32, x: 228, y: -206, th: 0.25 });
from(35); beltFrom(BASS, HARP, false); // k = -0.75 -> 3 turns every 4 bars!

// South-East wing: gentle 32t stirrer wheel meshed down-right off BASS, nudging the Ball Pit
from(41); const STIRRER = cog({ n: 32 }); meshAt(BASS, STIRRER, 0.80);      // k = +0.75

/* ---------------- discs, pins and readers ---------------- */
const SC = {
  minor: [0, 2, 3, 5, 7, 8, 10],
  dorian: [0, 2, 3, 5, 7, 9, 10],
  minpent: [0, 3, 5, 7, 10]
};
const nRings = t => SC[t.scale].length * t.range;
const ringFrac = (t, i) => nRings(t) > 1 ? 0.25 + 0.65 * i / (nRings(t) - 1) : 0.6;
function disc(c, root, octave, range, scale, divOverride) {
  c.track = { root, octave, range, scale, div: divOverride || Math.round(16 / Math.abs(c.k)), dots: [] };
}
// pin on disc c that reaches world angle phi at bar time t (in bars)
const pin = (c, phi, ring, t, len = 1, v = 1, p = 1) =>
  c.track.dots.push({ ring, a: +wrap(phi - c.th - TAU * c.k * t).toFixed(5), p, v, len });

function reader(c, phi, f0, f1, voice, extra = {}) {
  const r = R(c.n), ux = Math.cos(phi), uy = Math.sin(phi);
  const rd = {
    id: id(), on: c.id,
    x1: +(c.x + ux * f0 * r).toFixed(6), y1: +(c.y + uy * f0 * r).toFixed(6),
    x2: +(c.x + ux * f1 * r).toFixed(6), y2: +(c.y + uy * f1 * r).toFixed(6),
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
const fullReader = (c, phi, voice, extra) => {
  const t = c.track, h = half(t);
  return reader(c, phi, ringFrac(t, 0) - h, ringFrac(t, nRings(t) - 1) + h, voice, extra);
};

/* ---------------- voices ---------------- */
const KNOBS = {
  kick: ['tune', 'sweep', 'pdecay', 'decay'],
  clap: ['cutoff', 'spread', 'decay'],
  hat: ['cutoff', 'decay'],
  rim: ['tune', 'decay'],
  wood: ['tune', 'decay'],
  tom: ['tune', 'sweep', 'pdecay', 'tone', 'decay']
};
const drum = (kind, level, velSense, knobs) => ({
  level, velSense,
  ...Object.fromEntries(KNOBS[kind].map(k => [k, knobs[k]])),
  kind
});
const modal = (level, velSense, knobs) => ({
  kind: 'synth', level, velSense,
  note: 60, octave: 0, semi: 0,
  body: 'bowl', partials: 6, bright: 0.45, even: 0.55, bend: 0.2,
  hard: 0.25, attack: 0.01, decay: 1.6, damp: 1.0,
  ...knobs
});
const osc = o => ({ on: true, table: 'basic', filter: 'lp24', warpMode: 'bend', warp2Mode: 'off', ...o });
function wave(name, p) {
  return {
    kind: 'wave', name, note: 60, octave: 0, semi: 0, level: 0.7, velSense: 0.6,
    osc: [0, 1, 2].map(i => p.osc[i] ? osc(p.osc[i]) : { on: false }),
    sub: p.sub || { level: 0, oct: -1 },
    noise: p.noise || { level: 0, color: 0.5 },
    tune: p.tune || {},
    env: p.env || [],
    lfo: p.lfo || [],
    macro: p.macro || [0.4, 0.3, 0.35, 0, 0, 0, 0, 0],
    macroNames: p.macroNames || [],
    mods: p.mods || [],
    voicing: p.voicing || { mode: 'poly', always: true },
    fx: p.fx || {},
    vol: p.vol ?? 0.8,
    glide: p.glide || 0,
    gate: p.gate ?? 0.35,
    ...(p.top || {})
  };
}

// 1) Deep Analog Dub Bass (G1 = 49 Hz): pure round sub core + warm harmonic pluck, driven by LFO 1 on m1
const dubBass = wave('deep dub bass', {
  osc: [
    { pos: 0.06, level: 0.96, filter: 'lp24', cut: 280, res: 0.14, drive: 0.26, a: 0.005, d: 0.42, s: 0.58, r: 0.13 },
    { pos: 0.667, level: 0.24, filter: 'lp24', cut: 480, res: 0.22, famt: 0.38, fd: 0.14, fs: 0.04, a: 0.002, d: 0.18, s: 0, r: 0.09 }
  ],
  macro: [0.35, 0, 0, 0, 0, 0, 0, 0],
  macroNames: ['warmth'],
  mods: [
    { src: 'm1', dst: 'osc1.cut', amt: 0.22, bi: false, off: false },
    { src: 'm1', dst: 'osc2.cut', amt: 0.32, bi: false, off: false },
    { src: 'm1', dst: 'osc1.drive', amt: 0.20, bi: false, off: false }
  ],
  voicing: { mode: 'mono', always: true },
  glide: 0.032, gate: 0.30,
  top: { level: 1.06, velSense: 0.35 }
});

// 2) Signature Berlin Dub Chord Stab: organ/saw wavetables + subtle tape hiss + chorus/phaser + 3 live macros
//    m1 ("dub filter") <- 4-bar sculpted Cam 21
//    m2 ("wave drift") <- 4-bar sine LFO Disc 50
//    m3 ("decay bloom") <- dotted-half smooth-random LFO Disc 51
const dubChord = wave('dub chord', {
  osc: [
    { table: 'basic', pos: 0.56, uni: 4, detune: 0.15, spread: 0.68, warpMode: 'bend', warp: 0.08,
      level: 0.60, filter: 'lp24', cut: 360, res: 0.34, drive: 0.20,
      famt: 0.46, fd: 0.20, fs: 0.04, a: 0.003, d: 0.28, s: 0, r: 0.34 },
    { table: 'organ', pos: 0.32, semi: 12, uni: 2, detune: 0.10, spread: 0.80,
      level: 0.18, filter: 'lp24', cut: 620, res: 0.24,
      famt: 0.34, fd: 0.14, fs: 0, a: 0.002, d: 0.20, s: 0, r: 0.26 }
  ],
  noise: { level: 0.025, color: 0.32 },
  lfo: [{ shape: 'sine', rate: 0.08, retrig: false }],
  macro: [0.42, 0.35, 0.35, 0, 0, 0, 0, 0],
  macroNames: ['dub filter', 'wave drift', 'decay bloom'],
  mods: [
    { src: 'lfo1', dst: 'osc1.cut', amt: 0.10, bi: true, off: false },
    { src: 'm1', dst: 'osc1.cut', amt: 0.48, bi: false, off: false },
    { src: 'm1', dst: 'osc2.cut', amt: 0.42, bi: false, off: false },
    { src: 'm1', dst: 'osc1.res', amt: 0.22, bi: false, off: false },
    { src: 'm2', dst: 'osc1.pos', amt: 0.32, bi: false, off: false },
    { src: 'm2', dst: 'osc1.warp', amt: 0.30, bi: true, off: false },
    { src: 'm3', dst: 'osc1.d', amt: 0.28, bi: false, off: false },
    { src: 'm3', dst: 'osc1.fd', amt: 0.26, bi: false, off: false }
  ],
  fx: {
    chorus: { on: true, rate: 0.22, depth: 0.55, mix: 0.32 },
    phaser: { on: true, rate: 0.09, depth: 0.42, freq: 880, fb: 0.28, spread: 0.4, mix: 0.20 }
  },
  gate: 0.22,
  top: { level: 0.58, velSense: 0.45 }
});

// 3) Horizon Atmospheric Dub Pad (on 96t 4-bar wheel): velvety evolving submarine pad
//    m1 ("swell") <- 4-bar Cam 21
//    m2 ("sphere morph") <- Ball Probe 45 inside the Dub Sphere!
//    m3 ("phaser color") <- dotted-half LFO Disc 51
const horizonPad = wave('horizon pad', {
  osc: [
    { table: 'sweep', pos: 0.24, uni: 4, detune: 0.20, spread: 0.85,
      level: 0.48, filter: 'lp24', cut: 340, res: 0.18, drive: 0.12,
      a: 0.55, d: 1.8, s: 0.62, r: 1.9 },
    { table: 'vocal', pos: 0.35, oct: 1, uni: 2, detune: 0.14, spread: 0.90,
      level: 0.16, filter: 'bp', cut: 900, res: 0.26,
      a: 0.85, d: 1.6, s: 0.40, r: 1.8 }
  ],
  macro: [0.40, 0.45, 0.40, 0, 0, 0, 0, 0],
  macroNames: ['swell', 'sphere morph', 'phaser color'],
  mods: [
    { src: 'm1', dst: 'osc1.cut', amt: 0.34, bi: false, off: false },
    { src: 'm2', dst: 'osc1.pos', amt: 0.45, bi: false, off: false },
    { src: 'm2', dst: 'osc2.cut', amt: 0.38, bi: false, off: false },
    { src: 'm3', dst: 'phaser.freq', amt: 0.40, bi: false, off: false }
  ],
  fx: {
    chorus: { on: true, rate: 0.18, depth: 0.65, mix: 0.42 },
    phaser: { on: true, rate: 0.07, depth: 0.55, freq: 720, fb: 0.35, spread: 0.5, mix: 0.28 },
    reverb: { on: true, mix: 0.40, predelay: 0.03, decay: 4.4, size: 0.82, early: 0.7, late: 0.78, mod: 0.45, rate: 0.3, lowcut: 240, highcut: 6500 },
    eq: { on: true, low: -4, lowf: 180, high: -2, highf: 5500 }
  },
  gate: 2.2,
  top: { level: 0.36, velSense: 0.35 }
});

/* ---------------- 1. Drums: 2 bars, south of motor ---------------- */
disc(DRUMS, 7, 3, 1, 'minpent'); // 5 lanes
const PD = Math.PI / 2, lane = { kick: 0, clap: 1, hat: 2, shaker: 3, rim: 4 };
from(3);
laneReader(DRUMS, PD, lane.kick, drum('kick', 1.24, 0.20, { tune: 49, sweep: 3.1, pdecay: 0.038, decay: 0.39 })); // tuned to G1 (49 Hz)!
laneReader(DRUMS, PD, lane.clap, drum('clap', 0.56, 0.40, { cutoff: 1180, spread: 0.015, decay: 0.28 }));
laneReader(DRUMS, PD, lane.hat, drum('hat', 0.38, 0.50, { cutoff: 8200, decay: 0.14 }));
laneReader(DRUMS, PD, lane.shaker, drum('hat', 0.23, 0.80, { cutoff: 11200, decay: 0.028 })); // Probe 52 sweeps cutoff!
laneReader(DRUMS, PD, lane.rim, drum('rim', 0.33, 0.50, { tune: 1560, decay: 0.048 }));

const hits = (name, steps, v = 1, p = 1) => steps.forEach((s, i) =>
  pin(DRUMS, PD, lane[name], s * BAR, 1, Array.isArray(v) ? v[i] : v, Array.isArray(p) ? p[i] : p));
hits('kick', [0, 4, 8, 12, 16, 20, 24, 28]);
hits('kick', [30], 0.42, 0.35); // subtle occasional dub pickup kick into bar 1
hits('clap', [4, 12, 20, 28], [0.95, 0.88, 0.96, 0.90]);
hits('clap', [31], 0.32, 0.45); // ghost clap into the turn
hits('hat', [2, 6, 10, 14, 18, 22, 26, 30], [0.84, 0.74, 0.86, 0.74, 0.84, 0.76, 0.88, 0.82]);
hits('shaker',
  [1, 3, 5, 7, 9, 11, 13, 15, 17, 19, 21, 23, 25, 27, 29, 31],
  [0.52, 0.34, 0.48, 0.30, 0.54, 0.34, 0.50, 0.38, 0.52, 0.34, 0.48, 0.30, 0.54, 0.34, 0.50, 0.44],
  [1, 0.8, 1, 0.7, 1, 0.8, 1, 0.9, 1, 0.8, 1, 0.7, 1, 0.8, 1, 0.9]);
hits('rim', [7, 13, 23, 26, 29], [0.72, 0.46, 0.74, 0.52, 0.42], [1, 0.62, 1, 0.58, 0.42]);

/* ---------------- 2. Dub Bass: 2 bars, east of motor ---------------- */
// G1 minor: 0=G1, 1=A1, 2=Bb1, 3=C2, 4=D2, 5=Eb2, 6=F2
disc(BASS, 7, 1, 1, 'minor');
from(9); fullReader(BASS, 0, dubBass);
const G = 0, A = 1, Bb = 2, C = 3, D = 4, Eb = 5, F = 6;
for (const [s, ring, len, v] of [
  [3, G, 2, 0.96], [6, G, 1, 0.72], [10, G, 2, 0.92], [14, F, 1, 0.66],
  [19, G, 2, 0.96], [22, Bb, 1, 0.74], [26, C, 2, 0.86], [29, Bb, 1, 0.62], [30, F, 2, 0.72]
]) pin(BASS, 0, ring, s * BAR, len, v);
void A; void D; void Eb;

/* ---------------- 3. Dub Chord Stabs: 2 bars, west of motor ---------------- */
// G3 minor (2 octaves): 0=G3, 2=Bb3, 3=C4, 4=D4, 5=Eb4, 6=F4, 7=G4, 8=A4, 9=Bb4, 10=C5, 11=D5
disc(CHORDS, 7, 3, 2, 'minor');
from(11); fullReader(CHORDS, Math.PI, dubChord);
const Gm7 = [0, 2, 4, 6], Gm9 = [0, 2, 4, 6, 8], Gm11 = [0, 2, 3, 4, 6], Cm9 = [0, 2, 3, 5, 11], Dm7 = [4, 6, 8, 10];
for (const [s, chord, len, v, p = 1] of [
  [3, Gm9, 1, 0.90, 1],
  [10, Gm7, 2, 0.72, 1],
  [14, Gm11, 1, 0.48, 0.55], // occasional dub echo stab
  [19, Cm9, 1, 0.88, 1],
  [22, Gm9, 1, 0.56, 0.85],
  [28, Dm7, 2, 0.78, 1]
]) for (const ring of chord) pin(CHORDS, Math.PI, ring, s * BAR, len, v, p);

/* ---------------- 4. Motor Arm + Dub Wood Block Pad (north of motor) ---------------- */
from(12);
const pad = { id: id(), x: 0, y: -58, r: 11, voice: drum('wood', 0.34, 0.40, { tune: 1280, decay: 0.052 }) };
W.pads.push(pad);
{
  const dx = pad.x - M.x, dy = pad.y - M.y, D0 = Math.hypot(dx, dy), len = 62;
  const s = Math.min(Math.sqrt(D0 * D0 - pad.r * pad.r), len);
  const cosd = (s * s + D0 * D0 - pad.r * pad.r) / (2 * s * D0);
  const edge = Math.atan2(dy, dx) - Math.acos(cosd);
  W.arms.push({ id: id(), cog: M.id, a: +wrap(edge - M.th - TAU * M.k * 14 * BAR).toFixed(5), r0: 0, len, flex: 0.52 });
}

/* ---------------- 5. West Wing: 96t (4-Bar) Horizon Pad + Sculptural Cam + Hat Probe ---------------- */
// G2 minor (2 octaves): 0=G2..13=F4; slow atmospheric swells on bar 1 and bar 3
disc(HORIZON, 7, 2, 2, 'minor', 64);
const PH = -2.35; // outer NW radial, clear of every cog
from(22); fullReader(HORIZON, PH, horizonPad);
// Bar 1 (step 0): warm Gm9 pad swell; Bar 3 (step 32): Cm9/G soulful lift
for (const [s, chord, len, v] of [
  [0, [0, 4, 6, 8, 9], 8, 0.78],   // G2, D3, F3, A3, Bb3 (open lush Gm9 voicing)
  [32, [3, 5, 7, 9, 11], 8, 0.76]  // C3, Eb3, G3, Bb3, D4 (open Cm9 voicing)
]) for (const ring of chord) pin(HORIZON, PH, ring, s * BAR, len, v);

// Sculptural 4-bar Dub Swell Cam on HORIZON: breathes open over bars 1-3, crests, melts into dub space on bar 4
const camProf = Array.from({ length: 64 }, (_, i) => {
  const u = i / 64;
  // double-humped organic dub filter trajectory with a luminous crest around u=0.62
  const y = 0.20 + 0.52 * Math.pow(0.5 - 0.5 * Math.cos(TAU * u), 1.35) + 0.22 * Math.sin(TAU * 2 * u + 0.4) * Math.sin(Math.PI * u);
  return +Math.max(0.06, Math.min(0.98, y)).toFixed(3);
});
from(21);
W.cams.push({
  id: id(), cog: HORIZON.id, ang: 0.72, phase: 0, shape: 'drawn', prof: camProf,
  to: 11, macro: 1,
  more: [{ to: 'reader:22', macro: 1 }],
  lo: 0.10, hi: 0.92
});

// Cog Probe 52 on HORIZON: smoothly sweeps the 16th ghost shaker's brightness over 4 bars
from(52);
W.probes.push({
  id: id(), host: 'cog', on: HORIZON.id, ball: 0, r: 118, a: 1.57, axis: 'y',
  to: 'reader:6', macro: 1, more: [], param: 'cutoff', lo: 0.46, hi: 0.90
});

/* ---------------- 6. East Wing: Belt-Driven 32t Polyrhythmic Dub Harp & Modal Comb ---------------- */
// 1 turn = 4/3 bars (3 full turns every 4 bars)
disc(HARP, 7, 4, 1, 'minpent', 16); // G4, Bb4, C5, D5, F5
const PCOMB = -Math.PI / 2; // north radial
from(31);
fullReader(HARP, PCOMB, modal(0.32, 0.55, {
  body: 'bar', partials: 6, bright: 0.40, even: 0.62, bend: 0.14,
  hard: 0.32, attack: 0.004, decay: 1.35, damp: 1.05
}), { tines: 5, combBase: 67, combScale: 'minpent' });
// Sparse 4/3-bar polyrhythmic comb chimes (times in bars within the 4/3-bar turn)
const TURN_H = 4 / 3;
for (const [frac, ring, v, p] of [
  [2 / 16, 0, 0.72, 0.90],
  [6 / 16, 2, 0.65, 0.85],
  [11 / 16, 4, 0.78, 0.80],
  [14 / 16, 1, 0.58, 0.70]
]) pin(HARP, PCOMB, ring, frac * TURN_H, 1, v, p);

// Flexing arm on HARP sweeping 3 tuned Gm harp strings (G4, Bb4, D5) on its east/NE arc
from(32);
W.arms.push({ id: id(), cog: HARP.id, a: 0.9, r0: 0, len: 92, flex: 0.56 });

// Tuned strings: f0 = f200 * 200 / len; with f200 = 150 -> len = 30000 / f0
// Place each string cleanly crossing radius 92 px (from r = 76 px to r = 76 + len, slightly canted like harp strings)
from(36);
const harpNotes = [
  { midi: 67, ang: -0.46, f: 391.995 }, // G4
  { midi: 70, ang: -0.08, f: 466.164 }, // Bb4
  { midi: 74, ang:  0.30, f: 587.330 }  // D5
];
for (const h of harpNotes) {
  const len = 150 * 200 / h.f;
  const rIn = 76;
  const x1 = HARP.x + Math.cos(h.ang) * rIn;
  const y1 = HARP.y + Math.sin(h.ang) * rIn;
  const cant = h.ang + 0.24; // gentle harp fan angle while guaranteed to cross r = 92
  const x2 = x1 + Math.cos(cant) * len;
  const y2 = y1 + Math.sin(cant) * len;
  W.strings.push({
    id: id(),
    x1: +x1.toFixed(4), y1: +y1.toFixed(4), x2: +x2.toFixed(4), y2: +y2.toFixed(4),
    kind: 'string', f200: 150, quant: true,
    decay: 2.0, damp: 1.0, hard: 0.34, level: 0.36, velSense: 0.45
  });
}

/* ---------------- 7. South-East: Generative Dub Sphere (Ball Pit + Stirrer Arm + Ball Probe) ---------------- */
// STIRRER is at (+244, +110), R = 61.12; Pit sits cleanly outside it at (+322, +252), R = 95
// Arm 42 (len 92) dips ~25 px into the upper-left wall of the sphere every ~2.7s, softly keeping balls drifting
from(42);
W.arms.push({ id: id(), cog: STIRRER.id, a: 1.1, r0: 0, len: 92, flex: 0.45 });

const PIT_X = 322, PIT_Y = 252, PIT_W = 190;
from(40);
W.pits.push({
  id: id(), x: PIT_X, y: PIT_Y, w: PIT_W, h: PIT_W,
  voice: modal(0.32, 0.68, {
    body: 'bowl', partials: 6, bright: 0.44, even: 0.52, bend: 0.20,
    hard: 0.22, attack: 0.014, decay: 1.85, damp: 1.08
  }),
  notes: [67, 70, 74, 77, 81], // G4, Bb4, D5, F5, A5 (Gm9)
  balls: [
    { id: 1, note: 67, bx: PIT_X - 36, by: PIT_Y - 22, bvx:  54, bvy:  38 },
    { id: 2, note: 70, bx: PIT_X + 28, by: PIT_Y - 30, bvx: -46, bvy:  58 },
    { id: 3, note: 74, bx: PIT_X + 38, by: PIT_Y + 26, bvx: -62, bvy: -34 },
    { id: 4, note: 77, bx: PIT_X - 24, by: PIT_Y + 38, bvx:  48, bvy: -52 },
    { id: 5, note: 81, bx: PIT_X + 4,  by: PIT_Y + 6,  bvx: -38, bvy:  44 }
  ]
});

// Ball Probe 45: tracks Ball 2's X position inside the Dub Sphere -> morphs Horizon Pad wavetable & shimmer (m2)
from(45);
W.probes.push({
  id: id(), host: 'ball', on: 40, ball: 2, r: 0, a: 0, axis: 'x',
  to: 'reader:22', macro: 2, more: [], param: null, lo: 0.12, hi: 0.90
});

/* ---------------- 8. South-West: Twin Tempo-Synced LFO Discs ---------------- */
from(50);
W.lfos.push({
  id: id(), x: -242, y: 205, r: 48, shape: 'sine', sync: '4 bars', rate: 0.12, phase: 0.10, lo: 0.12, hi: 0.88,
  more: [{ to: 'reader:11', macro: 2 }, { to: 'reader:9', macro: 1 }]
});
W.lfos.push({
  id: id(), x: -144, y: 268, r: 40, shape: 'smooth', sync: '1/2.', rate: 0.65, phase: 0.0, lo: 0.15, hi: 0.88,
  more: [{ to: 'reader:11', macro: 3 }, { to: 'reader:22', macro: 3 }]
});

/* ---------------- 9. Spatial FX Fields (7 sculpted dub zones) ---------------- */
const field = o => ({
  id: id(), x: 0, y: 0, r: 100, mode: 'delay', diffuse: 0.5, level: 0.8, insert: 0,
  sync: '1/8.', time: 0.375, fb: 0.45, tone: 0.5, ping: 1,
  size: 0.6, decay: 2.5, predelay: 10, verbMode: 0, verbColor: 2,
  kind: 'tube', drive: 0.5, ...o
});
from(14);
// 14: Dotted-eighth stereo tape dub delay on the Dub Chord stabs
W.fields.push(field({ x: -194.347, y: 0, r: 92, mode: 'delay', diffuse: 0.55, level: 0.86, sync: '1/8.', fb: 0.56, tone: 0.33, ping: 1 }));
// 15: Deep cavernous dub reverb overlapping the Dub Chords
W.fields.push(field({ x: -206, y: -22, r: 140, mode: 'reverb', diffuse: 0.85, level: 0.56, size: 0.86, decay: 4.6, predelay: 26, verbMode: 0, verbColor: 1 }));
// 16: Dotted-quarter dub delay on the Motor Wood-Block Pad
W.fields.push(field({ x: 0, y: -58, r: 44, mode: 'delay', diffuse: 0.32, level: 0.68, sync: '1/4.', fb: 0.50, tone: 0.40, ping: 1 }));
// 17: Dotted-eighth dub throw catching ONLY the Drum Rimshot lane (outer edge of Drum disc)
W.fields.push(field({ x: 0, y: 244.016, r: 32, mode: 'delay', diffuse: 0.22, level: 0.54, sync: '1/8.', fb: 0.38, tone: 0.44, ping: 1 }));
// 18: Dotted-eighth tape delay around the Belted Dub Harp Strings & Modal Comb
W.fields.push(field({ x: 266, y: -222, r: 126, mode: 'delay', diffuse: 0.55, level: 0.64, sync: '1/8.', fb: 0.50, tone: 0.40, ping: 1 }));
// 19: Chorus-space reverb enveloping the Generative Dub Sphere (Ball Pit)
W.fields.push(field({ x: PIT_X, y: PIT_Y, r: 132, mode: 'reverb', diffuse: 0.78, level: 0.60, size: 0.82, decay: 4.0, predelay: 20, verbMode: 6, verbColor: 1 }));
// 23: Subtle warm Class-A tube saturation halo hugging the Dub Bass reader
from(23);
W.fields.push(field({ x: 190, y: 0, r: 66, mode: 'dist', kind: 'tube', drive: 0.28, tone: 0.44, diffuse: 0.45, insert: 0.32, level: 0.52 }));

/* ---------------- write ---------------- */
const round = x => +x.toFixed(6);
W.cogs = cogs.map(c => ({ id: c.id, x: round(c.x), y: round(c.y), n: c.n, motor: c.motor, layer: c.layer, th: round(c.th), track: c.track }));
const list = (k, a) => a.length ? `"${k}":[\n${a.map(x => '  ' + JSON.stringify(x)).join(',\n')}\n]` : `"${k}":[]`;
const json = '{' + [
  `"S":${JSON.stringify(W.S)}`,
  `"SPACE":${JSON.stringify(W.SPACE)}`,
  `"climax":${JSON.stringify(W.climax)}`,
  `"view":${JSON.stringify(W.view)}`,
  ...['cogs', 'arms', 'pads', 'readers', 'belts', 'strings', 'cams', 'pits', 'probes', 'fields', 'lfos'].map(k => list(k, W[k]))
].join(',\n') + '}\n';

const out = path.join(__dirname, '..', 'src', 'default-world.json');
fs.writeFileSync(out, json);
console.log('wrote', out, json.length, 'bytes');
