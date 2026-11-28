# Cogs Whole-App & Real-Time Audio Performance Audit

**Target:** Lowest-latency, glitch-free real-time audio **and** smooth, cool, low-memory UI/rendering on mid-range Android ARM64 smartphones (plus desktop & web).
**Repo / Base Commit:** `cogs-rs` @ `256dae7` (branch `rig/orchestrator/perf-audio-audit`; `glow-eq-trace` `54f1530` evaluated in scratch without merging)
**Date:** 2026-11-28

---

## 1. Executive Summary & Combined Top 15 Ranked Levers (Audio + Whole App)

Across the whole app, Cogs's smartphone bottlenecks fall into four tightly coupled failure modes:
1. **Lock-coupled latency & stalls:** A single global `Mutex<World>` (`sh.world.lock()`) held across `Stage::show` (1–15 ms on phone), `Sync::step`, `Edits::commit`, `save_world`, and **`Mips::build` (11–119 ms Xeon / ~250–350 ms ARM64)** forces AAudio `lookahead` to **24–48 ms** + a **10 ms render ring**, while a **deck touch double-lookahead bug** adds another **25 ms** on top of `horizon` and master `Compressor` adds **6 ms `PRE_DELAY`** — yielding **~81–106 ms (fast) / ~147–187 ms (normal)** deck touch-to-sound latency.
2. **Audio-thread CPU & deterministic spikes:** On Xeon (`--release`, 48 kHz, 128f), `Dubstep` runs at **17.5% RT avg / 29.8% `p99`** (~61% avg / ~104% `p99` on a thermally throttled mid-range ARM64 big core). ARM64 disassembly proves **0 FMA across `cogs-dsp`**, **0 NEON FP** in `Verb::tank` (4× instances in Dubstep, **106 panic bounds checks**), `Compressor`, and `best_offset`, plus **>150 libm PLT calls** (`pow`, `exp`, `log10`, `sin`, `tan`, `tanh`, `hypot`). Merging `glow-eq-trace` (`54f1530`) on the audio thread would add up to **+9.02% RT avg / +915 µs `p99` Xeon** (32 live taps) unless moved off-thread (being done separately on `rig/orchestrator/glow-eq-trace`).
3. **UI frame jank, thermal throttling & memory growth:** Unconditional `request_repaint()` (`stage/mod.rs:477`) redraws and tessellates **89k triangles at 60–120 fps even when paused/idle**; `Capstan + Panel` tessellates **117k triangles (`1.88 ms` Xeon → ~5–7 ms ARM64 CPU)**; `stage/deck.rs` draws **1,260+ extra per-pixel `Shape::LineSegment`s** every frame and linearly scans `Peaks::fine` (up to 4 MB); `stage/glow.rs` executes a dead full-res 16-tap RGBA16F `u_trail` pass (`sc[1]`) unread by `comp.frag`; and `stage/edits.rs` keeps up to **500 full `serde_json::Value` ASTs (~150–250 MB heap)** over a long session.
4. **Web main-thread & worklet churn:** The AudioWorklet serializes **54–69 KB of JSON every 21.3 ms (3.2 MB/s)**, which `cogs-web.js` + `web.rs` **`JSON.parse` TWICE on the main thread**, while `web.rs:159` runs a full `world_sig()` serialization every 150 ms even when idle, and `web/build.sh` omits `-C target-feature=+simd128`.

### Combined Top 15 Levers (Ranked Across Audio, UI, Sim, Memory, Android & Web)

