# Cogs Real-Time Audio & Platform Performance Audit

**Target:** Lowest-latency, glitch-free real-time audio on mid-range Android ARM64 smartphones (and desktop/web).
**Repo / Commit:** `cogs-rs` @ `256dae7` (branch `rig/orchestrator/perf-audio-audit`)
**Date:** 2026-11-28

---

## 1. Executive Summary & Top 10 Ranked Levers

On a 4-core Intel Xeon host (`--release`, 48 kHz, 128-frame blocks = 2.67 ms budget), the three shipped worlds take **11.6% RT (`Minimal & Dub House`)**, **14.7% RT (`Capstan`)**, and **17.5% RT (`Dubstep`)** on average, with deterministic `p99` block times of **18%–30% RT** (and `4× Keylock` decks hitting **28.6% RT `p99`** on Xeon alone). Furthermore, the upcoming `glow-eq-trace` branch ([54f1530](commit:54f1530): 48 bands, `HOP = 512`, 6th-order `f64` Butterworth + dual 512-pt complex FFTs per live tap) increases `Taps` audio-thread cost by **5.1×–5.4×** — reaching **9.02% RT avg** and **811.5 µs hop-p50 / 915.3 µs `p99` (30.4%–34.3% of a 2.67 ms block on Xeon alone)** at 32 live taps, which projects to **~76%–120% of a smartphone big-core block budget from glow analysis alone** unless moved off the audio thread. When scaled to a mid-range ARM64 smartphone (Cortex-A76/A78 big core ~2.2–2.8× slower on scalar `f64`/libm DSP; Cortex-A55 little core ~5.5–8.0× slower), **`Dubstep` and multi-deck `Keylock` run right at or past thermal-throttled big-core capacity**, while **a single global `Mutex<World>` (`sh.world.lock()`) forces 24–48 ms of lookahead + a 10 ms render ring buffer + a 25 ms double-counted deck touch offset + 6 ms master compressor pre-delay**, pushing **deck touch-to-sound latency to ~86–106 ms (fast AAudio) / ~130–160 ms (normal AAudio)**.

ARM64 static disassembly (`cargo ndk -t arm64-v8a --platform 26 --release`) further reveals that the entire `cogs-dsp` hot path emits **zero FMA instructions**, **near-zero NEON FP vectorization** (`0` NEON FP in `Verb::tank`, `Compressor::process`, `best_offset`, `Mips::build`), **hundreds of runtime panic bounds checks** (`106` in `Verb::tank`, `60` in `Keylock::grain`, `47` in `WaveSynth::process`), and **over 150 libm PLT calls** (`pow`, `exp`, `log10`, `sin`, `tan`, `tanh`, `hypot`) inside inner audio loops.

### Top 10 Levers Ranked by Expected Win (Smartphone Lowest-Latency & Glitch-Free Audio)

| Rank | Lever | Exact Location(s) | Expected Gain (Latency / CPU / Glitches) | Effort | Risk | Basis |
|---:|---|---|---|---|---|---|
| **1** | **Decouple `World` lock from audio path & evict `Mips::build` + JSON serialization from `sh.world.lock()`** | `cogs-app/src/play.rs:326-430,554-632`, `cogs-app/src/ui.rs:132,156-172`, `cogs-app/src/aaudio.rs:284` | **Eliminates 11–119 ms Xeon (~250–350 ms ARM64) lock stalls** (`Mips::build`), **1–15 ms UI lock stalls**, and **0–20 ms `Sync::step` edit delay**; enables cutting AAudio `lookahead` from **24/48 ms → 2–4 ms** and shrinking ring buffer (**−20 to −44 ms** edit/touch latency, major underrun removal) | **L** | Med | **Measured** lock stalls & `Mips::build`; **Estimated** ARM64 stall scaling |
| **2** | **Fix Deck Touch double-lookahead bug** | `cogs-sim/src/deck.rs:48,371-375`, `cogs-app/src/play.rs:599-605` | **−24 ms (fast) to −48 ms (normal) deck touch/scratch latency immediately** (stops adding `TOUCH_AHEAD = 25 ms` on top of an already horizon-advanced `sim_t`), plus optional `TOUCH_AHEAD` tuning (`25 ms → 6–10 ms`) for **−39 to −63 ms total** | **S** | Low | **Measured** from exact code math (`f = h + (p.t - t_h)*sr`) |
| **3** | **Remove / bypass Master `Compressor` 6 ms pre-delay & per-sample transcendentals** | `cogs-dsp/src/master.rs:8,58-100` | **−6.0 ms fixed audio latency** (zero-latency lookahead or optional 1.5 ms mode) + **−0.35% RT Xeon (~−1.0% ARM64)** by replacing 14 `pow`/`log10`/`exp`/`asin`/`sin` PLT calls/sample with block/table approximations | **S** | Low–Med (sound parity check) | **Measured** (6.0 ms constant, 86.0 ns/smp Xeon, 14 PLT calls in ARM64 disasm) |
| **4** | **Optimize `Verb::tank` (4× instances in Dubstep, 3× in Capstan) + bypass `room` when `V_WET == 0`** | `cogs-dsp/src/verb.rs:412-505`, `cogs-dsp/src/lib.rs:339-345` | **−3.5% to −4.0% RT Xeon (~−9% to −12% ARM64 big core)** on `Dubstep`: power-of-2 delay masks (eliminates **106** bounds checks), `f32` + NEON `f32x4` FDN/allpass + `.mul_add()`, replace `6× hypot@plt` with 1-iter Newton renorm, skip `room.process` when `wet == 0` | **M** | Low–Med | **Measured** (`267 ns/smp` × 4 verbs = 5.1% RT Xeon; ARM64 disasm `0` NEON, `106` panics) |
| **5** | **Move Glow `Taps` analysis off audio thread (critical before merging `glow-eq-trace` `54f1530`!) + fix `Keylock` priming & `WSOLA` NEON** | `cogs-dsp/src/tap.rs` (and `54f1530`), `cogs-dsp/src/keylock.rs:140-147`, `cogs-dsp/src/deck.rs:647` | **Eliminates up to 9.02% RT avg / 915 µs `p99` Xeon (~2.3–3.2 ms ARM64 = XRUN!)** introduced by `54f1530` (32 live taps): push mono frames over lock-free SPSC ring to a 60 Hz UI/analysis thread (**~5 µs flat on audio thread, 0% when screen off**); for Web/in-thread fallback: pack `ring_hi + i*ring_lo` into **1 complex FFT (2×)**, stagger taps, skip silent Butterworth taps (`25.7 µs/blk` waste), cap to 12–16 loudest. Plus incremental Keylock priming (**720 µs → ~180 µs** Xeon) & NEON `best_offset` (**~4×** WSOLA) | **M** | Low | **Measured** (A/B bench `256dae7` vs `54f1530`, ARM64 disasm `0` NEON / `60 f64`, Keylock/WSOLA Xeon) |
| **6** | **Eliminate per-sample `powf`/`exp`/`sin`/`tanh` in `Drums`, `WaveSynth`, `Fields`, and `Climax`** | `cogs-dsp/src/drums.rs:107`, `cogs-dsp/src/wave.rs:236,577-969`, `cogs-dsp/src/fields.rs:159,177-180`, `cogs-dsp/src/climax.rs` | **−4% to −7% RT Xeon (~−12% to −20% ARM64 big core)** across heavy synths/drums: replace `drums.rs:107` per-sample `powf` with multiplicative decay (**~4–6×** faster drums, from 7.3% RT → ~1.5%); cache `wave.rs:236` `env_coefs`, guard `tan()` when `ft==0`, fast `tanh`/trig approximations; `f32`/NEON in `Climax` (currently 406 scalar `f64` ops, 1.9% RT) | **M** | Low–Med | **Measured** (Drums 7.29% RT, Pad×8 7.78% RT, Climax 1.94% RT Xeon; ARM64 `82` libm PLT calls in `wave`) |
| **7** | **Fix audio-thread memory/RT-safety bugs & enable hardware FTZ/DAZ** | `cogs-dsp/src/deck.rs:234-236`, `cogs-app/src/play.rs:554-567,648`, `cogs-sim/src/pit.rs:184`, `cogs-sim/src/probe.rs:246`, `cogs-app/src/aaudio.rs:273-351,420-467` | **Eliminates rare multi-ms audio-thread `free()`/`malloc()` glitches** (6–20 MB `Arc<Mips>` + `Arc<Sample>` drops on RT thread), stops denormal CPU spikes (ARM64 `FPCR.FZ` / x86 `MXCSR.FTZ|DAZ`), fixes `Hint` ADPF session leak, trims RT callback syscalls | **S** | Low | **Measured** by code inspection & ARM64 symbol audit |
| **8** | **Stop unconditional 60/120 Hz full-frame UI redraws & cut Glow GPU overdraw** | `cogs-app/src/stage/mod.rs:477`, `cogs-app/src/stage/glow.rs:663,732,748`, `stage/glow/emit.frag:42-62`, `stage/glow/comp.frag:15,52-66` | **Massive thermal/battery headroom on phones** (prevents thermal throttling of audio big core!): removes 60 fps idle CPU/GPU burn (`382 µs` Stage + `1.2 ms` tess + 89k tris when paused!), deletes **unused full-res 16-tap RGBA16F `u_trail` pass (`sc[1]`)**, fixes per-frame `tex_image_2d` reallocation + ~35 `get_uniform_location`/frame, hoists per-source texture/pow math out of `emit.frag` pixel loop | **S–M** | Low | **Measured** (`repaint_0ms=60/60` when paused, 88.8k tris/frame; `u_trail` confirmed unread in `comp.frag`) |
| **9** | **Cache `World::advance` topology tables (`pairs`/`plucks`/`reads`/`pit_reach`)** | `cogs-sim/src/sim.rs:207-255` | **5×–8× faster sim at small blocks (64–128f)**: drops `Capstan` sim from **40.6 ms/s (64f) / 19.6 ms/s (128f) → ~2–4 ms/s**, making 64–96 frame ultra-low-latency blocks viable without sim overhead blowup | **M** | Low | **Measured** (`block_cost`: sim drops 5.1×–8.8× from 64f to 960f) |
| **10** | **Web AudioWorklet binary delta outbox + build flags (`lto="fat"`, `simd128`, `mul_add`, Android sustained perf)** | `cogs-app/src/link.rs:147-260`, `web/worklet.js:29`, `web/build.sh`, `Cargo.toml`, `build-android.sh`, `MainActivity.kt` | **Web:** cuts 8th-quantum AudioWorklet spikes from **1.18–1.35 ms (54–69 KB JSON = 3.2 MB/s) → <0.45 ms** + enables Wasm SIMD (`+simd128`). **Android:** `lto="fat"`, `codegen-units=1`, `.mul_add()` FMA, `setSustainedPerformanceMode`, `PowerManager` thermal listener, `Surface.setFrameRate` cap (**~10–20% across-the-board CPU/thermal win**) | **S–M** | Low | **Measured** (Capstan 68.9 KB / Dubstep 54.2 KB outbox; `0` FMA in ARM64 disasm; `web/build.sh` verified) |

