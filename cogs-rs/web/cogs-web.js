// The page's glue for the web build: loads the app (cogs.js + cogs_bg.wasm, wasm-bindgen no-modules) into the canvas,
// starts the sound on the first tap (an AudioWorklet running worklet.wasm), keeps the sound's clock for the app's
// heard time, and brings MIDI in: Web MIDI, and Web Bluetooth straight to a BLE-MIDI keyboard (cogs/src/midi.js).
// A single-file build carries the two wasm files and worklet.js inline (window.COGS_INLINE); a folder fetches them.
(() => {
  const BLE_MIDI_SERVICE = '03b80e5a-ede8-4b33-a751-6ce34ec4c700', BLE_MIDI_CHAR = '7772e5db-3868-4112-a1a9-f2669d106bf3';
  const enc = new TextEncoder(), dec = new TextDecoder();
  const inline = window.COGS_INLINE || null;
  const ver = window.COGS_VER ? ('?v=' + window.COGS_VER) : '';
  const asset = name => name + ver;
  const b64 = s => Uint8Array.from(atob(s), c => c.charCodeAt(0));
  const bytes = async name => inline ? b64(inline[name]) : new Uint8Array(await (await fetch(asset(name))).arrayBuffer());
  // Pre-compile worklet.wasm (streaming off the audio thread) and pre-fetch worklet.js into a Blob URL on page load
  // so the first tap starts sound with zero network roundtrip and zero AudioWorklet compilation stall.
  const compileWorklet = () => {
    if (!inline && typeof WebAssembly.compileStreaming === 'function') {
      return WebAssembly.compileStreaming(fetch(asset('worklet.wasm'))).catch(() => bytes('worklet.wasm').then(b => WebAssembly.compile(b)));
    }
    return bytes('worklet.wasm').then(b => WebAssembly.compile(b));
  };
  let workletMod = compileWorklet().catch(() => null);
  // Warm the sound's engine before the first tap: a one-off Worker plays the shipped world on its own instance of the
  // same module for ~1.5 s. V8 tiers wasm up per module and the worklet gets this module, so its first seconds run
  // optimized code instead of crackling through lazy compiles (?nowarm skips it, for comparing).
  workletMod.then(mod => {
    if (!mod || typeof Worker !== 'function' || /[?&]nowarm\b/.test(location.search)) return;
    setTimeout(() => {
      try {
        const src = 'onmessage=e=>{let x;try{x=new WebAssembly.Instance(e.data,{}).exports}catch(_){close();return}' +
          'if(!x.cogs_warm){close();return}const t=Date.now();let n=0;while(Date.now()-t<1500&&n<1600){x.cogs_warm(48000,32);n+=32}' +
          'postMessage(n);close()}';
        const u = URL.createObjectURL(new Blob([src], { type: 'text/javascript' }));
        const w = new Worker(u);
        w.onmessage = e => { cogs.warmed = e.data; URL.revokeObjectURL(u); };
        w.onerror = () => URL.revokeObjectURL(u);
        w.postMessage(mod);
      } catch (e) {}
    }, 300);
  });
  const workletUrl = inline
    ? Promise.resolve('data:text/javascript;charset=utf-8,' + encodeURIComponent(inline['worklet.js']))
    : fetch(asset('worklet.js')).then(r => r.ok ? r.text() : null)
        .then(t => t ? URL.createObjectURL(new Blob([t], { type: 'text/javascript' })) : asset('worklet.js'))
        .catch(() => asset('worklet.js'));
  // The vsync time of the frame being drawn: the picture's clock steps by it, so it advances evenly frame to frame
  // however long the frame's own work takes before it asks for the heard time.
  let frameT = null;
  { const raf0 = window.requestAnimationFrame.bind(window);
    window.requestAnimationFrame = cb => raf0(t => { frameT = t; cb(t); }); }
  const cogs = window.cogs = {
    ctx: null, node: null, st: null, inbox: [], _taps: null, _balls: null, _state: null, live: false, starting: null, err: '', midiMsg: '', devices: new Map(), keys: 0,
    send(s) { if (this.live) this.node.port.postMessage(enc.encode(s)); },
    poll() {
      if (this.inbox.length) return this.inbox.shift();
      if (this._taps !== null) { const s = this._taps; this._taps = null; return s; }
      if (this._balls !== null) { const s = this._balls; this._balls = null; return s; }
      if (this._state !== null) { const s = this._state; this._state = null; return s; }
      return undefined;
    },
    ready() { return this.live && !!this.st; },
    // How far the audio clock runs ahead of the wall clock, from the worklet's own reports: the least lead seen (a
    // report that came straight after its quantum was made), rising 2 ms a second so it follows the two clocks'
    // drift. A phone that renders sound in big bursts (Android: 120 ms and more) sends a burst of reports, then
    // none: each one alone, or the browser's output timestamp, swings by hundreds of ms; their floor holds still.
    lead(ct) {
      const w = Date.now() / 1000, x = ct - w;
      this._lead = this._lead == null || !(this._leadW > w - 5) ? x : Math.min(x, this._lead + 0.002 * (w - this._leadW));
      this._leadW = w;
    },
    heard() {
      const c = this.ctx; let s = this.st; if (!c || !s || !this.live) { this._h = null; this._hp = 0; return -1; }
      // the shared clock, read whole (seq even and unchanged across the read): the quantum just made, and the floor
      let lead = this._lead;
      if (this.sclk) for (let i = 0; i < 3; i++) {
        const q0 = Atomics.load(this.sseq, 0); if (q0 === 0 || q0 & 1) continue;
        const t = this.sclk[0], ct = this.sclk[1], f = this.sclk[2];
        if (Atomics.load(this.sseq, 0) === q0) { s = { t, ct }; lead = f; this.clkSrc = 'shared'; break; }
      }
      if (!this.clkSrc) this.clkSrc = 'messages';
      const wall = performance.now(), now = frameT !== null && wall - frameT < 50 ? frameT : wall;
      let a;
      const ts = c.getOutputTimestamp && c.getOutputTimestamp();
      if (lead != null) {
        // the audio clock now, by the floor of its lead on the wall clock, less what lies between the device and the speaker
        a = Date.now() / 1000 + lead - (c.outputLatency || 0);
      } else if (ts && ts.contextTime > 0 && ts.performanceTime > 0) {
        a = ts.contextTime + Math.max(0, wall - ts.performanceTime) / 1000;
      } else {
        // Fallback when getOutputTimestamp is unavailable: interpolate smoothly between coarse currentTime steps.
        if (this._ct !== c.currentTime) { this._ct = c.currentTime; this._ctp = wall; }
        a = c.currentTime + Math.min(0.05, Math.max(0, wall - this._ctp) / 1000) - (c.outputLatency || 0) - (c.baseLatency || 0);
      }
      // Allow smooth extrapolation across the worklet snapshot interval (~23ms) instead of clamping to s.t,
      // which froze animation between packets whenever outputLatency < 23ms (macOS/iOS/PipeWire).
      const raw = Math.min(s.t + 0.15, s.t - (s.ct - a));
      if (this._h === null || !Number.isFinite(this._h)) {
        this._h = raw; this._hp = now; return raw;
      }
      // One clock for the picture: it runs on the frame clock (performance.now), never on the audio
      // timestamps directly. getOutputTimestamp/currentTime arrive in buffer-sized steps and jitter by
      // several ms on the web, so following them made every turning part judder. The audio clock only
      // steers this one by its rate (at most ±1.5%, invisible) and resets it after a seek or stall.
      const dt = Math.min(0.25, Math.max(0, (now - this._hp) / 1000));
      this._hp = now;
      const pred = this._h + dt;
      const err = raw - pred;
      this.clk = this.clk || { snaps: 0, e: [] }; this.clk.e.push(err * 1000); if (this.clk.e.length > 240) this.clk.e.shift();
      if (Math.abs(err) > 0.15) { this._h = raw; this.clk.snaps++; }
      else this._h = this._h + dt * (1 + Math.max(-0.015, Math.min(0.015, err * 0.6)));
      return this._h;
    },
    status() {
      const c = this.ctx, names = [...this.devices.values()];
      const audio = this.err ? 'sound failed: ' + this.err : !c ? 'no sound yet: tap anywhere' :
        `sound ${c.sampleRate} Hz · ${(((c.outputLatency || 0) + (c.baseLatency || 0)) * 1000).toFixed(0)} ms out · ${c.state}`;
      return audio + (names.length ? ' · keyboard: ' + names.join(', ') + ` (${this.keys} keys)` : this.midiMsg ? ' · MIDI: ' + this.midiMsg : '');
    },
    buzz(ms) { try { navigator.vibrate && navigator.vibrate(ms); } catch (e) {} },
    // settings kept between visits (the theme)
    prefGet(k) { try { return localStorage.getItem('cogs.' + k); } catch (e) { return null; } },
    prefSet(k, v) { try { localStorage.setItem('cogs.' + k, v); } catch (e) {} },
    async start() {
      // Always try to resume an existing suspended/interrupted AudioContext synchronously inside the gesture handler.
      if (this.ctx && this.ctx.state !== 'running') this.ctx.resume().catch(() => {});
      if (this.starting) return this.starting;
      const AC = window.AudioContext || window.webkitAudioContext;
      if (!AC) { this.err = 'Web Audio is not available in this browser'; return; }
      // ?lat=interactive|balanced|playback|<seconds> overrides the latency hint, for trying it on a device
      const lq = new URLSearchParams(location.search).get('lat');
      const lat = lq && (/^(interactive|balanced|playback)$/.test(lq) ? lq : (+lq > 0 ? +lq : null));
      const c = this.ctx = new AC({ latencyHint: lat || 'balanced' });
      // Unlock audio synchronously while the user gesture is active (required on Safari / iOS).
      c.resume().catch(() => {});
      return this.starting = (async () => {
        try {
          const wasmP = workletMod.then(m => m || compileWorklet());
          // the shared clock: only a cross-origin isolated page may share memory with the worklet
          this.shared = window.crossOriginIsolated && typeof SharedArrayBuffer === 'function' ? new SharedArrayBuffer(32) : null;
          if (this.shared) { this.sseq = new Int32Array(this.shared, 0, 2); this.sclk = new Float64Array(this.shared, 8, 3); }
          const src = await workletUrl;
          await c.audioWorklet.addModule(src);
          const wasm = await wasmP;
          const n = this.node = new AudioWorkletNode(c, 'cogs', { numberOfInputs: 0, numberOfOutputs: 1, outputChannelCount: [2], processorOptions: { wasm, clock: this.shared } });
          const stRe = /^\{"type":"state","t":([^,]+),"ct":([^,]+)/;
          n.port.onmessage = e => {
            const s = dec.decode(e.data);
            if (s.startsWith('{"type":"ready"')) { this.live = true; this.flushSamples(); return; }
            const r = stRe.exec(s);
            if (r) { const t = +r[1], ct = +r[2]; if (Number.isFinite(t) && Number.isFinite(ct)) { this.st = { t, ct }; this.lead(ct); } }
            else { try { const m = JSON.parse(s); this.st = { t: m.t, ct: m.ct }; this.lead(m.ct); } catch (err) {} }
            // Never drop recording events; coalesce stale state/taps/balls snapshots so the main thread
            // only parses the latest state even after a slow frame.
            if (s.includes(',"rec":[')) {
              this.inbox.push(s);
              if (this.inbox.length > 256) this.inbox.splice(0, this.inbox.length - 256);
            } else if (s.includes(',"taps":[')) {
              this._taps = s;
            } else if (s.includes(',"balls":[')) {
              this._balls = s;
            } else {
              this._state = s;
            }
          };
          n.onprocessorerror = () => { this.err = 'the sound stopped (processor error)'; this.live = false; };
          n.connect(c.destination);
          if (c.state !== 'running') await c.resume();
          this.err = '';
        } catch (e) {
          this.err = String(e && e.message || e);
          this.starting = null;
          try { c.close(); } catch (_) {}
          this.ctx = null;
        }
      })();
    },
    // ---- turntable samples: a folder chosen once (Chrome on a computer: remembered across visits), or picked files ----
    smp: { files: new Map(), lists: [], done: [], pend: [], dir: null, grant: false },
    samplesList() { return this.smp.lists.shift(); },
    sampleDone() { return this.smp.done.shift(); },
    audioName: n => /\.(wav|wave|mp3|ogg|oga|opus|flac|m4a|mp4|aac|aif|aiff|webm)$/i.test(n),
    idb(mode, f) {
      return new Promise((ok, no) => {
        const rq = indexedDB.open('cogs', 1);
        rq.onupgradeneeded = () => rq.result.createObjectStore('kv');
        rq.onerror = () => no(rq.error);
        rq.onsuccess = () => { const tx = rq.result.transaction('kv', mode), st = tx.objectStore('kv'), r = f(st); tx.oncomplete = () => ok(r && r.result); tx.onerror = () => no(tx.error); };
      });
    },
    async listDir(h) {
      const files = new Map();
      for await (const [name, e] of h.entries()) if (e.kind === 'file' && this.audioName(name)) files.set(name, e);
      this.smp.files = files; this.smp.dir = h; this.smp.grant = true;
      this.smp.lists.push(JSON.stringify({ folder: h.name, files: [...files.keys()].sort((a, b) => a.toLowerCase() < b.toLowerCase() ? -1 : 1) }));
    },
    async initSamples() {
      if (!window.showDirectoryPicker || !window.indexedDB) return this.smp.lists.push(JSON.stringify({ folder: null, files: [] }));
      try {
        const h = await this.idb('readonly', st => st.get('samples'));
        if (!h) return this.smp.lists.push(JSON.stringify({ folder: null, files: [] }));
        this.smp.dir = h;
        if (await h.queryPermission({ mode: 'read' }) === 'granted') return this.listDir(h);
        // the browser asks again on each visit: the next tap on the folder button grants it
        this.smp.lists.push(JSON.stringify({ folder: h.name + ' (tap to allow)', files: [] }));
      } catch (e) { this.smp.lists.push(JSON.stringify({ folder: null, files: [] })); }
    },
    async pickFolder() {
      try {
        if (window.showDirectoryPicker) {
          const old = this.smp.dir;
          if (old && !this.smp.grant && await old.requestPermission({ mode: 'read' }) === 'granted') return this.listDir(old);
          const h = await showDirectoryPicker({ id: 'cogs-samples', mode: 'read' });
          try { await this.idb('readwrite', st => st.put(h, 'samples')); } catch (e) {}
          return this.listDir(h);
        }
        // no folder picker (phones, Firefox, Safari): pick the files; they last until the page closes
        const inp = document.createElement('input');
        inp.type = 'file'; inp.multiple = true; inp.accept = 'audio/*';
        inp.onchange = () => {
          for (const f of inp.files) this.smp.files.set(f.name, f);
          this.smp.lists.push(JSON.stringify({ folder: 'picked files', files: [...this.smp.files.keys()].sort() }));
        };
        inp.click();
      } catch (e) { if (e.name !== 'AbortError') this.smp.done.push(JSON.stringify({ name: '', err: 'samples folder: ' + e.message })); }
    },
    async loadSample(name) {
      const fail = err => this.smp.done.push(JSON.stringify({ name, err }));
      try {
        const e = this.smp.files.get(name); if (!e) return fail('not in the samples folder');
        const file = e.getFile ? await e.getFile() : e;
        const buf = await file.arrayBuffer();
        const sr = this.ctx ? this.ctx.sampleRate : 48000;
        const ab = await new OfflineAudioContext(2, 1, sr).decodeAudioData(buf);
        const n = Math.min(ab.length, Math.floor(360 * ab.sampleRate));
        const l = ab.getChannelData(0).slice(0, n), r = (ab.numberOfChannels > 1 ? ab.getChannelData(1) : ab.getChannelData(0)).slice(0, n);
        const K = Math.min(4096, n || 1), bins = new Array(K).fill(0);
        for (let i = 0; i < n; i++) { const b = Math.floor(i * K / n), v = Math.max(Math.abs(l[i]), Math.abs(r[i])); if (v > bins[b]) bins[b] = v; }
        // its transients, before the sound is handed to the worklet (which may take the buffers)
        // (four numbers each: where a loop snaps, for the sheet; then start, strength and high-band rise, for keylock)
        let onsets = [], ons = new Float64Array(0);
        try {
          const q = wasm_bindgen.onsets(name, l, r, ab.sampleRate);
          ons = new Float64Array(q.length / 4 * 3);
          for (let i = 0; i < q.length / 4; i++) { onsets.push(q[4 * i]); ons[3 * i] = q[4 * i + 1]; ons[3 * i + 1] = q[4 * i + 2]; ons[3 * i + 2] = q[4 * i + 3]; }
        } catch (e) { console.warn('onsets', e); }
        this.smp.pend.push({ name: enc.encode(name), sr: ab.sampleRate, l, r, ons });
        this.flushSamples();
        this.smp.done.push(JSON.stringify({ name, secs: n / ab.sampleRate, bins: bins.map(v => +v.toFixed(3)), onsets }));
      } catch (err) { fail('can\'t read it: ' + (err && err.message || err)); }
    },
    flushSamples() {
      if (!this.live) return;
      for (const s of this.smp.pend.splice(0)) this.node.port.postMessage(s, [s.l.buffer, s.r.buffer, s.ons.buffer]);
    },
    unloadSample(name) { this.smp.pend = this.smp.pend.filter(s => dec.decode(s.name) !== name); this.send(JSON.stringify({ type: 'unsample', name })); },
    midi(st, d1, d2) { if ((st & 0xf0) === 0x90 && d2 > 0) this.keys++; this.send(`{"type":"midi","d":[${st},${d1},${d2}]}`); },
    // BLE-MIDI packets: a header byte, then timestamped messages; running status and several messages per packet allowed
    bleMidi(d) {
      let i = 1, status = 0;
      while (i < d.length) {
        if (d[i] & 0x80) { i++; if (i < d.length && d[i] & 0x80) { status = d[i]; i++; } }
        if (status === 0xf0) { while (i < d.length && d[i] !== 0xf7) i++; i++; status = 0; continue; }
        if (!status || status >= 0xf0) { i++; continue; }
        const n = (status & 0xe0) === 0xc0 ? 1 : 2; if (i + n > d.length) break;
        this.midi(status, d[i], n > 1 ? d[i + 1] : 0); i += n;
      }
    },
    async connectBluetooth() {
      if (!navigator.bluetooth) { this.midiMsg = 'Bluetooth MIDI is not available in this browser'; return; }
      try {
        const dev = await navigator.bluetooth.requestDevice({ filters: [{ services: [BLE_MIDI_SERVICE] }] });
        if (this.devices.has('ble:' + dev.id)) return;
        this.midiMsg = 'connecting ' + (dev.name || 'device') + '…';
        const server = await dev.gatt.connect(), svc = await server.getPrimaryService(BLE_MIDI_SERVICE), ch = await svc.getCharacteristic(BLE_MIDI_CHAR);
        ch.addEventListener('characteristicvaluechanged', e => this.bleMidi(new Uint8Array(e.target.value.buffer, e.target.value.byteOffset, e.target.value.byteLength)));
        await ch.startNotifications();
        this.devices.set('ble:' + dev.id, dev.name || 'Bluetooth MIDI');
        dev.addEventListener('gattserverdisconnected', () => { this.devices.delete('ble:' + dev.id); this.send('{"type":"midi","d":[176,123,0]}'); this.midiMsg = (dev.name || 'device') + ' disconnected'; });
      } catch (e) { this.midiMsg = e.name === 'NotFoundError' ? 'no device chosen' : 'Bluetooth failed: ' + e.message; }
    },
    async connectWebMidi() {
      if (!navigator.requestMIDIAccess) { this.midiMsg = 'Web MIDI is not available in this browser'; return; }
      try {
        const acc = this.access = this.access || await navigator.requestMIDIAccess();
        const hook = () => {
          for (const k of [...this.devices.keys()]) if (k.startsWith('midi:')) this.devices.delete(k);
          for (const inp of acc.inputs.values()) { if (inp.state !== 'connected') continue; this.devices.set('midi:' + inp.id, inp.name || 'MIDI input');
            inp.onmidimessage = e => { const d = e.data; if (d.length) this.midi(d[0], d[1] || 0, d[2] || 0); }; }
        };
        acc.onstatechange = hook; hook();
        if (![...this.devices.keys()].some(k => k.startsWith('midi:'))) this.midiMsg = 'no MIDI inputs yet';
      } catch (e) { this.midiMsg = 'MIDI is blocked here'; }
    },
    // One button: a phone's keyboard is a Bluetooth one; on a computer, what is plugged in, else Bluetooth.
    async connectMidi() {
      this.start();
      if (navigator.bluetooth && matchMedia('(pointer:coarse)').matches) return this.connectBluetooth();
      await this.connectWebMidi();
      if (navigator.bluetooth && ![...this.devices.keys()].some(k => k.startsWith('midi:'))) this.connectBluetooth();
    },
  };
  // the sound may only start from a gesture
  for (const ev of ['pointerdown', 'touchstart', 'touchend', 'keydown']) addEventListener(ev, () => cogs.start(), { capture: true });
  // A finger arrives twice, as a pointer and as a touch, and eframe passes on both: the stage took the first press for
  // a mouse that never let go, so every later tap was a second finger. Touch alone speaks for fingers.
  for (const ev of ['pointerdown', 'pointermove', 'pointerup', 'pointercancel'])
    addEventListener(ev, e => { if (e.pointerType === 'touch') e.stopPropagation(); }, { capture: true });
  cogs.initSamples();
  // Pre-create an opaque, non-MSAA, zero-depth WebGL2 context before eframe grabs it: egui already performs
  // analytical per-vertex feathering AA and the stage fills opaque bg, so disabling default 4x MSAA + alpha + depth
  // eliminates ~4x Retina framebuffer bandwidth & resolve overhead per frame (vital for 120 FPS ProMotion).
  try {
    const cv = document.getElementById('cogs');
    if (cv) cv.getContext('webgl2', { alpha: false, antialias: false, depth: false, stencil: false, powerPreference: 'high-performance' });
  } catch (e) {}
  // ?hud: a corner readout of the real frame rate (rAF intervals over the last second), the worst frame, frames
  // slower than 1.5x the display's own interval, and the sound's latency, for checking 120 Hz on a device
  if (/[?&]hud\b/.test(location.search)) {
    const el = document.createElement('div');
    el.style.cssText = 'position:fixed;left:4px;bottom:4px;z-index:9;padding:2px 6px;font:11px/1.3 monospace;color:#0f0;background:rgba(0,0,0,.6);pointer-events:none;white-space:pre';
    document.body.appendChild(el);
    const iv = []; let last = 0, shown = 0;
    // the app's own main-thread time per frame: every other rAF callback (eframe's) timed, the HUD's own excluded
    const cpu = []; const raf = window.requestAnimationFrame.bind(window);
    window.requestAnimationFrame = cb => raf(t => { const a = performance.now(); try { cb(t); } finally { cpu.push(performance.now() - a); if (cpu.length > 240) cpu.shift(); } });
    const tick = now => {
      if (last) iv.push(now - last);
      last = now;
      if (now - shown > 500 && iv.length >= 2) {
        shown = now;
        while (iv.length > 240) iv.shift();
        let sum = 0, span = 0, n = 0;
        for (let i = iv.length - 1; i >= 0 && span < 1000; i--) { span += iv[i]; n++; }
        const s = iv.slice(-n).sort((a, b) => a - b), med = s[s.length >> 1], worst = s[s.length - 1];
        for (const x of s) sum += x;
        const slow = s.filter(x => x > med * 1.5).length, c = cogs.ctx;
        const ps = c && c.playbackStats, und = ps && ps.underrunEvents != null ? ` · underruns ${ps.underrunEvents}` : '';
        const cs = cpu.slice(-n).sort((a, b) => a - b), cm = cs.length ? cs.reduce((a, b) => a + b, 0) / cs.length : 0;
        el.textContent = `${(1000 * n / sum).toFixed(0)} fps · worst ${worst.toFixed(1)} ms · slow ${slow}/${n}` +
          `\ncpu ${cm.toFixed(1)} ms · p95 ${(cs[Math.floor(cs.length * 0.95)] || 0).toFixed(1)} · max ${(cs[cs.length - 1] || 0).toFixed(1)}` +
          (cogs.clk && cogs.clk.e.length ? (() => { const e = cogs.clk.e; const rms = Math.sqrt(e.reduce((a, x) => a + x * x, 0) / e.length), mx = Math.max(...e.map(Math.abs)); return `\nclock (${cogs.clkSrc || '-'}) off ${rms.toFixed(1)} ms rms · max ${mx.toFixed(0)} · jumps ${cogs.clk.snaps}`; })() : '') +
          (c ? `\naudio ${(((c.outputLatency || 0) + (c.baseLatency || 0)) * 1000).toFixed(0)} ms (base ${((c.baseLatency || 0) * 1000).toFixed(1)}) · ${c.state}${und}` : '\naudio: tap to start');
      }
      raf(tick);
    };
    raf(tick);
  }
  (async () => {
    await wasm_bindgen(inline ? { module_or_path: b64(inline['cogs_bg.wasm']) } : { module_or_path: asset('cogs_bg.wasm') });
    wasm_bindgen.start('cogs');
  })();
})();