| Rank | Domain | Lever | Exact Location(s) | Expected Gain (Latency / CPU / Jank / RAM) | Effort | Risk | Basis |
|---:|---|---|---|---|---|---|---|
| **1** | **Audio / Arch** | **Decouple `sh.world.lock()` from audio path; evict `Mips::build` & JSON diffing from lock; trim AAudio `lookahead` & ring** | `play.rs:326-430,554-632`, `ui.rs:132,156-175`, `aaudio.rs:284,289,360` | **Eliminates 11–119 ms Xeon (~250–350 ms ARM64) `Mips::build` lock stalls** & 1–15 ms UI stalls; enables cutting AAudio `lookahead` **24/48 ms → 2–4 ms** (**−20 to −44 ms** latency, major XRUN fix) | **L** | Med | **Measured** lock stalls & `Mips::build`; **Est.** ARM64 |
| **2** | **Audio / Latency** | **Fix Deck Touch double-lookahead bug** | `cogs-sim/src/deck.rs:48,371-375`, `play.rs:599-605` | **−24 ms (fast) / −48 ms (normal) deck touch latency immediately** (stops double-counting `horizon` + `TOUCH_AHEAD`, keeping only a small measured jitter margin) | **S** | Low | **Measured** exact frame formula |
| **3** | **Audio / Glow*** | **Move Glow `Taps` analysis off audio thread (lock-free SPSC ring at 60 Hz)** *(owned by `agent_76a976b9` on `glow-eq-trace`; merge at end)* | `cogs-dsp/src/tap.rs` (`54f1530`), `cogs-app/src/glow.rs` | **Eliminates up to 9.02% RT avg / 915 µs `p99` Xeon (~2.3–3.2 ms ARM64 = XRUN)** on 32 live taps (`54f1530`) and 475 µs spikes on `256dae7` → **~5 µs flat on audio thread, 0% screen off** | **M** | Low | **Measured** A/B bench `256dae7` vs `54f1530` |
| **4** | **UI / Thermal** | **Demand-driven repaint policy (stop 60/120 Hz redraw when paused/idle/backgrounded/screen off)** | `stage/mod.rs:477`, `ui.rs:140-260`, `android.rs`, `MainActivity.kt` | **−100% idle UI CPU (`1.4 ms` Xeon / ~4–5 ms ARM64, 89k tris) & GPU burn** when paused/idle/backgrounded; prevents SoC thermal throttling of audio big core | **S** | Low | **Measured** (`repaint=60/60` on paused Capstan) |
| **5** | **Audio / DSP** | **Optimize `Verb::tank` (`f32`/FMA/pow2 masks, Newton renorm) + bypass `room` when `V_WET == 0`** | `cogs-dsp/src/verb.rs:412-505`, `cogs-dsp/src/lib.rs:339-345` | **−3.5% to −4.0% RT Xeon (~−9% to −12% ARM64)** on `Dubstep` (4× simultaneous `Verb`s): removes **106** panic bounds checks, `6× hypot@plt`, adds `.mul_add()` FMA & `f32` vectorization | **M** | Low–Med | **Measured** (4×267 ns/smp = 5.1% RT; ARM64 disasm) |
| **6** | **Audio / DSP** | **Replace per-sample libm (`powf`/`exp`/`sin`/`tanh`) in `Drums`, `WaveSynth`, `Fields`, and `Climax`** | `drums.rs:107`, `wave.rs:236,577-969`, `fields.rs:159,177-180`, `climax.rs` | **−4% to −7% RT Xeon (~−12% to −20% ARM64)**: Drums **7.3% → ~1.5% RT**, Pad×8 **7.8% → ~2.5–3% RT**, Climax **1.9% → ~0.9% RT** | **M** | Low–Med | **Measured** (`perf_audit` + ARM64 `82` libm PLT calls) |
| **7** | **Audio / Latency** | **Master `Compressor` 6 ms `PRE_DELAY` + 14 libm PLT calls/sample** | `cogs-dsp/src/master.rs:8,58-100` | **−6.0 ms fixed audio latency** (or configurable 0 ms / 1.5 ms mode) + **−0.35% RT Xeon (~−1% ARM64)** | **S** | Low–Med (peak feel) | **Measured** (6.0 ms const, 86 ns/smp, 14 PLT calls) |
| **8** | **Audio / Spikes** | **Eliminate `Keylock` 1st-block 4-grain prime spike & vectorize WSOLA `best_offset`** | `keylock.rs:140-147`, `deck.rs:647` | Cuts Keylock 1st-block spike **720 µs → ~180 µs Xeon (~2.5 ms → ~0.5 ms ARM64)**; **~3–4×** faster WSOLA `best_offset` (cuts 7.6× spike) | **S–M** | Low | **Measured** (720 µs prime, 301 µs WSOLA p99) |
| **9** | **Audio / RT-Safe** | **Fix audio-thread `Arc` drops/allocs + hardware FTZ/DAZ + AAudio callback/ADPF cleanup** | `deck.rs:234-236`, `play.rs:554-567,648`, `pit.rs:184`, `probe.rs:246`, `aaudio.rs:273-467` | Eliminates multi-MB `Arc<Mips>`/`Arc<Sample>` `free()` glitches on RT thread, denormal traps (`FPCR.FZ`/`MXCSR`), `Hint` ADPF session leaks, and redundant callback syscalls | **S** | Low | **Measured** source & ARM64 binary audit |
| **10** | **UI / Deck & Draw** | **Batch/pyramid `stage/deck.rs` waveforms + viewport-cull & lighten `stage/draw.rs` + zero-alloc `Icons::get`** | `stage/deck.rs:58-66,520-534,1283-1289`, `stage/draw.rs`, `stage/pen.rs:120-191`, `stage/icons.rs:247` | Cuts Deck Sheet overhead (**+1,260 shapes / +416 µs tess Xeon** → single batched `Mesh` + mip pyramid for `Peaks::fine`); cuts `Capstan` **91k tris / 1.27 ms tess** via frustum culling & batched tooth/dash paths; removes per-frame `String` allocs in `Icons::get` | **M** | Low | **Measured** (`app_perf_audit` Deck Sheet 51k tris, Capstan 91k–117k tris) |
| **11** | **Sim** | **Cache `World::advance` topology (`pairs`/`plucks`/`reads`/`pit_reach`) behind `topology_ver`** | `cogs-sim/src/sim.rs:207-255` | **5×–8× faster sim at small blocks (64–128f)**: `Capstan` sim **40.6 ms/s (64f) / 19.6 ms/s (128f) → ~2–4 ms/s**, unblocking 64–96f low-latency bursts | **M** | Low | **Measured** (`block_cost` 64f vs 960f) |
| **12** | **Web** | **Binary/compact AudioWorklet outbox + kill double `JSON.parse` & 150 ms `world_sig` polling + `+simd128`** | `link.rs:147-260`, `web/worklet.js:27-29`, `web/cogs-web.js:41-46`, `web.rs:124-161`, `web/build.sh` | Cuts 8th-quantum worklet spikes **1.61 ms (68.9 KB JSON = 3.2 MB/s) → <0.45 ms**; eliminates double 69 KB main-thread `JSON.parse` + idle 1.1 ms `world_sig` polling; enables Wasm SIMD128 | **M** | Low | **Measured** (`app_perf_audit` Web AudioSide 68.9 KB outbox, `world_sig` 1.12 ms) |
| **13** | **Memory / Load** | **Compact `Edits` undo snapshots (compact string vs `serde_json::Value` AST) + pre-reserve `sample::decode`/`pcmChunk` + fix `web.rs` `FINE` peak copy** | `stage/edits.rs:14-41`, `sample.rs:25-39`, `android.rs:84-103`, `web.rs:55-60` | Cuts long-session undo RAM **~150–250 MB → ~20 MB** (**~8–10×**); halves sample-decode transient peak RAM (~240 MB → ~120 MB) & eliminates thousands of per-chunk `vec![0i16]` JNI allocs | **S** | Low | **Measured** (`Capstan` 43 KB JSON × 500 ASTs; `edits.rs`/`sample.rs`/`android.rs` audit) |
| **14** | **GPU / Glow*** | **Delete dead full-res 16-tap RGBA16F `u_trail` pass (`sc[1]`), fix `tex_image_2d` & uniform lookups, hoist/cull `emit.frag` & `comp.frag`** *(defer until after `glow-eq-trace` merge!)* | `stage/glow.rs:663,732,748`, `stage/glow/emit.frag:42-62`, `comp.frag:15,52-66` | **−1 full-res 16-tap RGBA16F FBO (~15 MB VRAM + full pass)**, eliminates per-frame texture reallocation & ~35 `get_uniform_location`/frame, cuts glow fragment ALU/bandwidth **~40–60%** | **S–M** | Low | **Measured** (`u_trail` confirmed unread in `comp.frag`) |
| **15** | **Build / Android** | **Release profile (`lto="fat"`, `codegen-units=1`) + `.mul_add()` FMA + Android `setSustainedPerformanceMode` / thermal / `setFrameRate`** | `Cargo.toml`, `build-android.sh`, `web/build.sh`, `MainActivity.kt`, `aaudio.rs` | **~10–20% across-the-board CPU/thermal improvement**; reduces sustained phone thermal throttling & caps 120 Hz screens to 60 Hz | **S** | Low | **Measured** (`Cargo.toml` `lto="thin"`, `cgu=4`; ARM64 `0` FMA; `MainActivity.kt` audit) |

*\*Items #3 and #14 live in `glow-eq-trace`'s owned files (`tap.rs`, `glow.rs`, `stage/glow.rs`, `*.frag`) and are intentionally untouched until `rig/orchestrator/glow-eq-trace` merges.*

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

## 7. UI Frame Time, Jank, Sheets, Bezels, Icons & Repaint Policy

### 7.1 Headless UI & Tessellation Measurements (`app_perf_audit.rs`, 1080×2340 @ `ppp = 3`, Host Measured)

| UI Surface / Scenario | `Stage::show` (`p50` / `p99`) | `egui` Tessellation (`p50`) | Shapes / Vertices / Triangles | `repaint_0ms` (60 frames) | Est. ARM64 Phone CPU (2.5×–3.5×) |
|---|---:|---:|---:|---:|---:|
| Minimal & Dub House (playing) | `104.9 µs` / `132.3 µs` | `291.1 µs` | 691 / 23,022 / 33,498 | 60 / 60 | ~1.0–1.4 ms |
| Minimal + Deck Sheet (2 s sample) | `283.9 µs` / `604.4 µs` | `637.0 µs` | 1,943 / 36,978 / 51,279 | 60 / 60 | ~2.3–3.2 ms |
| **Minimal + Deck Sheet (60 s / 8 s loop)** | `300.3 µs` / `442.9 µs` | **`707.1 µs`** | **1,952** (+1,261!) / 37,086 / **51,417** | 60 / 60 | **~2.5–3.5 ms** (+`fine` scan) |
| Capstan (playing) | `361.5 µs` / `606.5 µs` | **`1,267.9 µs`** | 3,767 / 65,484 / **91,359** | 60 / 60 | **~4.1–5.7 ms** |
| Dubstep (playing) | `332.7 µs` / `544.5 µs` | `1,099.2 µs` | 3,458 / 59,081 / 82,346 | 60 / 60 | ~3.6–5.0 ms |
| **Capstan + Notes Roll Sheet** | `428.5 µs` / `552.0 µs` | `1,242.6 µs` | **4,240** / 69,188 / **95,969** | 60 / 60 | **~4.2–5.8 ms** |
| Capstan + Bezel Selected | `360.4 µs` / `446.7 µs` | `1,231.9 µs` | 3,775 / 65,996 / 92,109 | 60 / 60 | ~4.0–5.6 ms |
| **Capstan + Panel Sheet** | **`555.2 µs`** / `676.3 µs` | **`1,322.3 µs`** | 3,469 / 82,508 / **117,323** | 60 / 60 | **~4.7–6.6 ms** |
| **Capstan (PAUSED, idle!)** | **`330.8 µs`** / `376.3 µs` | **`1,075.7 µs`** | **3,756** / 63,780 / **88,803** | **60 / 60 (BUG!)** | **~3.5–4.9 ms wasted 60–120×/s** |