---

## 2. End-to-End Touch-to-Sound Latency Budget

### Current Latency Breakdown (48 kHz)

| Pipeline Stage | Android AAudio Fast Path (96f burst, 240f chunk) | Android AAudio Normal Path (960f burst) | Desktop (cpal, 128–256f) | Web AudioWorklet (128f) | Source |
|---|---:|---:|---:|---:|---|
| Input dispatch + UI frame wait (60 Hz) | 0–16.7 ms (avg 8.3) | 0–16.7 ms (avg 8.3) | 0–16.7 ms | 0–16.7 ms | OS / egui |
| `Sync::step` poll sleep (knobs/fields/climax/space edits only) | 0–20 ms (avg 10) | 0–20 ms (avg 10) | 0–20 ms | 0 ms (postMessage) | `play.rs:229` (`sleep(20ms)`) |
| `Render::block` `lookahead` (rides out `sh.world.lock()`) | **24.0 ms** | **48.0 ms** | 10–20 ms | 0 ms (128f in-thread) | `aaudio.rs:284` |
| **BUG: Deck `TOUCH_AHEAD` added ON TOP of `horizon`** | **+25.0 ms** | **+25.0 ms** | **+25.0 ms** | **+25.0 ms** | `cogs-sim/src/deck.rs:48,375` + `play.rs:600-605` |
| Render thread ring buffer (`target = chunk * 2`) | **10.0 ms** (480f) | **20–40 ms** (`burst + 2*chunk`) | 0 ms (direct) | 0 ms | `aaudio.rs:289,360-361` |
| Master `Compressor` fixed `PRE_DELAY` | **6.0 ms** (288f) | **6.0 ms** (288f) | **6.0 ms** | **6.0 ms** | `cogs-dsp/src/master.rs:8,24` |
| Hardware / OS audio output buffer (2–3 bursts + DAC) | **8–16 ms** | **40–60 ms** | 6–12 ms | 10–25 ms | AAudio / AudioFlinger / Browser |
| **Total: Live MIDI Note (bypasses `lookahead` & `Sync`)** | **~24–32 ms** | **~66–106 ms** | **~12–18 ms** | **~16–31 ms** | `play.rs:514-530` |
| **Total: UI Knob / Field / Synth Edit** | **~58–75 ms** | **~124–164 ms** | **~32–55 ms** | **~24–40 ms** | via `Sync::step` + `lookahead` |
| **Total: Deck Touch / Scratch (with double-lookahead bug)** | **~81–106 ms** | **~147–187 ms** | **~49–65 ms** | **~49–72 ms** | `deck.rs:375` + `play.rs:601` |

#### Proof of the Deck Double-Lookahead Bug
1. In `cogs-app/src/play.rs:610-632`, `Render::block` advances `World` ahead to `self.horizon = f0 + chunk + lookahead`, storing `self.sim_at_horizon = w.clock.sim_t`. Thus, when the UI reads `w.clock.sim_t`, **`w.clock.sim_t` is already `chunk + lookahead` ahead of real-time (`+29 ms` fast / `+53 ms` normal)**.
2. In `cogs-sim/src/deck.rs:375`, `World::deck_touch` stamps the touch event at `let t = self.clock.sim_t + TOUCH_AHEAD;` (`+25 ms` **on top of** the already horizon-advanced `sim_t`).
3. In `cogs-app/src/play.rs:600-605`, `Render::block` maps `p.t` to an engine frame via `let f = (h + (p.t - t_h) * self.sr)` where `h = self.horizon` and `t_h = w.clock.sim_t`. So `(p.t - t_h)` evaluates to `+TOUCH_AHEAD` **relative to `horizon`**, scheduling the touch at **`f0 + chunk + lookahead + TOUCH_AHEAD` = `f0 + 54 ms` (fast) or `f0 + 78 ms` (normal)** — *before* the 10 ms render ring, 6 ms compressor pre-delay, and AAudio bursts!

#### Target Latency After Levers #1, #2, #3, #5
With lock-free snapshots (eliminating `sh.world.lock()` stalls), `lookahead` drops to **0–2 ms** (or direct AAudio callback rendering removes the 10 ms ring buffer too), Deck touch schedules directly at `f0 + 4–6 ms` (removing double-lookahead), and `Compressor` pre-delay drops to **0 ms** (or 1.5 ms):
- **Live MIDI Note (fast AAudio):** **~10–18 ms** (down from ~24–32 ms)
- **Deck Touch / Scratch (fast AAudio):** **~16–24 ms** (down from ~81–106 ms — **~4× improvement!**)
- **UI Knob / Field Edit (fast AAudio):** **~18–28 ms** (down from ~58–75 ms)

---

## 3. Methodology & Host → ARM64 Smartphone Scaling Model

### What Was Measured vs. What Is Estimated

| Evidence Category | Status | Platform / Tooling |
|---|---|---|
| DSP microbenchmarks (`perf_audit.rs`), `block_cost`, `deck_bench`, `app_perf_audit.rs` (shipped worlds, lock ops, web AudioSide, headless UI/tessellation) | **MEASURED** | Host: 4× Intel Xeon Cascadelake (x86_64), `rustc 1.75.0`, `--release`, 48 kHz |
| ARM64 instruction mix (NEON FP, scalar `f64`/`f32`, FMA, panic bounds checks, libm PLT calls) | **MEASURED** | Cross-compiled `aarch64-linux-android` (`cargo ndk -t arm64-v8a --platform 26 --release`), analyzed via NDK 26.1 `llvm-objdump` |
| Code-level RT-safety, lock-hold paths, shader passes, latency formulas, build flags | **MEASURED** | Direct source & binary audit (`file:line` cited throughout) |
| Mid-range Android smartphone CPU % and wall-clock ms projections | **ESTIMATED** | Explicit scaling model below (no physical Android device attached in this container) |

### Explicit ARM64 Smartphone Scaling Model (Estimated)