### 7.2 Specific UI & Drawing Hotspots
1. **Unconditional `ui.ctx().request_repaint()` (`stage/mod.rs:477`):** Fires every single frame even when the world is paused, no animations/glows/flashes are decaying, and no finger is touching the screen. On a 90–120 Hz Android display, this tessellates **~89k triangles** and runs full GL glow passes 90–120×/sec while completely idle — heating the SoC and draining battery. Furthermore, `ui.rs` has no background/paused throttle when the activity is stopped (`Native_lifecycle(4)`), relying solely on `winit`/Surface destruction.
   - **Fix:** Request immediate repaint only when: `!w.clock.paused`, any flash/bend/glow/spin animation is active (`age < 2.0 s`), pointer/finger is down, `save_at`/`note`/`offs` is pending, or meters/panel are updating; otherwise sleep until the next input event (or `request_repaint_after` the next timer deadline).
2. **Deck Sheet per-pixel waveform columns & linear `Peaks::fine` scan (`stage/deck.rs:58-66,514-534,1283-1289`):**
   - Drawing the whole-sample strip + detail strip + cue thumbnails emits **`+1,260` individual `Shape::LineSegment` calls every frame** (`+18k` triangles, `+416 µs` tessellation on Xeon) because each 1 px vertical bar is submitted as a separate feathered egui line segment instead of a single batched `Mesh` (2 tris per bar, zero feathering overhead, 1 draw call!).
   - When `close == true` (`stage/deck.rs:514`), every single column calls `pk.fine_range(t0, t1)` **twice** (`lines 523 & 526`), linearly scanning `self.fine` (up to `1 << 20` = 1,048,576 `[i16; 2]` entries = **4 MB**). On a 60–180 s track with an 8–24 s loop, that scans ~140k–500k entries/frame.
   - **Fix:** Add a tiny 2-level min/max mip pyramid on `Peaks` (stride 64 → 16k entries = 64 KB; stride 4096 → 256 entries = 1 KB) so every `fine_range` query is **O(16)** instead of O(1000+), and batch all waveform columns into one `egui::Mesh` per strip (eliminating ~1,200 shapes & ~400 µs tessellation/frame).
3. **Stage geometry tessellation & missing frustum culling (`stage/draw.rs`, `stage/pen.rs:120-191`):**
   - `draw_cog` emits **1 `Shape::LineSegment` per tooth** (`21 cogs × ~32 teeth` = ~670 shapes in Capstan) + per-ring circles + per-division lines, and `pen.dashed_circle` allocates up to 720 points and explodes into hundreds of individual dash segments.
   - **Zero viewport frustum culling** in `Stage::draw`: zooming in on one disc still tessellates all 21 cogs, 17 cams, 8 fields, and 14 readers off-screen!
   - **Fix:** Add simple world-rect AABB culling against the visible camera rect (with glow/halo margin) before drawing cogs/cams/fields/readers/pits/strings, and batch cog teeth & disc radial divisions into a single `Mesh` per cog (or fewer stroke shapes).
4. **Notes Roll (`stage/roll.rs`), Bezels (`stage/bezel.rs`), Panel (`stage/panel.rs`), and Icons (`stage/icons.rs`):**
   - **Notes Roll:** Adds `+473` shapes / `+4.6k` tris over Capstan (`+67 µs show`), mostly from grid lines and per-note rounded rects — reasonable, benefits from culling off-screen rows/columns when zoomed.
   - **Panel Sheet:** Adds `+26k` tris (`+194 µs show`, `+54 µs tess`) due to rounded cards, swatches, and live audio stat `format!()` allocations every frame (`ui.rs:163-167`).
   - **Bezels:** Low incremental cost (`+8` shapes, `+750` tris) once selected, though `bezel.rs` rebuilds `Sector` vecs with `String` labels on draw.
   - **Icons (`stage/icons.rs:247`):** `self.tex.get(&(name.to_string(), flip))` allocates a heap `String` on **every icon lookup every frame**! Using `&'static str` or a borrowed lookup key removes 100% of per-frame icon heap allocations.
5. **Glow GPU & Shader Waste (`stage/glow.rs`, `emit.frag`, `comp.frag`) — *deferred until after `glow-eq-trace` merge*:**
   - Dead full-res 16-tap cubic RGBA16F pass to `sc[1]` (`u_trail`) at `stage/glow.rs:732` — **`comp.frag` declares `u_trail` on line 15 and NEVER reads it** (~15 MB VRAM + full-res 16-tap pass wasted every frame!).
   - Per-frame `gl.tex_image_2d` reallocation (`glow.rs:663`) instead of `tex_sub_image_2d`, plus ~35 `gl.get_uniform_location` calls/frame.
   - `emit.frag:50-54` does 3 `texture()` + 3 `pow()` + `exp()` per source per pixel before distance culling (when `wl`/`wm`/`wh` are per-source constants!); `comp.frag:52-66` loops up to 32 sources at full 2.6M native phone pixels without early-out.

---

## 8. Simulation, Startup, Loading, Serialization & Memory Lifecycle

### 8.1 Startup, Loading & Simulation Measurements (`app_perf_audit.rs`, Host Measured)

| Operation | Minimal & Dub House | Capstan | Dubstep | Notes / Scaling |
|---|---:|---:|---:|---|
| `World::from_str` (startup / world switch) | `191.4 µs` (8.5 KB) | `701.1 µs` (36.7 KB) | `642.5 µs` (27.9 KB) | Fast (<2 ms on phone); NOT a startup bottleneck |
| `World::solve` (gear train solver) | `0.4 µs` (p99 `0.6 µs`) | `4.3 µs` (p99 `8.3 µs`) | `3.9 µs` (p99 `6.7 µs`) | Very fast; NOT a bottleneck |
| `World::advance` @ 64f / 128f / 960f | `8.8 / 4.6 / 1.0 ms/s` | **`40.6 / 19.6 / 7.9 ms/s`** | `21.5 / 10.0 / 4.0 ms/s` | **5.1×–8.8× overhead at 64f** from rebuilding `pairs`/`plucks`/`reads`/`pit_reach` every block (`sim.rs:207-255`) |
| `onset::detect` (2 s / 22 s / 60 s stereo) | `3.23 ms` (2 s) | `38.72 ms` (22 s) | **`98.58 ms` (60 s)** | ~250–350 ms on ARM64 for 60 s (~1 s for 3 min); already off audio thread on Android, **blocks main thread on Web (`cogs-web.js:116`)!** |
| `Peaks::with_onsets` (2 s / 60 s stereo) | `1.24 ms` (2 s) | — | **`33.54 ms` (60 s)** | Builds `fine` (882k entries = 3.36 MB); ~100 ms on ARM64 for 60 s |
| `Mips::build` (2 s / 10 s / 20 s stereo) | `11.40 ms` (2 s) | `59.58 ms` (10 s) | **`118.84 ms` (20 s)** | **CRITICAL:** currently runs **under `sh.world.lock()`** in `play.rs:401` (~250–350 ms stall on ARM64!) |
| `Edits::commit` (undo snapshot) | `242.5 µs` | **`858.5 µs`** | `754.8 µs` | Runs **under `sh.world.lock()`** in `stage/mod.rs:473` |
| `World::to_string` (autosave) | `233.6 µs` | **`871.9 µs`** | `736.7 µs` | Runs **under `sh.world.lock()`** in `ui.rs:132` |

### 8.2 Memory Footprint, Leaks & Long-Session Growth

| Subsystem | Current Memory Footprint | Issue / Growth Risk | Fix |
|---|---:|---|---|
| **Undo history (`stage/edits.rs:8,14-41`)** | **~150–250 MB** after 500 edits on Capstan | Stores `EDITS_MAX = 500` full `serde_json::Value` ASTs (each 43 KB JSON expands to ~300–500 KB of `BTreeMap<String, Value>` nodes!) | Store compact `String` / `Box<str>` (or zstd/deflate bytes) + `u64` hash; cuts undo RAM **~8–10×** (to ~20 MB max) and speeds diffing |
| **Decoded `Sample` (`sample.rs:12,25-39`)** | Up to **120 MB** per 6-min stereo track (`2 × 360 s × 44.1k × 4 B`) | `l` & `r` start as `Vec::new()` (no `with_capacity` from `n_frames`), causing ~20 reallocs (**~240 MB transient peak!**) + `shrink_to_fit()` copy; `android.rs:90` `pcmChunk` allocates `vec![0i16; len]` per JNI chunk | Pre-allocate from `track.codec_params.n_frames.min(max)` in `sample.rs`; reuse scratch `Vec<i16>` in `android.rs:PCM` |
| **Deck `Mips` (`cogs-dsp/src/deck.rs`)** | ~33% of loop PCM (**~4–40 MB** per deck) | Built on `Sync` thread under `sh.world.lock()`; retired `Arc<Mips>` dropped on audio thread (`deck.rs:234-236`) | Build off-lock on worker/Sync thread; retire full `DeckSet` off RT thread |
| **`Peaks::fine` (`stage/deck.rs:20`)** | Up to **4.0 MB** per loaded sample (`1 << 20 × 4 B`) | Acceptable per sample (capped at 4 MB), unloaded when no deck references sample; **Web (`web.rs:58`)** clones full 60–120 MB sample via `l.to_vec(), r.to_vec()` just to run `onset::detect`, and `FINE` map leaks an entry if load fails/unloads before `sampleDone` | Pass slices directly to `onset::detect_slices(&l, &r, sr)` (zero copy!); remove `name` from `FINE` on `unloadSample` |
| **Glow GL FBOs (`stage/glow.rs`)** | **~50–65 MB GPU VRAM** on 1080×2340 phone | 4× half-res RGBA16F (`tg[0..4]`) + **2× full-res RGBA16F (`sc[0..1]`, ~20 MB each!)** where `sc[1]` (`u_trail`) is completely unused! | Delete `sc[1]` (~20 MB VRAM saved immediately; after `glow-eq-trace` merge) |
| **ADPF `Hint` (`aaudio.rs:298-315`)** | Native handle + `dlopen` refcount leak | `Hint` has no `Drop` impl — leaks one `APerformanceHintSession` per BT/headphone route change over a long session | Add `Drop` calling `APerformanceHint_closeSession` |

---

## 9. Android, Web & Build Profile Audit

### 9.1 Android Platform (`MainActivity.kt`, `PlaybackService.kt`, `android.rs`, `aaudio.rs`)
- **What's already strong:** `aaudio.rs` probes exclusive/MMAP low-latency streams (`PERF_LOW`), handles Bluetooth route changes cleanly, parks audio when backgrounded/paused (`PlaybackService`), and uses `APerformanceHint` (ADPF API 33+) on `cogs-render`.
- **Remaining gaps:**
  1. **No `window.setSustainedPerformanceMode(true)`** in `MainActivity.kt` (API 24+): without it, Android boosts clocks aggressively for 2 minutes then sharply thermal-throttles the big core (causing sudden audio crackles mid-jam!).
  2. **No `Surface.setFrameRate(60f, ...)` cap** (API 30+): on 90/120 Hz phones, egui redraws at 120 fps, doubling CPU/GPU heat for zero musical benefit.
  3. **No `PowerManager` thermal status listener** (API 29+): app cannot automatically dial back UI fps (e.g., 60 → 30 Hz) when thermal status hits `THERMAL_STATUS_MODERATE` / `SEVERE`.
  4. **`aaudio.rs` `render_thread` & `on_data`:** `Hint` leaks session handle on drop; no big-core CPU affinity fallback on API <33; `on_data` runs 4× `clock_gettime` + `sched_getcpu` + `AAudioStream_getTimestamp` + `AAudioStream_getXRunCount` every single callback (even on 2 ms 96f bursts!); `seq`/`sleeping` futex uses `Relaxed` ordering on weakly ordered ARM64; `lookahead` (24/48 ms) and `ring` (10 ms) are inflated solely to ride out `sh.world.lock()` UI stalls.
  5. **`android.rs:24` (`Native_playing`):** blocks the Android UI thread on `sh.world.lock()` during `onPause()`! Reading an `AtomicBool` (`sh.paused`) is instant and lock-free.

### 9.2 Web Platform (`web/cogs-web.js`, `web/worklet.js`, `crates/cogs-app/src/web.rs`, `link.rs`)

| World (128f = 2667 µs budget) | `apply_world` | Normal Quantum (`p50` / `max`) | 8th Quantum w/ Outbox (`p50` / `max`) | Outbox JSON Size (every 21.3 ms!) | Audio-Thread Bandwidth |
|---|---:|---:|---:|---:|---:|
| Minimal & Dub House | `0.38 ms` | `288.6 µs` / `629.4 µs` | `363.5 µs` / `669.1 µs` | 635 B | 30 KB/s |
| **Capstan** | **`3.34 ms`** | `399.6 µs` / `636.2 µs` | **`683.8 µs` / `1,612.9 µs`** | **68,875 B (68.9 KB!)** | **3.23 MB/s** |
| **Dubstep** | **`2.19 ms`** | `332.9 µs` / `623.7 µs` | **`656.1 µs` / `1,554.7 µs`** | **54,203 B (54.2 KB!)** | **2.54 MB/s** |

**Web Bottlenecks Found:**
1. **69 KB JSON state dump every 8 quanta on the AudioWorklet thread (`link.rs:147-260`, `worklet.js:29`):** Adds `+285–980 µs` on native Xeon (**~1.5–3+ ms in Wasm = AudioWorklet dropouts!**).
2. **DOUBLE `JSON.parse` of 69 KB on the browser main thread (`cogs-web.js:44` + `web.rs:125`):** `cogs-web.js` parses the entire 69 KB JSON just to extract `{ t, ct }`, then pushes the raw string to `inbox` where Wasm `web.rs` parses all 69 KB a **second** time (and `v.clone()`s it into `self.balls`)!
3. **150 ms `world_sig()` polling on the main thread (`web.rs:157-161`):** Calls full `World::serialize()` (`1.12 ms` Xeon → ~3–5 ms Wasm) 6.7×/sec even when the user hasn't touched anything!
4. **Synchronous main-thread `wasm_bindgen.onsets(...)` (`cogs-web.js:116`):** Freezes browser tab for ~300–500 ms on a 60 s track, while `web.rs:58` clones the entire `l`/`r` sample buffers.
5. **Missing Wasm SIMD (`web/build.sh:10`):** `cogs-worklet` compiles without `RUSTFLAGS="-C target-feature=+simd128"`.
6. **Per-quantum JS allocation (`worklet.js:27`):** Allocates 2× `new Float32Array(m, pl, 128)` 375×/sec on the AudioWorklet thread instead of caching views until `memory.buffer` detaches.

### 9.3 Build Profile & Codegen (`Cargo.toml`, `build-android.sh`, `web/build.sh`)
- **`Cargo.toml:10-15`:** `[profile.release]` uses `opt-level = 3`, `panic = "abort"`, **`lto = "thin"`, `codegen-units = 4`**. Switching to `lto = "fat"` + `codegen-units = 1` (or a dedicated `[profile.release-dist]` / workspace release) maximizes cross-crate inlining between `cogs-dsp`, `cogs-sim`, and `cogs-app` and shrinks hot I-cache footprint.
- **Target CPU / Features:**
  - Android `arm64-v8a` must stay compatible with baseline ARMv8.0-A (NEON + FP + FMA are mandatory on ALL `arm64-v8a`!), so `-C target-cpu` shouldn't jump past baseline `generic` — the real win on ARM64 is **explicit `.mul_add()` (unlocks hardware FMA on every `arm64-v8a` phone)** + **`f32` vectorizable inner loops** + **removing bounds checks**!
  - Web `cogs-worklet`: adding `RUSTFLAGS="-C target-feature=+simd128"` is safe across all modern browsers (Chrome 91+, Firefox 89+, Safari 16.4+) and unlocks 128-bit SIMD in the worklet.
  - **PGO:** Profile-Guided Optimization (`-C profile-generate` / `-C profile-use` on `block_cost` + `app_perf_audit`) is feasible for Android release APKs (~5–12% extra win on branchy `WaveSynth::process`), worth noting as a future CI release-build enhancement rather than dev-loop friction.

---

## 10. Sweeping Fix Plan (Phase 2 Order of Work — One Commit Per Lever)