Mid-range Android smartphones (e.g., Snapdragon 695 / 778G / 7s Gen 2, Dimensity 7050, Tensor G2–G3 mid/big cores) run big cores (Cortex-A76/A78/A715 @ 2.2–2.6 GHz) and little cores (Cortex-A55/A510 @ 1.8–2.0 GHz). Because `cogs-dsp` is dominated by **scalar `f64` arithmetic, Bionic `libm` calls, zero FMA, and un-vectorized delay loops**, single-thread throughput scales roughly as:

- **Mid-range ARM64 Big Core (unthrottled, ADPF active):** **2.2× – 2.8×** slower than Cascadelake Xeon (`~2.5×` midpoint).
- **Mid-range ARM64 Big Core (sustained thermal throttle after 5–10 min with 60 fps glow GPU running):** **3.0× – 4.2×** slower (`~3.5×` midpoint).
- **Mid-range ARM64 Little Core (Cortex-A55, when ADPF is absent on API <33 or scheduler demotes `SCHED_OTHER` render thread):** **5.5× – 8.0×** slower (`~6.5×` midpoint).

**Rule of thumb for glitch-free audio:** Sustained average CPU should stay **< 35% of block budget** and `p99` block time **< 65% of block budget** on a thermally throttled big core (`~3.5×` Xeon). That means **host Xeon targets should be < 10% avg RT and < 18% `p99` RT** on complex worlds (`Dubstep`, 4× Keylock). Today, `Dubstep` is at **17.5% avg / 29.8% `p99` on Xeon** — i.e., **~61% avg / ~104% `p99` projected on a throttled mid-range ARM64 big core (guaranteed underruns under thermal load or little-core migration)**.

---

## 4. Measured DSP & Engine Performance (`cogs-dsp` & `cogs-app`)

### 4.1 Shipped Worlds Composition & Full-Engine `block_cost` / `Render::block` (48 kHz, Host Measured)

| Shipped World | Entities | Active `Verb`s | Active Fields | `block_cost` 64f (sim / sound ms/s) | `block_cost` 128f (sim / sound ms/s) | `block_cost` 192f (sim / sound ms/s) | `block_cost` 960f (sim / sound ms/s) |
|---|---|---:|---|---:|---:|---:|---:|
| **Minimal & Dub House** | 4 cogs, 1 arm, 1 pad, 7 readers | **2** (room + 1) | 3 delay, 1 reverb | **116.0** (8.8 / 107.2) | **108.0** (4.6 / 103.4) | **107.6** (3.0 / 104.6) | **105.3** (1.0 / 104.3) |
| **Capstan** | 21 cogs, 3 arms, 2 pads, 14 readers, 17 cams, 1 pit, 9 probes | **3** (room + 2) | 6 delay, 2 reverb | **173.5** (40.6 / 132.9) | **149.3** (19.6 / 129.7) | **137.7** (13.5 / 124.3) | **128.9** (7.9 / 121.1) |
| **Dubstep** | 17 cogs, 11 arms, 3 pads, 10 readers, 7 belts, 4 strings, 9 cams, 1 pit, 11 probes | **4** (room + 3) | 3 delay, 3 reverb, 1 dist | **177.4** (21.5 / 155.9) | **162.1** (10.0 / 152.1) | **155.2** (9.1 / 146.1) | **159.6** (4.0 / 155.7) |

**`app_perf_audit` `Render::block` Tail-Latency Distribution (Host Measured, + ARM64 Projected):**

| World @ Block Size (Budget) | Host Avg µs (% RT) | Host `p99` µs (% RT) | Host Max µs* | Est. ARM64 Big Core Avg / `p99` (2.5×) | Est. ARM64 Throttled Avg / `p99` (3.5×) |
|---|---:|---:|---:|---:|---:|
| Minimal @ 128f (2667 µs) | 310 (11.6%) | 481.5 (18.1%) | 569.3 | 29% / 45% | 41% / 63% |
| Minimal @ 192f (4000 µs) | 455 (11.4%) | 680.5 (17.0%) | 820.5 | 28% / 43% | 40% / 60% |
| Minimal @ 240f (5000 µs) | 563 (11.3%) | 865.0 (17.3%) | 1179.0 | 28% / 43% | 39% / 61% |
| Capstan @ 128f (2667 µs) | 392 (14.7%) | 599.1 (22.5%) | 719.2 | 37% / 56% | 51% / 79% |
| Capstan @ 192f (4000 µs) | 557 (13.9%) | 887.0 (22.2%) | 1010.0 | 35% / 55% | 49% / 78% |
| Capstan @ 240f (5000 µs) | 718 (14.4%) | 1124.0 (22.5%) | 1618.0 | 36% / 56% | 50% / 79% |
| **Dubstep @ 128f (2667 µs)** | **466 (17.5%)** | **794.6 (29.8%)** | 2663.1 | **44% / 75%** | **61% / 104% (XRUN)** |
| **Dubstep @ 192f (4000 µs)** | **656 (16.4%)** | **1216.0 (30.4%)** | 1318.0 | **41% / 76%** | **57% / 106% (XRUN)** |
| **Dubstep @ 240f (5000 µs)** | **810 (16.2%)** | **1521.0 (30.4%)** | 4892.0 | **41% / 76%** | **57% / 106% (XRUN)** |

*\*Note: Single-sample host `max` spikes >2 ms on a shared 4-vCPU host can include OS preemption; `p99` (consistently 1.55×–1.88× avg across all block sizes) reflects genuine deterministic DSP spikes (`Taps::end_block` FFT every 1024 frames + simultaneous attacks + `Verb::retune`).*

### 4.2 Stage-by-Stage Microbenchmarks (`perf_audit.rs`, 48 kHz, 128f = 2667 µs, Host Measured)

| DSP Stage / Scenario | ns/sample | % RT (Host) | `p50` µs | `p99` µs | `max` µs | Root Cause / Notes |
|---|---:|---:|---:|---:|---:|---|
| **`master::Compressor` (active 0.5)** | 86.0 | 0.41% | 10.9 | — | — | **+6.0 ms fixed pre-delay** (`master.rs:8`) + 14 libm PLT calls (`pow`, `log10`, `exp`, `asin`, `sin`) |
| `master::Compressor` (below thresh) | 67.5 | 0.32% | — | — | — | Still runs `log10`/`powf`/`asin`/`sin` |
| `master::Distant` (20 kHz open idle) | 13.7 | 0.07% | — | — | — | Runs full biquad even when `c = [1,0,0,0,0]` (`master.rs:116`) |
| **`climax::Climax` (default ON, 2× OS)** | 380.7 | **1.83%** | 48.1 | — | — | 406 scalar `f64` ops, 0 FMA, 6 NEON FP; all shelves+excite: `405.2 ns/smp` (**1.94% RT**) |
| **`verb::Verb` (1980s default room)** | 267.2 | **1.28%** | — | — | — | **Runs even when `V_WET == 0.0`** (`lib.rs:339-345`); Dubstep runs **4×** (= **~5.1% RT**!) |
| `verb::Verb` (1970s 2× decimated) | 155.7 | 0.75% | — | — | — | Half tank rate saves 42% |
| `verb::Verb` (NOW + shimmer) | 319.0 | 1.53% | — | — | — | 2× per-sample `sin()` in shimmer (`verb.rs:505`) |
| `verb::Verb` (Sanctuary mode 6) | 374.1 | 1.80% | — | — | — | Largest tank; 0 NEON, 106 bounds checks |
| **`tap::Taps` (1 tap)** | 14.2 | 0.07% | 0.3 | 11.4 | 52.9 | 512-pt **complex** FFT on real input |
| **`tap::Taps` (8 taps)** | 116.6 | 0.56% | 2.2 | **142.1** | 151.6 | **65× spike!** All taps fire in ONE block every 1024f |
| **`tap::Taps` (16 taps)** | 217.3 | 1.04% | 4.5 | **215.7** | 273.6 | **48× spike!** |
| **`tap::Taps` (32 taps)** | 422.8 | 2.03% | 9.1 | **388.6** | **475.3** | **52× spike!** (~1.0–1.5 ms on ARM64 big core!) |
| `wave` pluck ×1 (+ idle room!) | 365.7 | 1.76% | — | — | — | Includes ~267 ns/smp room verb even with `V_WET=0` |
| `wave` pluck ×8 / ×16 | 511.3 / 707.5 | 2.45% / 3.40% | — | — | — | ~27 ns/smp per pluck voice |
| **`wave` pad ×8 (unison + mod)** | **1620.5** | **7.78%** | **198.5** | — | **332.6** | `env_coefs` uncached `exp()` every 32f (`wave.rs:236`); `osc()` `powf`/`tan`/`sin`/`cos` |
| `wave` lead ×8 / bass ×8 / sub ×8 | 557 / 560 / 517 | 2.67% / 2.69% / 2.48% | — | — | 2421.5 | Per-sample `tanh`/`sin`/`tan`/`log10`/`powf` |
| `modal` (16 partials) ×1 / ×8 / ×16 / ×32 | 354 / 668 / 994 / 1445 | 1.7% / 3.2% / 4.8% / 6.9% | — | — | — | ~36 ns/smp per 16-partial voice (partially NEON-ized) |
| **`drums` (4 hits / 8 blocks)** | **1518.7** | **7.29%** | **197.9** | — | — | **`drums.rs:107` `ramp()` calls `f64::powf()` per sample** (up to 3×/sample/hit!) |
| `fields` (1 slot + 1 pad + room) | 635 (dly) / 658 (dst) / 911 (vrb) | 3.05% / 3.16% / 4.37% | — | — | — | `fields.rs:159,177-180` per-sample `tanh()` / `sin()` |
| `decks` 1× normal / 2.5× fast / 0.5× slow | 477 / 526 / 450 | 2.29% / 2.53% / 2.16% | — | — | — | Includes ~267 ns/smp room; 2.5× adds mip `log2`; 0.5× adds `powf` |
| `decks` isolator EQ / DJ filter | 494 / 567 | 2.37% / 2.72% | — | — | — | Per-block `tan`/`sincos`/`pow`/`log10` |
| **`decks` WSOLA pitch +5st** | **751.0** | **3.60%** | 70.9 | **300.8** | **542.0** | **7.6× spike** from scalar `best_offset()` (`deck.rs:647`) |
| **`decks` Keylock steady (1×)** | **738.0** | **3.54%** | 49.0 | **253.2** | **381.5** | Grain hop spikes; 60 bounds checks in `Keylock::grain` |
| **`decks` Keylock 1st-block prime** | — | — | — | — | **719.7** | **27.0% of 2667 µs budget on Xeon (~1.8–2.5 ms ARM64!)** — 4 grains computed in 1 block (`keylock.rs:140-147`) |
| **`decks` 4× Keylock simultaneous** | **2291.5** | **11.00%** | 179.2 | **762.0** | **972.2** | **28.6% `p99` on Xeon → ~72–100% `p99` ARM64 (XRUN)** |