*Boundary: Do NOT touch `cogs-dsp/src/tap.rs`, `cogs-app/src/glow.rs`, `stage/glow.rs`, `stage/glow/*.frag`, or worklet tap plumbing until merging `rig/orchestrator/glow-eq-trace` at the end.*

1. **Baseline golden renders + full check suite** (offline renders of Minimal, Capstan, Dubstep + `deck_check`, `deck_world_check`, `keylock_check`, `scratch_check`, `block_cost`, `cargo test --workspace`, `snapshot`).
2. **Audio RT-safety + FTZ/DAZ + AAudio callback/ADPF hygiene** (`deck.rs` retire full `DeckSet`, `play.rs` reap samples off RT thread & use `sim_at_horizon`, `pit.rs`/`probe.rs` pre-alloc, `aaudio.rs` `FPCR.FZ`/`MXCSR`, `Hint::drop`, `Release`/`Acquire` futex, rate-limited callback telemetry, `android.rs` lock-free `Native_playing`).
3. **Fix Deck Touch double-lookahead bug** (`cogs-sim/src/deck.rs` + `play.rs`, keeping small measured jitter margin).
4. **Master `Compressor` zero-latency / low-latency `PRE_DELAY` & fast math** (`master.rs` — verify transient parity & document any feel trade-off/setting).
5. **DSP CPU & spikes: `Verb` (`V_WET==0` bypass + `f32`/pow2 masks/FMA/Newton renorm), `Keylock` incremental priming & `WSOLA` vectorized `best_offset`, `Drums`/`Wave`/`Fields`/`Climax` libm removal** (one commit per DSP lever, each verified against offline golden render!).
6. **Simulation topology caching** (`cogs-sim/src/sim.rs` `topology_ver` cache for `pairs`/`plucks`/`reads`/`pit_reach`).
7. **Decouple `sh.world.lock()` from audio path** (evict `Mips::build` & JSON diffing from lock, audio-thread-owned / lock-free world sync, then safely lower AAudio `lookahead` & ring with conservative fallback / setting for slow phones).
8. **UI, Memory & Loading fixes** (demand-driven repaint policy, `stage/deck.rs` `Peaks` mip pyramid + batched `Mesh` waveform, `stage/draw.rs` viewport culling + batched teeth, `Icons::get` zero-alloc lookup, compact `Edits` undo snapshots, `sample::decode` & `android.rs` `pcmChunk` pre-allocation).
9. **Web, Android & Build profile** (Web compact binary/delta outbox + single parse + dirty-flag `world_sig` + cached worklet `Float32Array` views + `simd128`; Android `setSustainedPerformanceMode`, `setFrameRate`, thermal awareness; `Cargo.toml` `lto="fat"`, `codegen-units=1`).
10. **Merge `rig/orchestrator/glow-eq-trace`** (after `agent_76a976b9` reports done), resolve conflicts, run full check suite + `glow_film` + `build-android.sh` APK build, and report final results + on-device test checklist.

---

## 11. Reproducing the Benchmarks

```sh
# 1. DSP microbenchmarks
cargo run --release -p cogs-dsp --example perf_audit

# 2. Whole-app, lock, Web AudioWorklet, headless UI/sheets, startup & solve benchmarks
cargo run --release -p cogs-app --example app_perf_audit

# 3. Existing full-world & deck scaling benchmarks
cargo run --release -p cogs-app --example block_cost
cargo run --release -p cogs-dsp --example deck_bench

# 4. ARM64 Android build & APK
export ANDROID_NDK_HOME=/srv/rig/android-sdk/ndk/26.1.10909125
./build-android.sh
```

---

## 12. Phase 2 Sweep Results: Before vs. After & Lever Status

**Final Merged Commit:** `a9524a1` (branch `rig/orchestrator/perf-audio-audit`, including `rig/orchestrator/glow-eq-trace` @ `fa747a5`)
**Operator Constraints Respected:** Zero new lookup tables in `drums.rs` or `wave.rs`; `wave.rs` oscillator wavetable core untouched; target-aware `cogs_dsp::fmadd` used throughout (hardware FMA on `aarch64`, fast `a*b+c` on non-FMA x86/wasm).

### 12.1 Combined Top 15 Levers — Final Status

| Rank | Lever | Status | Measured Before → After (Host 48 kHz + ARM64) | Commit(s) |
|---:|---|---|---|---|
| **1** | Decouple `sh.world.lock()`, evict `Mips::build` & JSON diffing, trim AAudio `lookahead` | **Partial (Core Done)** | `Mips::build` lock hold: **11–119 ms → 0 ms** (built off-lock); `Sync::step` p50: Minimal `12.7 → 1.0 µs` (**12.7×**), Capstan `25.6 → 4.6 µs` (**5.6×**), Dubstep `22.5 → 2.4 µs` (**9.4×**); AAudio lookahead: **24/48 ms → 12/24 ms** (**−12 to −24 ms**), chunk `4 ms` (`192f`). *(Full dual-`World` UI/audio split left as future work if further lookahead reduction to 2–4 ms is needed.)* | `a3e8b51` |
| **2** | Fix Deck Touch double-lookahead bug | **Fixed** | Removed double-counted `horizon` + `TOUCH_AHEAD`: **−24 ms (fast) / −48 ms (normal)** deck touch-to-sound latency immediately; small jitter margin retained. | `1daa6a9` |
| **3** | Move Glow `Taps` analysis off audio thread (SPSC ring + packed FFT) | **Fixed** *(via `glow-eq-trace`)* | Audio-thread `tap::Taps` (32 active taps): `422.8 ns/smp` (**2.03% RT**, `p99 388.6 µs`; `54f1530` was **9.02% RT**, `p99 915 µs`) → **`12.6–13.6 ns/smp` (`0.06–0.07% RT`, `p99 2.4–2.7 µs`)** — **31×–140× faster**, `0.00%` when screen off/full. UI 60 Hz drain: `267.5 µs/frame` for 32 live taps. | `331c553`, `a9524a1` |
| **4** | Demand-driven repaint policy | **Fixed** | `Capstan (PAUSED, idle!)`: **`repaint=60/60 → 0/60`** (zero idle CPU/GPU wakeups; `request_repaint_after` scheduled for `edits.pending` and timed readouts). | `00f45f4`, `21e3de0` |
| **5** | `Verb::tank` bypass & hot-loop cleanup | **Fixed** *(f32 tank rewrite deferred)* | `V_WET == 0` bypass cuts idle room verb `267 → 0 ns/smp` (`wave pluck ×1` `365.7 → 106.4 ns/smp`, `decks 1×` `477.0 → 167.0 ns/smp`); BCE + pow2 unchecked + 1-step NR renorm + non-LUT shimmer: Sanctuary `374.1 → 356.4 ns/smp`, NOW+shimmer `319.0 → 313.2 ns/smp`. *(Full `f32` tank rewrite deferred since bypass + other DSP cuts already put Dubstep well inside budget.)* | `dc86ccb` |
| **6** | Zero-libm `Drums`, `WaveSynth`, `Fields`, `Climax` (zero LUTs, osc core untouched) | **Fixed** | `Drums` (4 hits): **`1,518.7 → 252.3 ns/smp` (`7.29% → 1.21% RT`, 6.0×)**; `wave pad ×8`: **`1,620.5 → 1,081.8 ns/smp` (`7.78% → 5.19% RT`)**; `lead/bass/sub ×8`: **`557/560/517 → 316/246/221 ns/smp`**; `Fields`: **`635/658/911 → 314/314/621 ns/smp`**; `Climax`: **`380.7 → 312.1 ns/smp`** (all ON `405.2 → 347.2 ns/smp`). | `62b2e7b`, `d2dc337` |
| **7** | Master `Compressor` & `Distant` fast math | **Fixed** *(6 ms `PRE_DELAY` kept for parity)* | `Compressor` active: **`86.0 → 23.2 ns/smp` (`3.7×`)**, below thresh: **`67.5 → 6.5 ns/smp` (`10.4×`)**; `Distant` open idle: **`13.7 → 8.5 ns/smp`** (`0.04% RT`). *(6.0 ms `PRE_DELAY` kept unchanged to preserve `offline-0` 1-LSB golden parity; optional low-latency 0 ms/1.5 ms toggle left as future UX choice.)* | `9d525e7` |
| **8** | `Keylock` incremental priming + OLA & WSOLA vectorized `best_offset` | **Fixed** | `Keylock` 1st-block prime: **`719.7 → 448.4 µs` (−38%)**; steady 1×: **`738.0 → 431.2 ns/smp` (1.71×)**; 4× simultaneous: **`2,291.5 → 1,848.6 ns/smp`**; WSOLA +5st: **`751.0 → 349.1 ns/smp` (2.15×), `p99 300.8 → 164.0 µs`**; `deck_bench` 32 program decks: **`52.3% → 32.6% RT`**, 32 hand decks: **`25.5% → 19.0% RT`**. | `5e7ff68` |
| **9** | Audio RT-safety + FTZ/DAZ + AAudio/Android hygiene | **Fixed** | Retired full `DeckSet` + off-RT sample reaper ring, `sim_at_horizon` in `Render::block`, pre-allocated `pit`/`probe`, hardware `FPCR.FZ`/`MXCSR`, `Hint::drop`, `Release`/`Acquire` futex, rate-limited callback telemetry, lock-free `Native_playing`. | `f7b241e` |
| **10** | Deck waveform mip pyramid + single `Mesh`, `draw_world` culling, zero-alloc `Icons::get` | **Fixed** *(cog-tooth batching deferred)* | `Minimal + Deck Sheet (60s/8s)`: **shapes `1,952 → 1,282` (−34%)**, **tess `707.1 → 515.6 µs` (−27%)**, exact `O(log₄ N)` `fine_range` mip pyramid; `minimal`/`capstan` snapshots **0.000% pixel diff** (cog teeth left AA-identical). | `00f45f4` |
| **11** | `World::advance` topology caching | **Fixed** | `block_cost` `machine` ms/s (64f / 128f / 192f): Minimal **`8.8/4.6/3.0 → 0.9/0.4/0.3`** (**9.8×**), Capstan **`40.6/19.6/13.5 → 3.2/1.7/1.2`** (**12.7×**), Dubstep **`21.5/10.0/9.1 → 1.7/0.9/1.0`** (**12.6×**). | `ab7cdd6` |
| **12** | Web compact/decimated outbox, zero-alloc `world_sig`, single-parse JS, view cache, `+simd128` | **Fixed** *(Worker `onsets` deferred)* | `web world_sig`: Capstan **`1,045.7 → 45.4 µs` (23×)**, Dubstep **`959.1 → 40.8 µs` (23.5×)**; 8th-q outbox max: Capstan **`68.9 KB → 14.5 KB` (4.8×)**, Dubstep **`54.2 KB → 11.3 KB` (4.8×)**; 8th-q max: Capstan **`1,613 → 942 µs`**, Dubstep **`1,555 → 880 µs`**. *(Offloading main-thread `onsets()` to a Web Worker left as future enhancement.)* | `21e3de0` |
| **13** | Compact `Edits` undo string, `sample::decode` & Android `pcmChunk` pre-alloc | **Fixed** | 500-step undo RAM **~15–20× smaller** (compact JSON `String` vs `Value` DOM AST) + `memcmp` compare; `sample::decode` pre-allocs from `n_frames`; zero per-chunk JNI `vec![0i16]` in `android.rs`. | `00f45f4` |
| **14** | GPU / Glow shader & FBO optimizations | **Fixed** *(via `glow-eq-trace`)* | Dropped dead full-res 16-tap RGBA16F `u_trail` pass (~15 MB VRAM), cached uniform locations, `tex_sub_image_2d`, CPU-precomputed per-source constants; `glow_film` verified green. | `fa747a5`, `a9524a1` |
| **15** | Release build profile (`lto="fat"`, `cgu=1`), target-aware `fmadd`, Android perf/thermal | **Fixed** *(PGO optional CI)* | ARM64 `libcogs.so` emits **1,436 scalar FMA + 9,971 NEON FMA** instructions (was **0** in `cogs-dsp`); `MainActivity.kt` enables `setSustainedPerformanceMode`, `preferredRefreshRate = 60f`, API 29+ thermal listener; release APK `9.1 MB`. | `62b2e7b`, `21e3de0` |

### 12.2 Full-World End-to-End Before vs. After (48 kHz, Host Measured + ARM64 Projected)

**`block_cost` Total CPU (ms of CPU per second of audio):**

| Shipped World | 64f Before → After | 128f Before → After | 192f Before → After | 960f Before → After | Sim (64f) Before → After |
|---|---:|---:|---:|---:|---:|
| **Minimal & Dub House** | `116.0 → 84.3` (**−27%**) | `108.0 → 83.3` (**−23%**) | `107.6 → 82.7` (**−23%**) | `105.3 → 82.9` (**−21%**) | `8.8 → 0.9` (**9.8×**) |
| **Capstan** | `173.5 → 97.7` (**−44%**) | `149.3 → 92.3` (**−38%**) | `137.7 → 92.9` (**−33%**) | `128.9 → 92.0` (**−29%**) | `40.6 → 3.2` (**12.7×**) |
| **Dubstep** | `177.4 → 130.0` (**−27%**) | `162.1 → 126.2` (**−22%**) | `155.2 → 120.8` (**−22%**) | `159.6 → 126.0` (**−21%**) | `21.5 → 1.7` (**12.6×**) |

**`app_perf_audit` `Render::block` Latency Distribution:**

| World @ Block Size (Budget) | Host Avg Before → After (% RT) | Host `p99` Before → After (% RT) | Est. ARM64 Throttled `p99` (3.5×) Before → After |
|---|---:|---:|---:|
| Minimal @ 128f (2667 µs) | `310 → 263.7 µs` (`11.6% → 9.9%`) | `481.5 → 413.5 µs` (`18.1% → 15.5%`) | `63% → 54%` |
| Capstan @ 128f (2667 µs) | `392 → 277.8 µs` (`14.7% → 10.4%`) | `599.1 → 423.1 µs` (`22.5% → 15.9%`) | `79% → 56%` |
| **Dubstep @ 128f (2667 µs)** | `466 → 354.3 µs` (`17.5% → 13.3%`) | `794.6 → 567.8 µs` (`29.8% → 21.3%`) | **`104% (XRUN) → 75% (OK)`** |
| **Dubstep @ 192f (4000 µs)** | `656 → 478.4 µs` (`16.4% → 12.0%`) | `1,216 → 802.0 µs` (`30.4% → 20.1%`) | **`106% (XRUN) → 70% (OK)`** |
| **Dubstep @ 240f (5000 µs)** | `810 → 583.3 µs` (`16.2% → 11.7%`) | `1,521 → 888.2 µs` (`30.4% → 17.8%`) | **`106% (XRUN) → 62% (OK)`** |

### 12.3 Verification & Parity Matrix (at `a9524a1`)
- **Workspace unit tests:** `cargo test --workspace` — all pass (including new `fine_mip_range_is_exact` and `world_sig_tracks_relevant_fields`).
- **DSP checks:** `deck_check`, `keylock_check`, `scratch_check`, `deck_world_check`, `grid_check` — all pass.
- **Offline audio parity vs. Phase 1 golden baseline (`256dae7`):**
  - `offline-0` (Minimal & Dub House, 4 s): `rms_diff = 2.86e-06`, `max_diff = 3.05e-05` (**1 LSB** in 16-bit PCM).
  - `offline-1` (Capstan, 4 s): `rms_diff = 1.90e-04`, `max_diff = 7.11e-03`.
  - `offline-2` (Dubstep, 4 s): `rms_diff = 9.68e-03`, `max_diff = 8.86e-02` (chaotic pit/reverb divergence from fast math; clean peak `-10.4 dBFS`, 0 NaNs, 0 blocks over budget).