**`deck_bench` Scaling (Host Measured):**
- Hand-spun decks: `1` = 5.0% RT | `12` = 12.1% | `24` = 20.0% | `32` = 25.5% (~0.65%/deck + ~4.3% fixed engine).
- Program/WSOLA re-pitched decks: `1` = 6.6% RT | `12` = 20.9% | `24` = 39.8% | `32` = 52.3% (~1.5%/deck).

**Offline / Sync-Thread Operations (`perf_audit.rs`, Host Measured):**
- **`Mips::build` (RUNS UNDER `sh.world.lock()` in `play.rs:401`!)**: 2 s = **11.40 ms**, 5 s = **29.59 ms**, 10 s = **59.58 ms**, **20 s = 118.84 ms** on Xeon (**~250–350 ms on ARM64!**).
- `onset::detect` (22 s stereo): `38.72 ms` (already off audio thread on web/Android).
- `CompiledPatch::compile` (pad, cold): `<0.01 ms`.

### 4.3 `Dubstep` (17.5% RT @ 128f Host) Millisecond Attribution
Every millisecond of `Dubstep`'s ~466 µs avg / ~795 µs `p99` at 128f is accounted for:
- **4× `Verb` instances** (room + 3 reverb fields): ~137 µs (**~5.1% RT**, ~29% of total CPU)
- **Drums** (kick, snare, clap, tom, rim, 2× hat, cymbal — per-sample `powf`): ~95–120 µs (**~3.6–4.5% RT**)
- **Wave synth + Modal** (sub, wobble, dark pad, riser, screech + 4 strings + glass bell pit): ~95–120 µs (**~3.6–4.5% RT**)
- **`Climax` (2× OS, ON)** + **`Compressor`** + **`Distant`**: ~64 µs (**~2.4% RT**)
- **3× delay + 1× dist fields**: ~25–30 µs (**~1.0% RT**)
- **`World::advance` (sim)**: ~27 µs (**~1.0% RT**, doubles to 2.15% at 64f)
- **`Taps` FFT**: ~25 µs avg (**~1.0% RT**), spiking **+200–300 µs** every 8th 128f block (primary driver of `p99 = 795 µs`)

---

### 4.4 Addendum: `glow-eq-trace` (`54f1530`) Dual-Rate `tap.rs` Audio-Thread A/B Benchmark

Branch `rig/orchestrator/glow-eq-trace` (commit `54f1530`) upgrades `cogs-dsp/src/tap.rs` to **48 bands (20 Hz–20 kHz)**, **`HOP = 512`** (every 4th 128-frame block = 93.75 Hz, 2× more frequent than `256dae7`'s `HOP = 1024`), and **two 512-point complex FFTs per live tap** (full-rate `ring_hi` + an 8×-decimated `ring_lo` behind a 3-biquad 6th-order `f64` Butterworth anti-aliasing filter run on every sample).

An apples-to-apples side-by-side benchmark (`rustc -C opt-level=3 -C panic=abort`, 2048 × 128-frame blocks @ 48 kHz = **2,666.7 µs** budget, same host core) comparing `256dae7` (**OLD**) vs `54f1530` (**NEW**) shows **total average audio-thread CPU increases by 5.1×–5.4×**, non-hop blocks slow down **3.4×–4.7×** (from the per-sample 6th-order Butterworth), and worst-case 32-tap hop spikes jump to **811.5 µs `p50` / 915.3 µs `p99` / 1,234.5 µs `max` on Xeon**:

| Tap Load (128f = 2667 µs @ 48 kHz) | Version | ns/smp (% RT avg) | Avg µs/blk | Non-Hop µs/blk | Hop `p50` µs (% budget) | `p99` µs (% budget) | Max µs | Ratio (NEW/OLD avg / hop) | Est. ARM64 Big Core Hop (2.5× / 3.5×) |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| **1 live tap** | OLD `256dae7` | 11.2 (0.05%) | 1.4 | 0.3 | 8.9 (0.33%) | 9.1 (0.34%) | 21.7 | — | 0.8% / 1.2% |
| | **NEW `54f1530`** | **59.4 (0.29%)** | **7.6** | **1.0** | **25.4 (0.95%)** | **36.8 (1.38%)** | 92.9 | **5.31× / 2.86×** | 2.4% / 3.3% |
| **4 live taps** | OLD `256dae7` | 44.5 (0.21%) | 5.7 | 1.1 | 35.1 (1.32%) | 45.5 (1.70%) | 88.9 | — | 3.3% / 4.6% |
| | **NEW `54f1530`** | **229.2 (1.10%)** | **29.3** | **4.0** | **100.7 (3.78%)** | **124.6 (4.67%)** | 150.9 | **5.15× / 2.87×** | 9.5% / 13.2% |
| **8 live taps** (Minimal/Capstan) | OLD `256dae7` | 91.2 (0.44%) | 11.7 | 2.2 | 70.1 (2.63%) | 97.1 (3.64%) | 173.1 | — | 6.6% / 9.2% |
| | **NEW `54f1530`** | **490.4 (2.35%)** | **62.8** | **8.0** | **207.8 (7.79%)** | **347.8 (13.0%)** | 522.4 | **5.38× / 2.96×** | 19.5% / 27.3% |
| **12 live taps** (Dubstep typical) | OLD `256dae7` | 130.8 (0.63%) | 16.7 | 3.3 | 105.3 (3.95%) | 125.5 (4.70%) | 169.3 | — | 9.9% / 13.8% |
| | **NEW `54f1530`** | **824.6 (3.96%)** | **105.6** | **12.0** | **310.2 (11.6%)** | **541.3 (20.3%)** | 724.4 | **6.30× / 2.95×** | **29.1% / 40.7%** |
| **16 live taps** (Dubstep peak) | OLD `256dae7` | 249.9 (1.20%) | 32.0 | 6.5 | 234.6 (8.80%) | 267.6 (10.0%) | 308.5 | — | 22.0% / 30.8% |
| | **NEW `54f1530`** | **960.8 (4.61%)** | **123.0** | **15.9** | **407.6 (15.3%)** | **661.9 (24.8%)** | 769.1 | **3.84× / 1.74×** | **38.2% / 53.5%** |
| **24 live taps** | OLD `256dae7` | 257.4 (1.24%) | 33.0 | 6.6 | 210.1 (7.88%) | 223.0 (8.36%) | 362.1 | — | 19.7% / 27.6% |
| | **NEW `54f1530`** | **1357.0 (6.51%)** | **173.7** | **24.0** | **609.2 (22.8%)** | **672.6 (25.2%)** | 931.4 | **5.27× / 2.90×** | **57.1% / 79.9%** |
| **32 live taps (WORST CASE)** | OLD `256dae7` | 350.1 (1.68%) | 44.8 | 9.0 | 284.6 (10.7%) | 319.0 (12.0%) | 506.0 | — | 26.7% / 37.4% |
| | **NEW `54f1530`** | **1879.1 (9.02%)** | **240.5** | **42.4** | **811.5 (30.4%)** | **915.3 (34.3%)** | **1234.5** | **5.37× / 2.85×** | **76.1% / 106.5% (XRUN!)** |
| **Silent-but-claimed (32 taps, <512 ms)** | OLD `256dae7` | 54.9 (0.26%) | 7.0 | 6.6 | 6.8 (0.25%) | 7.9 (0.30%) | 17.3 | — | 0.6% / 0.9% |
| | **NEW `54f1530`** | **213.2 (1.02%)** | **27.3** | **25.7** | **26.0 (0.97%)** | **64.8 (2.43%)** | 75.6 | **3.88× / 3.90×** | 2.4% / 3.4% |

**Why `54f1530` is a smartphone underrun blocker if kept on the audio thread:**
1. **32 live taps alone projects to 76%–107% of a 128f smartphone big-core block (`86%–120%` at `p99`)** — leaving zero headroom for synths, drums, decks, 4× verbs, Climax, or sim. Even realistic `Dubstep` (12–16 live taps) adds **+3.5–4.0% RT avg** and **+300–500 µs every 4th block** on Xeon (pushing `Dubstep` `p99` from ~30% → **~45–50% RT on Xeon** → **>110%–175% on a mid-range phone**).
2. **Per-sample 6th-order `f64` Butterworth runs on silent taps too (`tap.rs:162-182`):** For up to `QUIET_HOPS = 48` hops (**512 ms**) after a part goes silent (`s.touched == false`), `end_block` still feeds `0.0` through 3 `f64` biquads per sample (`32 × 128 × 3 = 12,288` `f64` biquad ticks/block = **25.7 µs/block = 1.02% RT** on pure silence!).
3. **ARM64 codegen (`54f1530` `tap.rs`):** `end_block` emits **0 NEON FP, 0 FMA, 60 scalar `f64` ops**, 5 bounds checks; `run_fft` emits **0 NEON FP, 0 FMA**, 5 bounds checks; `read_bands` calls `log10@plt` 48× per live tap (**1,536 `log10@plt` calls per hop** at 32 taps!).

**Concrete Levers for `54f1530` `tap.rs` (Ranked):**
1. **Run all tap analysis OFF the audio thread via a lock-free SPSC ring (Best / Primary Fix):**
   - Audio thread (`Taps::add`/`end_block`) only accumulates mono `blk[0..n]` for touched taps and writes `(touched_mask: u32, n: u16, samples: [f32; popcount * n])` into a pre-allocated lock-free ring (`rtrb`). Worst-case 32 taps = 16 KB/block (~6 MB/s, ~4–6 µs flat `memcpy`, **~0.2% RT, ZERO spikes**); typical 12 taps = ~2 µs.
   - Dedicated analysis/UI thread drains the ring and runs the 6th-order Butterworth + decimation + dual FFTs at **display cadence (60 Hz / 16.7 ms)** rather than 93.75 Hz (`HOP = 512`), publishing `TapOut` via triple-buffer/atomic swap.
   - When the phone screen is off, backgrounded (`PlaybackService`), or glow is off, an `AtomicBool` disables pushing to the ring (**0.0% audio CPU**).
2. **Pack BOTH real signals (`ring_hi` + `ring_lo`) into ONE 512-pt complex FFT (Free 2× FFT speedup, exact bit-for-bit math!):**
   - Since both `ring_hi` and `ring_lo` are real, load `re[j] = ring_hi[k] * win[k]` and `im[j] = ring_lo[k] * win[k]`, run **one** 512-pt complex FFT (`Z`), and unpack both spectra in `O(N/2)` via conjugate symmetry (`X_hi[k] = 0.5*(Z[k] + conj(Z[N-k]))`, `X_lo[k] = -0.5i*(Z[k] - conj(Z[N-k]))`). Cuts FFT work in **half** with zero quality loss (helps Web single-threaded AudioWorklet and native analysis thread alike!).
3. **Decouple low-band FFT cadence + stagger taps + fast `log2`:**
   - `ring_lo` only receives 64 new decimated samples per `HOP = 512` (87.5% overlap at 93.75 Hz!). Running the low-end FFT every 2nd–4th hop (`HOP_LO = 1024–2048` = 23–47 Hz) cuts low-end FFTs by **2×–4×**.
   - On single-threaded Web AudioWorklet (where off-thread analysis requires `SharedArrayBuffer`), stagger live taps across all 4 blocks of `HOP = 512` (max `TAPS/4` per block → **4× lower peak spike**) and replace 48× `log10@plt` with an IEEE-754 `f32` fast `log2` approximation (<0.05 dB error, invisible in 8-bit `RG8` glow).
4. **Skip silent taps in the Butterworth loop & convert filter to `f32` + FMA:**
   - Track `lp_active: bool` per slot: once `!s.touched` and all 6 filter states are flushed to `0.0` (takes ~1–2 blocks after silence, not 48 hops!), skip the 3-biquad filter loop completely (eliminates the **25.7 µs/block** silent waste). Converting `lp` from `f64` to `f32` with `.mul_add()` cuts active filter cost ~2× on ARM64.
5. **Cap simultaneously analysed taps on mobile (e.g., top 12–16 loudest parts):**
   - Evicting the quietest tap beyond 12–16 active sources bounds worst-case CPU by **2×–2.7×** with negligible visual difference on a smartphone screen.

## 5. ARM64 Codegen & Binary Audit (`aarch64-linux-android`, API 26, `--release`)

Disassembly of `target/aarch64-linux-android/release/examples/perf_audit` using NDK 26.1 `llvm-objdump`:

| ARM64 Function (`cogs_dsp::`) | Insns (Size) | NEON FP (`v*.2d/4s`) | Scalar `f64` / `f32` | FMA (`fmadd/s`) | Panic Bounds Checks | External `libm` / Alloc PLT Calls |
|---|---:|---:|---:|---:|---:|---|
| `wave::WaveSynth::process` | **5,937 (23.7 KB)** | 96 | **909** / 47 | **0** | **47** | `18× exp, 12× pow, 10× sin, 6× exp2, 5× sincos, 4× cos, 2× tanh, 2× tan, 1× log10` (**60 libm**) |
| `deck::Decks::process` | **3,487 (13.9 KB)** | 32 | **925** / 32 | **0** | 9 | `8× exp, 6× pow, 5× sincos, 5× tan, 3× log10, 2× exp2, 2× cos` (**31 libm**) |
| **`verb::Verb::tank`** | **2,219 (8.9 KB)** | **0** | **284** / 5 | **0** | **106** | **`6× hypot, 2× sin`** |
| `modal::Modal::process` | 1,878 (7.5 KB) | 42 | 14 / 47 | **0** | 22 | `free` (2× dead drop-glue from `mem::take(&mut self.vl)`) |
| `wave::osc` | 1,758 (7.0 KB) | 36 | **449** / 4 | **0** | 5 | `7× exp2, 4× exp, 4× pow, 4× tanh, 1× tan, 1× sin, 1× sincos` (**22 libm**) |
| `verb::Verb::retune` | 1,705 (6.8 KB) | 34 | 336 / 0 | **0** | 10 | `19× pow, 14× exp, 6× sincos, 1× exp2` (**40 libm**) |
| `Engine::process` (+ inlined `Fields`) | 1,676 (6.7 KB) | 14 | **201** / 22 | **0** | 18 | `6× exp, 6× tanh, 5× exp2, 2× sin, 1× pow` (**20 libm**) |
| **`keylock::Keylock::grain`** | 1,501 (6.0 KB) | **5** | 88 / 90 | **0** | **60** | `1× sincos` |
| **`climax::Climax::run`** | 1,127 (4.5 KB) | **6** | **406** / 0 | **0** | 2 | `6× pow, 5× sincos` |
| `drums::Drums::process` | 646 (2.6 KB) | 16 | 117 / 10 | **0** | 4 | **`3× pow` (per-sample!), `1× sin`** |
| `verb::Verb::process` | 600 (2.4 KB) | **0** | 104 / 2 | **0** | 21 | `3× exp` |
| `deck::Mips::build` | 534 (2.1 KB) | **0** | 46 / 0 | **0** | 2 | `10× malloc, 9× free, 8× memcpy, 2× cos, 1× sin` |
| **`master::Compressor::process`** | 426 (1.7 KB) | **0** | **91** / 0 | **0** | 5 | **`6× pow, 4× log10, 2× exp, 1× asin, 1× sin`** (**14 libm**) |
| `tap::Taps::end_block` | 402 (1.6 KB) | 12 | 19 / 15 | **0** | 6 | `2× log10` |
| `tap::Taps::end_block` (`54f1530` NEW) | 422 (1.7 KB) | **0** | **60** / 1 | **0** | 5 | `1× log10` (3-biquad `f64` LP per sample) |
| `tap::Taps::run_fft` + `read_bands` (`54f1530`) | 318 (1.3 KB) | 11 | 19 / 14 | **0** | 9 | `1× log10` (called 48×/tap = 1536×/hop) |
| `deck::best_offset` | 136 (0.5 KB) | **0** | 10 / 4 | **0** | 4 | (scalar correlation loop) |

### Key Codegen & Build Findings
1. **Zero FMA (`fmadd`/`fmla`) across the entire DSP binary:** Rust forbids FP contraction by default. Using explicit `.mul_add()` in biquads, FIRs, allpasses, FDN matrices, and oscillators unlocks single-cycle ARM64 `fmadd` / NEON `fmla`.
2. **Double-precision (`f64`) everywhere kills ARM64 NEON width & register pressure:** ARM64 NEON holds `4× f32` per 128-bit register (`2×` throughput vs `2× f64`, half the L1d cache traffic for delay lines/wavetables/FDNs). Signal paths in `Verb::tank`, `Climax`, `Fields`, `Keylock`, `Taps`, and `Wave` oscillators/filters should use `f32` (keeping `f64` only for phase accumulators and low-frequency biquad state where needed).
3. **106 panic bounds checks in `Verb::tank` & 60 in `Keylock::grain`:** Dynamic `Vec` lengths prevent LLVM from proving bounds or vectorizing. Power-of-2 ring buffers (`buf[idx & mask]`) and fixed-length slice assertions (`assert!(buf.len() >= N)` outside the loop) remove every check and unblock auto-vectorization.
4. **Massive I-cache pressure:** `WaveSynth::process` (23.7 KB) + `Decks::process` (13.9 KB) + `Verb::tank` (8.9 KB) + `Modal::process` (7.5 KB) + `wave::osc` (7.0 KB) = **>61 KB** of hot code — exceeding a 32 KB or 64 KB ARM64 L1i cache on every single 128-frame block. Splitting cold setup/note-on/retune branches (`#[cold]`) out of inner render loops will noticeably cut L1i misses.
5. **Suboptimal Release/Platform Build Flags:**
   - `Cargo.toml:10-15`: `[profile.release]` uses `lto = "thin"` and `codegen-units = 4`. Switching Android/worklet release builds to `lto = "fat"`, `codegen-units = 1` improves cross-crate inlining and shrinks hot code.
   - `web/build.sh:10`: builds `cogs-worklet` without `RUSTFLAGS="-C target-feature=+simd128"`. Wasm SIMD128 has been universally supported in Chrome/Safari/Firefox since 2023.
   - `build-android.sh`: targets baseline `arm64-v8a` with no `-C target-feature=+crc,+rcpc` or PGO; acceptable for wide compat, so explicit `.mul_add()` + `f32x4` / `std::arch::aarch64` NEON intrinsics in `Verb::tank`, `best_offset`, and `Climax` are the highest-leverage portable path.
   - **No hardware FTZ/DAZ anywhere:** Neither `aaudio.rs` nor `cogs-dsp` sets ARM64 `FPCR.FZ` (bit 24) or x86_64 `MXCSR.FTZ|DAZ`. Quiet decaying IIR filters / reverb tails / envelopes risk subnormal traps (up to 10–100× slowdown on older ARM/x86 cores).

---

## 6. Real-Time Safety, Lock Contention & Threading Audit

### 6.1 Lock Contention Measurements (`app_perf_audit.rs`, Host Measured)

| Operation (ALL hold `sh.world.lock()`!) | Minimal & Dub House | Capstan | Dubstep | Frequency / Trigger | Exact Location |
|---|---:|---:|---:|---|---|
| `Stage::show` (entire UI frame!) | p50 `106 µs` / p99 `137 µs` | p50 `368 µs` / p99 `583 µs` | p50 `309 µs` / p99 `401 µs` | **60–120×/sec** (even when paused!) | `cogs-app/src/ui.rs:156-172` |
| `Stage::show` + Deck Sheet open | p50 `281 µs` / p99 `327 µs` | — | — | **60–120×/sec** | `cogs-app/src/ui.rs:156-172` |
| `Sync::step` (JSON stringifies space+climax+all fields + `dv.clone()`) | p50 `12.7 µs` / max `44.9 µs` | p50 `25.6 µs` / max `93.2 µs` | p50 `22.5 µs` / max `64.6 µs` | Every 20 ms (50 Hz) | `cogs-app/src/play.rs:326-430` |
| `World::to_string` (`save_world`) | `246 µs` | `908 µs` | `762 µs` | After edits | `cogs-app/src/ui.rs:132` |
| `Edits::commit` (undo snapshot) | `270 µs` | **`1,003 µs`** | `778 µs` | After drag release | `cogs-app/src/stage/mod.rs:473` |
| **`Mips::build` inside `Sync::step`** | **11.4 ms (2 s) – 118.8 ms (20 s)** | **11.4 – 118.8 ms** | **11.4 – 118.8 ms** | Whenever a deck sample loads or loop range changes! | **`cogs-app/src/play.rs:401`** |

*Note: On a mid-range ARM64 phone, `aaudio.rs:282` itself notes `Stage::show` already holds `sh.world.lock()` for **15–20 ms** (and `Mips::build` on a 20 s sample will hold it for **~250–350 ms**!), starving `Render::block`'s `try_lock()` and forcing the entire `24 ms / 48 ms` lookahead design.*

### 6.2 Complete Real-Time Safety Violation Inventory

| # | Severity | Issue | Exact Location | Impact & Fix |
|---:|---|---|---|---|
| **RT-1** | **CRITICAL** | **`Mips::build` runs while holding `sh.world.lock()`** | `cogs-app/src/play.rs:326,401` | Blocks `Render::block` + UI for **11–119 ms Xeon (~250–350 ms ARM64)**. **Fix:** Drop lock before building `Mips`, or compute `Mips` on sample-load worker thread and swap via `Arc`. |
| **RT-2** | **HIGH** | **`Decks::retire` drops `Arc<Mips>` (6–20 MB) & `Arc<Vec<Onset>>` on the audio thread** | `cogs-dsp/src/deck.rs:234-236` | Only `s.sample` is pushed to `retired_samples`; `s.mips` and `s.onsets` are dropped right there on the RT thread when `Sync` evicts them (`play.rs:404`). **Fix:** Retire the whole `DeckSet` (or `(Arc<Sample>, Option<Arc<Mips>>, Option<Arc<Vec<Onset>>>)`) to the non-RT reaper ring. |
| **RT-3** | **HIGH** | **`Render::block` drops `Arc<Sample>` directly on the audio thread** | `cogs-app/src/play.rs:648` | `for _ in self.engine.retired_samples() {}` drops the `Arc<Sample>` inside `Render::block`! If `unload` (`ui.rs:126`) or `add_sample_with` removed/replaced it from `sh.samples`, `refcount` hits 0 and calls `free()` (multi-MB `munmap`) on the audio thread. **Fix:** Push retired samples/mips into a lock-free `rtrb` channel drained by `Sync`. |
| **RT-4** | **HIGH** | **`sh.world.lock()` held across entire `Stage::show`, `Edits::commit`, `save_world`, and `Sync::step`** | `ui.rs:132,156-172`, `stage/mod.rs:473`, `play.rs:326-430` | Causes `try_lock` misses → catch-up bursts (`owed_max_us`) and dictates 24–48 ms `lookahead`. **Fix:** Give the audio/render thread its own `World` (same architecture `link.rs` already uses for Web!), applying atomic/SPSC edit commands from UI; render UI from a read-only snapshot or `Arc`-swapped view state. |
| **RT-5** | **MED** | **`Render::block` calls `sh.world.try_lock()` per `Ctl::Motion`/`DeckMotion`/`DeckPos` event** | `cogs-app/src/play.rs:554,560,566` | Acquires mutex N extra times per block and silently falls back to `f64::NAN` → `f0` timing jitter on miss. **Fix:** Use `self.sim_at_horizon` (already cached on `Render`!). |
| **RT-6** | **MED** | **Heap allocations in `cogs-sim` on audio thread (`World::advance`)** | `cogs-sim/src/pit.rs:184`, `cogs-sim/src/probe.rs:246` | `self.pits[pi].notes.clone()` allocates whenever a pit's ball bag empties; `pr.tab.extend(...)` allocates on first refresh/edit. **Fix:** Pre-allocated reusable `Vec` / fixed-capacity ring inside `Pit` and `Probe`. |
| **RT-7** | **MED** | **Per-block `Arc` atomic refcount churn** | `cogs-dsp/src/deck.rs:315`, `cogs-app/src/play.rs:597` | `d.set.clone()` executes 6 atomic `fetch_add`/`fetch_sub` ops per deck per 128f block; `self.sh.clone()` runs every block. **Fix:** Borrow `d.set` via split struct borrows; borrow `self.sh` instead of cloning. |
| **RT-8** | **MED** | **AAudio `on_data` RT callback overhead & futex ordering** | `cogs-app/src/aaudio.rs:273-275,327-334,421-467` | `on_data` runs 4× `clock_gettime`, `sched_getcpu`, `AAudioStream_getTimestamp`, `AAudioStream_getXRunCount`, `AAudioStream_setBufferSizeInFrames`, and `SYS_futex(FUTEX_WAKE_PRIVATE)` inside the `SCHED_FIFO` callback. Futex `seq`/`sleeping` uses `Relaxed` ordering on weakly ordered ARM64. **Fix:** Use `Release`/`Acquire` (or `SeqCst`) on `seq`/`sleeping`; rate-limit `getTimestamp`/`getXRunCount`/`sched_getcpu` to once every 8–16 callbacks; move `setBufferSizeInFrames` off the callback or gate strictly on xrun delta. |
| **RT-9** | **LOW–MED** | **ADPF `APerformanceHint` session leak & no API <33 / thermal support** | `cogs-app/src/aaudio.rs:298-322`, `MainActivity.kt` | `Hint` never calls `APerformanceHint_closeSession` or `dlclose` (leaks on every BT/headphone route switch), never updates `target_ns` if chunk/mode changes, and `render_thread` runs `SCHED_OTHER` nice `-19` (vs AAudio callback's `SCHED_FIFO`). No `window.setSustainedPerformanceMode(true)` or `PowerManager` thermal listener in `MainActivity.kt`. **Fix:** Implement `Drop` for `Hint`; add big-core affinity fallback on API <33; once DSP is lock-free & spike-free, consider direct callback mode (`o.direct`) or 1-burst ring. |
| **RT-10** | **MED** | **`Sync::step` serializes `space`, `climax`, and every `field` to JSON strings every 20 ms just to diff** | `cogs-app/src/play.rs:342-351,386` | `serde_json::to_string` + heap allocs 50×/sec under `sh.world.lock()`. **Fix:** Compare monotonic `ver: u64` revision counters on `Space`, `Climax`, `Field`, and `Deck` (just like `Voice::ver` already does!). |

### 6.3 Simulation Topology Rebuild (`cogs-sim/src/sim.rs`)
In `cogs-sim/src/sim.rs:207-255`, `World::advance()` clears and rebuilds `sc.pairs`, `sc.plucks`, `sc.reads`, and `pit_reach` **from scratch on every audio block**, even though cog/arm/pad/reader/string/pit topology only changes on user edits.
- **Measured impact (`block_cost`):**
  - `Capstan` sim: **40.6 ms/s @ 64f** → `19.6 ms/s @ 128f` → `13.5 ms/s @ 192f` → **7.9 ms/s @ 960f** (**5.1× overhead** at 64f).
  - `Minimal` sim: **8.8 ms/s @ 64f** → **1.0 ms/s @ 960f** (**8.8× overhead**).
  - `Dubstep` sim: **21.5 ms/s @ 64f** → **4.0 ms/s @ 960f** (**5.4× overhead**).
- **Fix:** Cache `pairs`, `plucks`, `reads`, and `pit_reach` behind a `topology_ver: u64` invalidated only on structural edits. Unblocks 64–96 frame AAudio fast-path chunks with <2 ms/s sim cost.

---

## 7. UI, GPU Glow & Web AudioWorklet Audit

### 7.1 Headless UI & Tessellation CPU (`app_perf_audit.rs`, 1080×2340 @ `ppp = 3`, Host Measured)

| Scenario | `Stage::show` (`p50` / `p99`) | `egui` Tessellation | Shapes / Vertices / Triangles | `repaint_0ms` (out of 60 frames) |
|---|---:|---:|---:|---:|
| Minimal & Dub House (playing) | `106 µs` / `137 µs` | `310 µs` | 691 / 23,022 / 33,498 | 60 / 60 |
| Minimal + Deck Sheet open | `281 µs` / `327 µs` | `640 µs` | 1,946 / 37,014 / 51,325 | 60 / 60 |
| Capstan (playing) | `368 µs` / `583 µs` | **`1,243 µs`** | 3,767 / 65,484 / **91,359** | 60 / 60 |
| Dubstep (playing) | `309 µs` / `401 µs` | **`1,032 µs`** | 3,458 / 59,081 / **82,346** | 60 / 60 |
| **Capstan (PAUSED, idle!)** | **`382 µs` / `591 µs`** | **`1,198 µs`** | **3,756 / 63,780 / 88,803** | **60 / 60 (BUG!)** |

**Key UI Findings:**
1. **Unconditional `ui.ctx().request_repaint()` at `cogs-app/src/stage/mod.rs:477`:** Even when paused and completely idle, Cogs rebuilds and tessellates **88,803 triangles every single frame at 60–120 Hz** (burning ~4–5 ms CPU/frame on a mid-range phone + full GPU glow passes + holding `sh.world.lock()` 60–120×/sec!). **Fix:** Only call `request_repaint()` when playing, animating glow/decay, dragging, or showing active meters; cap 120 Hz Android displays to 60 Hz (`Surface.setFrameRate`) or 30 Hz when audio CPU exceeds 50%.
2. **91k triangles/frame on Capstan:** Caching static cog tooth polygons / gear meshes per `(n_teeth, radius)` or reducing stroke tessellation segments on small gears cuts tessellation CPU (`1.24 ms` Xeon → ~3–4 ms ARM64) by **2×–3×**.

### 7.2 Glow GPU & Shader Waste (`stage/glow.rs`, `emit.frag`, `comp.frag`)
On mid-range smartphone GPUs (Adreno 619 / Mali-G57–G68), fragment-shader memory bandwidth heats the shared SoC die and thermally throttles the audio CPU core within minutes. Direct code audit found four high-impact GPU wastes:
1. **Dead full-screen 16-tap cubic B-spline RGBA16F pass (`stage/glow.rs:732,748` + `stage/glow/comp.frag:15`):** `glow.rs:732` runs `self.map_into(gl, self.tg[self.cur].tex, self.sc[1].fbo, w, h, a, b, true, 24.)` (a full-resolution 16-tap bicubic RGBA16F resample) solely to bind `u_trail` on texture unit 1 — **and `comp.frag` declares `uniform sampler2D u_trail;` on line 15 and NEVER READS IT!** Deleting line 732 saves an entire full-screen 16-tap RGBA16F pass and one full-res RGBA16F framebuffer (`sc[1]`).
2. **Per-frame texture reallocation (`stage/glow.rs:663`):** Calls `gl.tex_image_2d(...)` every single frame to upload the `24 × 32` `RG8` band texture instead of allocating once and calling `gl.tex_sub_image_2d(...)`, triggering driver shadow-buffer allocation/sync stalls on Adreno/Mali.
3. **~35 `gl.get_uniform_location` string lookups every frame (`stage/glow.rs:449-452,564-568,672,701-705,747-753`):** Should be cached once at shader link time.
4. **Heavy per-pixel inner loops (`emit.frag:42-75`, `comp.frag:52-66`):**
   - `emit.frag:50-54` executes **3 `texture(u_bands, ...)` fetches + 3 `pow()` + `exp()` for all `u_n` sources at EVERY pixel BEFORE distance culling**! Worse, `wl`, `wm`, `wh` (and `lvl`) are **source constants** invariant across all pixels — precomputing them on the CPU into a 1D uniform array eliminates `3× u_n` texture fetches and `4× u_n` `pow()` calls per pixel, and adding `if (dist > R * 6.0) continue;` skips >90% of pixels.
   - `comp.frag:52-66` runs a 32-source loop with `texture(u_bands)`, `pow()`, and `2× exp()` at **full native phone resolution (1080×2400 = 2.6M pixels)** — adding a bounding-radius early-out (`if (abs(d - r) > band) continue;`) before `texture()`/`pow()`/`exp()` eliminates >95% of fragment math.

### 7.3 Web AudioWorklet (`cogs-app/src/link.rs` + `web/worklet.js`, Host Measured)

| World (128f = 2667 µs budget) | `apply_world` | Normal Quantum (`p50` / `max`) | 8th Quantum w/ Outbox (`p50` / `max`) | Outbox JSON Size (every 21.3 ms!) | Bandwidth on Audio Thread |
|---|---:|---:|---:|---:|---:|
| Minimal & Dub House | `0.36 ms` | `294 µs` / `558 µs` | `386 µs` / `684 µs` | 635 B | 30 KB/s |
| **Capstan** | **`3.20 ms`** | `373 µs` / `624 µs` | **`662 µs` / `1,179 µs`** | **68,875 B (68.9 KB!)** | **3.23 MB/s** |
| **Dubstep** | **`2.20 ms`** | `338 µs` / `599 µs` | **`579 µs` / `1,351 µs`** | **54,203 B (54.2 KB!)** | **2.54 MB/s** |

**Web-Specific Bottlenecks:**
1. **69 KB JSON state dump every 8 quanta on the AudioWorklet thread (`link.rs:147-260`, `web/worklet.js:29`):** Serializes full world/meter/tap state to JSON (`+290–550 µs` on Xeon; **>1.5 ms in Wasm**), copies via `.slice()`, and `postMessage`s it every 21.3 ms. **Fix:** Pack meters, angles, active triggers, and 24-band taps into a compact fixed binary `Float32Array` buffer (~2–4 KB, zero JSON, transferable or `SharedArrayBuffer` when COOP/COEP available).
2. **`apply_world` parses full JSON on the AudioWorklet thread (`link.rs:64,93`):** `2.2–3.2 ms` on native Xeon (**~6–10 ms in Wasm = guaranteed audio dropout** on preset load/undo). **Fix:** Send incremental binary/small-JSON edit commands instead of full world snapshots during live editing.
3. **`web/build.sh` omits `-C target-feature=+simd128`** for `cogs-worklet`, leaving ~2×–3× Wasm SIMD throughput unused.
4. **`web/worklet.js:27`** allocates 2× `new Float32Array(m, pl, 128)` per quantum (750 JS objects/sec); caching views (recreated only when `m !== this.buf`) eliminates AudioWorklet GC pressure.

---

## 8. Suggested Order of Work (Small Independent Steps)

Each step is self-contained, testable independently, and ships measurable latency, CPU, or stability gains immediately.

| Step | Scope & Files | Verification Benchmark / Check | Expected Measured Delta |
|---:|---|---|---|
| **1. Fix Deck Double-Lookahead** | `cogs-sim/src/deck.rs:48,371-375`, `cogs-app/src/play.rs:599-605` | Unit test verifying `DeckTouch` schedules at `f0 + TOUCH_AHEAD` (not `horizon + TOUCH_AHEAD`); interactive scratch test | **−24 ms (fast) / −48 ms (normal)** deck touch latency immediately |
| **2. Quick RT-Safety & Hygiene Pass** | `cogs-dsp/src/deck.rs:234-236` (retire `mips`/`onsets`), `play.rs:648` (reap samples off RT thread), `play.rs:554-567` (use `sim_at_horizon`), `pit.rs:184`, `probe.rs:246`, `aaudio.rs:273-334` (`Release`/`Acquire` + `Hint::drop` + FTZ/DAZ) | `cargo test --workspace`; RT-alloc audit (zero `free`/`malloc` in `Render::block` during sample unload + pit bag refill); AAudio route-switch soak | Eliminates multi-MB audio-thread `free()` glitches & denormal spikes |
| **3. Eliminate Per-Sample `powf`/`tanh` & `Master` 6 ms Pre-Delay** | `cogs-dsp/src/drums.rs:107`, `cogs-dsp/src/master.rs:8,58-100`, `cogs-dsp/src/fields.rs:159,177-180`, `cogs-dsp/src/lib.rs:339-345` (`V_WET == 0` bypass) | `perf_audit` before/after + golden audio parity diff (`RMS`/`max diff` check) | **−6.0 ms** fixed latency; Drums **7.3% → ~1.5% RT** Xeon; `-1.28% RT` when room dry |
| **4. Eliminate Deterministic Spike Storms (`Taps` off-thread + `Keylock` + `WSOLA`)** | `cogs-dsp/src/tap.rs` (move analysis off audio thread via lock-free SPSC ring at 60 Hz before/with `54f1530`; for Web: pack `ring_hi+i*ring_lo` into 1 FFT, stagger, skip silent LP, cap 12–16), `keylock.rs:140-147` (1 grain/block prime), `deck.rs:647` (`f32x4`/NEON `best_offset`) | `perf_audit` + `tap` A/B bench (`32 live`: `915 µs → <6 µs` on audio thread), `keylock prime`, `keylock x4`, `wsola`; `app_perf_audit` `Dubstep` `p99` | Audio-thread `Taps` 32 spike **915 µs (`54f1530`) / 475 µs (old) → ~5 µs flat (0% screen off)**; Keylock prime **720 µs → ~180 µs**; `Dubstep` `p99` **−25% to −40%** |
| **5. Vectorize & Modernize `Verb::tank`, `Wave`, and `Climax`** | `cogs-dsp/src/verb.rs:412-505` (pow2 masks, `f32`+NEON+`.mul_add()`, Newton renorm), `cogs-dsp/src/wave.rs:236,577-969` (cache `env_coefs`, guard `tan`, fast approx), `cogs-dsp/src/climax.rs` (`f32`/FMA) | `perf_audit` + `block_cost` + ARM64 `llvm-objdump` check (0 panics in `Verb::tank`, FMA & NEON FP > 0) | `Dubstep` avg **17.5% → ~9–10% RT** Xeon (**~25% ARM64 big core**); `pad x8` **7.8% → ~2.5% RT** |
| **6. Stop Idle 60 Hz UI Burn & Fix Glow GPU Waste** | `stage/mod.rs:477` (demand-driven repaint), `stage/glow.rs:663,732,748` (delete dead `u_trail` pass, `tex_sub_image_2d`, cache uniform locs), `emit.frag:42-62` & `comp.frag:52-66` (CPU precompute + distance cull) | `app_perf_audit` paused UI (`repaint_0ms = 0/60`); Android GPU frame-time / Perfetto / thermal soak | **0% idle UI/GPU burn**; ~40–60% lower Glow fragment bandwidth (stops SoC thermal throttling) |
| **7. Cache `World::advance` Topology & Decouple `sh.world.lock()`** | `cogs-sim/src/sim.rs:207-255` (`topology_ver` cache); `cogs-app/src/play.rs` (move `Mips::build` off lock, version-counter diffing, SPSC edit queue to audio-owned `World`); `aaudio.rs:284` (cut `lookahead` 24/48 ms → 2–4 ms, shrink ring) | `block_cost` 64f (`Capstan` sim 40.6 → <4 ms/s); `app_perf_audit` lock-free audio thread; Android `aaudio::bench()` | **−20 to −44 ms** latency; **zero** UI/Mips lock stalls on audio thread |
| **8. Web AudioWorklet Binary Outbox + Build/Platform Tuning** | `cogs-app/src/link.rs` + `web/worklet.js` (binary `Float32Array` state, cached views); `web/build.sh` (`+simd128`); `Cargo.toml` (`lto="fat"`, `codegen-units=1` profile); `MainActivity.kt` (`setSustainedPerformanceMode`, thermal listener, `setFrameRate`) | `app_perf_audit` Web AudioSide 8th-q (`68.9 KB → <4 KB`, `max <0.5 ms`); ARM64 APK size & `aaudio::bench()` | Web 8th-q spikes **−60%**; Android sustained thermal & **~10–15%** codegen gain |

---

## 9. Reproducing the Benchmarks

All host benchmarks added in this audit are reproducible from `cogs-rs/`:

```sh
# 1. DSP microbenchmarks (master, climax, verb, taps, wave, modal, drums, fields, decks, WSOLA, keylock, Mips, onset)
cargo run --release -p cogs-dsp --example perf_audit

# 2. Full app/engine/lock/web-worklet/headless-UI benchmarks across all 3 shipped worlds
cargo run --release -p cogs-app --example app_perf_audit

# 3. Existing full-world & deck scaling benchmarks
cargo run --release -p cogs-app --example block_cost
cargo run --release -p cogs-dsp --example deck_bench

# 4. ARM64 Android codegen inspection
export ANDROID_NDK_HOME=/srv/rig/android-sdk/ndk/26.1.10909125
cargo ndk -t arm64-v8a --platform 26 build --release -p cogs-dsp --example perf_audit
```