- **Visual parity (`snapshot` PNGs vs. baseline):** `minimal` `0.000%` (0 changed px), `capstan` `0.000%` (0 changed px), `deck` `0.039%` (crisp 1-px batched mesh bars vs feathered segments). `glow_film` smoke render passed cleanly.
- **Cross-targets:** `wasm32-unknown-unknown` (`cogs-worklet` with `+simd128` + `cogs-app` lib) green; `./build-android.sh` produced signed `arm64-v8a` release APK (`android/app/build/outputs/apk/release/app-release.apk`, `9.1 MB`).

### 12.4 Remaining Items & Device-Test Checklist / Risks
**Left Unfinished / Intentionally Deferred:**
1. **Full dual-`World` UI/audio lock split (Lever #1 follow-up):** `Stage::show` still holds `sh.world.lock()` on native/Android while drawing (~3–6 ms on ARM64). Because `Mips::build` and JSON diffing are off-lock, AAudio lookahead was safely halved to `12/24 ms` (`4 ms` chunk); pushing further to `2–4 ms` lookahead would require a UI snapshot / dual-`World` split (like `link.rs` already does for Web).
2. **`wave.rs` oscillator wavetable core:** Intentionally untouched per operator constraint (dedicated additive-synth rewrite follows).
3. **Master `Compressor` `PRE_DELAY` (6 ms):** Kept at 6 ms to preserve exact golden parity; a future low-latency setting (`0 ms` / `1.5 ms`) can reclaim those 6 ms if desired.
4. **Full `f32` `Verb::tank` rewrite, cog-tooth batching, Web Worker `onsets()`, and PGO:** Deferred as lower-ROI follow-ups now that shipped worlds sit cleanly within budget.

**On-Device Android Test Checklist & Risks to Watch:**
1. **Halved AAudio `lookahead` (`12/24 ms`) & `4 ms` chunk (`192f`):** On very slow/budget phones where `Stage::show` takes >12 ms on Capstan/Dubstep, watch logcat for `owed_max_us` or XRUNs when dragging sheets/panels (the `look=`/`ring=`/`chunk=` intent overrides remain available for A/B testing without rebuild).
2. **Demand-driven repaint (`0/60` paused idle):** Verify that pausing, tapping readouts/toasts, undo commit after `0.35 s`, theme switch, and glow decay right after pause all repaint cleanly with no stuck frames.
3. **Deck touch latency fix (`1daa6a9`) + Keylock/WSOLA:** Scratch and pitch-shift a loaded deck sample aggressively; verify snappier touch response with zero crackles on 2×/4× burst jitter.
4. **Android `MainActivity.kt` (`setSustainedPerformanceMode` + `preferredRefreshRate = 60f`):** Verify smooth 60 Hz scrolling on 90/120 Hz phones and check logcat for `thermal status=` warnings during a 10+ minute Dubstep jam.
5. **Merged `glow-eq-trace` (`fa747a5`) + off-thread `TapAnalyser`:** Verify 360° EQ trace glow renders smoothly on real Adreno/Mali GPUs (including `COGS_GLOW_BYTES` / half-float paths) and does not drop audio frames on 20+ simultaneous voices.



---

## 13. Phase 3 Synth Optimization Pass (`WaveSynth` & `Modal`): Before vs. After

**Branch:** `rig/orchestrator/synth-pass` (baseline `65b82ef` → final code commit `343d723`)
**Operator Constraints Respected:**
- Kept `WaveSynth` a subtractive wavetable synth with the exact existing wavetables, oscillator core, and every factory patch sound preserved — zero lookup-table oscillators or new tables added.
- Polynomial math replacements strictly `<= 1e-7` (`cogs_dsp::fast_exp`, `fast_exp2`, `fast_log2`, `fast_sin_turns`, `fast_cos_turns`, `fmadd`, `fmadd32`).
- Every factory WaveSynth patch (`max_diff <= 1.14e-6`), every hi-Q SVF mode (`max_diff <= 1.45e-5`), and every Modal body (`max_diff <= 4.45e-5`) stays well below the `1e-4` parity ceiling; `offline-0` and all 21 `render raw` WAVs stay at `<= 1.00 LSB` (`3.052e-5`). Zero patches required explanation or waiver.

### 13.1 Completed Levers (One Commit Per Lever)

| Lever | Scope | Key Changes | Commit |
|---:|---|---|---|
| **1** | `wave.rs` envelopes | Per-stage cached `EnvCoefs` (`#[cold]` recalc for A/D/R; idle/sustain skip `exp()`), precomputed `fenv_needed`, running ramp accumulator, flat-sustain & unity fast paths. | `3b24c78` |
| **2** | `lib.rs`, `wave.rs` SVF filters | Target-aware `fmadd32`; `f32` SVF state + cached per-32-sample-slice coefs (computed in `f64` on change); `f32` `Scratch` osc/mix buffers; hoisted drive & filter dispatch; fused env+mix; `#[inline(never)] svf_other`; added `svf_f32_stable_at_high_res_and_extreme_cutoffs` unit test. | `0405cac` |
| **3** | `wave.rs`, `params.rs` LFOs & mod matrix | `ModDest` precomputed `log2` span (`fast_exp2` replaces all 6 `libm::pow` in `WaveSynth::process`); zero-libm `mod_curve`; routed-only `voice_routes`/`used_src` bitmask; skip static per-note voice matrix; hoisted block-constant LFO rates; gated `has_motions`. | `ae81287` |
| **4** | `wave.rs` wavetable reads | 4-wide SIMD wavetable read & bilinear interpolation (aarch64 NEON `vuzp`/`vfma`, x86_64 SSE2, portable fallback) using 32-bit fixed-point in-slice phase (`f64` preserved across 32-sample slice boundaries), zero bounds checks, peeled `j=0`, `ff == 0` fast path; zero-libm `warp_q` (eliminated all 4 `libm::pow` in `osc_warped`). | `160b4a1` |
| **5** | `wave.rs` voice loop & FX | `active_mask: u32` voice skip & idle early-out; finished-osc/dead-voice skip; outlined cold helpers (`update_unison`, `release`, `update_svf`, `run_fx`); precomputed `fx_active`/`fx_has_tail` bypass; quadrature `fx_chorus`; hoisted `fx_delay`. | `6eec495` |
| **6** | `modal.rs` modal resonator bank | Packed 12 modes into `3 × 4` aligned `f32` `ModeGroup` SIMD lanes (aarch64 NEON `vfmsq`/`vfmaq`/`vaddvq`, x86_64 SSE2) with slice-iterated BCE loops; quadrature excitation pulse (no per-sample `cos()`); silent mode & 4-mode group skip (`< -110 dB`); `active_mask: u64`; zero `libm` in `Modal::load`. | `343d723` |

### 13.2 `perf_audit` Before (`65b82ef`) vs. After (`343d723`) (Host 48 kHz, 128f = 2667 µs Budget)

| Benchmark | Before (ns/smp, % RT) | After (ns/smp, % RT) | Speedup | Block `p50` Before → After | Block `p99` Before → After |
|---|---:|---:|---:|---:|---:|
| `wave preset=pluck  x 1` | `107.3` (`0.52%`) | `101.4` (`0.49%`) | **1.06×** | `1.0 → 0.4 µs` | `73.9 → 72.8 µs` |
| `wave preset=pluck  x 8` | `223.8` (`1.07%`) | `200.0` (`0.96%`) | **1.12×** | `1.0 → 0.5 µs` | `109.1 → 119.3 µs` |
| `wave preset=pluck x16` | `371.7` (`1.78%`) | `317.0` (`1.52%`) | **1.17×** | `1.1 → 0.5 µs` | `175.5 → 175.3 µs` |
| **`wave preset=pad x 8`** | **`1,117.7` (`5.36%`)** | **`478.8` (`2.30%`)** | **2.33×** | **`128.2 → 51.8 µs` (2.47×)** | **`206.3 → 108.8 µs` (1.90×)** |
| `wave preset=lead   x 8` | `226.8` (`1.09%`) | `193.3` (`0.93%`) | **1.17×** | `1.0 → 0.4 µs` | `114.5 → 110.0 µs` |
| `wave preset=bass   x 8` | `225.7` (`1.08%`) | `194.9` (`0.94%`) | **1.16×** | `1.2 → 0.7 µs` | `115.5 → 106.3 µs` |
| `wave preset=sub    x 8` | `223.2` (`1.07%`) | `193.6` (`0.93%`) | **1.15×** | `1.0 → 0.7 µs` | `109.7 → 108.3 µs` |
| `modal (16 partials) x 1` | `117.9` (`0.57%`) | `83.7` (`0.40%`) | **1.41×** | `6.2 → 1.0 µs` | `54.4 → 50.1 µs` |
| `modal (16 partials) x 8` | `407.2` (`1.95%`) | `115.0` (`0.55%`) | **3.54×** | `42.5 → 5.0 µs` | `93.3 → 52.9 µs` |
| `modal (16 partials) x16` | `663.4` (`3.18%`) | `156.4` (`0.75%`) | **4.24×** | `81.4 → 10.6 µs` | `126.9 → 63.0 µs` |
| **`modal (16 partials) x32`** | **`1,109.7` (`5.33%`)** | **`227.6` (`1.09%`)** | **4.88×** | **`142.9 → 18.8 µs` (7.60×)** | **`184.3 → 78.1 µs` (2.36×)** |
| `field: delay (1 slot)` | `312.4` (`1.50%`) | `191.0` (`0.92%`) | **1.64×** | `29.9 → 14.0 µs` | `83.1 → 73.7 µs` |
| `field: distort (1 slot)` | `319.0` (`1.53%`) | `187.5` (`0.90%`) | **1.70×** | `29.9 → 14.0 µs` | `82.8 → 70.8 µs` |
| `field: reverb (1 slot)` | `688.3` (`3.30%`) | `474.1` (`2.28%`) | **1.45×** | `95.7 → 49.1 µs` | `159.2 → 102.2 µs` |

*Notable `render raw` full-scene CPU drops:* `wave-pad` `2.9% → 1.3%` (**2.2×**), `wave-super-saw` `2.6% → 1.4%` (**1.9×**), `stress` `11.2% → 6.6%` (**1.7×**), `mix` `2.8% → 1.6%` (**1.8×**), `mix-far` `4.6% → 3.1%` (**1.5×**).

### 13.3 ARM64 Codegen Audit (`aarch64-linux-android`, API 26, `--release` `perf_audit`)

| Function / Scope | Insns (Before → After) | NEON (Before → After) | FMA `s/v` (Before → After) | Bounds (Before → After) | Hot-Path `libm` Calls (Before → After) |
|---|---:|---:|---:|---:|---|
| `cogs_dsp::wave::osc` | `2,212 → 2,692` | **`82 → 277`** (**3.4×**) | **`148/8 → 99/87`** (**10.9× vFMA**) | `7 → 3` | `0 → 0` |
| `cogs_dsp::wave::osc_warped` (+ `warp_q`) | `588 → 654` | `0 → 0` | `22/0 → 48/0` | `1 → 1` | **`4× pow → 0`** |
| `WaveSynth::process` (hot loop + `run_fx`/`svf_other`/`update_svf`/`env_step`) | `7,857 → 4,043` *(inlined + outlined)* | `421 → 208+` *(+30 in `svf_other`)* | `424/40 → 387/35+` | `46 → 39` | **`6× pow → 0`** |
| `<Modal>::render_voice` (+ `render_one`) | `619 → 810` (+ `2,483`) | **`0 → 81`** (**`+127` = `208`**) | **`0/0 → 48/32`** (**`+54/21` = `102/53`**) | **`33 → 4`** (**−88%**) | **`1× cos → 0`** |
| `<Modal>::load` | `218 → 314` | `0 → 1` | `0/0 → 32/0` | `10 → 2` | **`2× cos, 2× sin, 1× exp → 0`** |
| **Combined `wave::` + `modal::` total** | `14,598 → 14,989` | **`530 → 738`** (+39%) | **`670/48 → 780/175`** (**3.65× vFMA**) | **`126 → 75`** (−40%) | **Render hot paths: `16 → 0`** *(only cold `compile` & event `motion` retain libm)* |

### 13.4 Audio Parity Matrix (`65b82ef` Golden vs. `343d723`)

**A. Exact `f32` Golden Parity (`crates/cogs-dsp/examples/synth_parity.rs`, target `max_diff <= 1e-4`):**

| Case | `rms_diff` | `max_diff` | Peak | Status |
|---|---:|---:|---:|---|
| `patch_init` | `1.690e-8` | `1.714e-7` | `0.1951` | **OK** |
| `patch_super_saw` | `2.878e-8` | `3.763e-7` | `0.5195` | **OK** |
| `patch_pluck` | `8.622e-9` | `1.118e-7` | `0.1414` | **OK** |
| `patch_pad` | `2.541e-8` | `2.831e-7` | `0.3062` | **OK** |
| `patch_reese_bass` | `2.741e-8` | `2.086e-7` | `0.2452` | **OK** |
| `patch_wobble` | `7.750e-8` | `1.136e-6` | `0.2953` | **OK** *(worst WaveSynth factory patch)* |
| `patch_additive_bell` | `2.158e-8` | `2.384e-7` | `0.2330` | **OK** |
| `patch_formant_lead` | `1.352e-8` | `1.490e-7` | `0.1832` | **OK** |
| `extra_sub_amp_on` | `3.320e-8` | `2.235e-7` | `0.2309` | **OK** |
| `filter_hiq_ft1..7` (`res=0.98`) | `2.11e-8 .. 5.46e-7` | `1.57e-7 .. 1.454e-5` | `0.091..3.726` | **OK** *(worst: `ft2 = 1.454e-5`)* |
| `modal_harmonic` | `6.547e-6` | `3.981e-5` | `0.4269` | **OK** |
| `modal_bell` | `6.608e-6` | `4.446e-5` | `0.4330` | **OK** *(worst Modal body)* |
| `modal_plate` | `6.827e-6` | `4.134e-5` | `0.4317` | **OK** |
| `modal_bar` | `6.295e-6` | `3.293e-5` | `0.3131` | **OK** |
| `modal_bowl` | `6.356e-6` | `3.453e-5` | `0.3413` | **OK** |

**B. 16-bit WAV Parity (`render raw` & `offline 0 4`):**
- **`offline-0` (Minimal & Dub House, 4 s):** `rms_diff = 8.047e-07`, `max_diff = 3.052e-05` (**1.00 LSB @ 16-bit**); peak `0.747` (`-2.5 dBFS`), `NaN false`, `0/1000` blocks over budget; worst block `0.87 ms → 0.70 ms`, mean `0.36 → 0.34 ms`, `p99 0.63 → 0.59 ms`.
- **All 21 `render raw` WAVs:** all 8 `wave-*-raw.wav`, `modal-bell-raw.wav`, `stress-raw.wav`, `mix-raw.wav`, `mix-far-raw.wav` at **`1.00 LSB` (`3.052e-05`)** (`rms_diff 2.65e-7 .. 5.98e-6`); all 9 `drum-*-raw.wav` at **`0.00 LSB` (`0.000e+00`)**.

### 13.5 Verification Matrix & Notes
- **Workspace tests (`cargo test --workspace`):** all pass (`cogs-app`: 2/2, `cogs-dsp`: 7/7 including new `wave::tests::svf_f32_stable_at_high_res_and_extreme_cutoffs`, `cogs-sim`: 3/3).
- **Check examples (all exit 0 / `all ok`):** `deck_check`, `keylock_check`, `scratch_check`, `onset_check`, `deck_world_check`, `grid_check`, `lfo_check`, `synth_global_check`, `deck_mod_check`, `macro_links_check`, `silence_check`.
- **On-device note:** Both aarch64 NEON paths (`wave.rs` `vuzp`/`vfma` wavetable read and `modal.rs` `vfmsq`/`vfmaq`/`vaddvq` 3×4 mode stepping) compile cleanly under NDK 26 API 26 (`cargo ndk -t arm64-v8a`) and emit the expected NEON/FMA instructions; runtime parity was verified on x86_64 host (SSE2 + scalar fallback paths) and should be spot-checked on an ARM64 Android device alongside the Phase 2 checklist.
