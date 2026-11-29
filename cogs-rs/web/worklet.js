// The web build's sound: an AudioWorkletProcessor running cogs_worklet.wasm (crates/cogs-worklet), which owns the
// machine and the engine (link.rs). The wasm bytes come in processorOptions.wasm; messages from the page are UTF-8
// bytes (the worklet scope may have no TextEncoder), state goes back the same way, one message every 8 quanta.
// A turntable's sample comes as an object with its channels as Float32Arrays.
class CogsProcessor extends AudioWorkletProcessor {
  constructor(o) {
    super();
    const mod = o.processorOptions.wasm instanceof WebAssembly.Module ? o.processorOptions.wasm : new WebAssembly.Module(o.processorOptions.wasm);
    const x = this.x = new WebAssembly.Instance(mod, {}).exports;
    x.cogs_init(sampleRate);
    this.port.onmessage = e => {
      const b = e.data;
      // a turntable's sample: { name: UTF-8 bytes, sr, l, r } (Float32Arrays), copied into the engine's memory
      if (b && b.l instanceof Float32Array) {
        const n = b.l.length, pl = x.cogs_sample_alloc(n), pr = x.cogs_sample_right();
        new Float32Array(x.memory.buffer, pl, n).set(b.l); new Float32Array(x.memory.buffer, pr, n).set(b.r);
        // its attacks, found on the page (start, strength, high-band rise each), so the audio thread need not
        const m = b.ons ? b.ons.length / 3 : 0;
        if (m > 0) new Float64Array(x.memory.buffer, x.cogs_onsets_alloc(m), 3 * m).set(b.ons);
        const q = x.cogs_inbox(b.name.length); new Uint8Array(x.memory.buffer, q, b.name.length).set(b.name); x.cogs_sample_add(b.name.length, b.sr);
        return;
      }
      if (!(b instanceof Uint8Array)) return;
      const p = x.cogs_inbox(b.length); new Uint8Array(x.memory.buffer, p, b.length).set(b); x.cogs_message(b.length);
    };
    // The shared clock (a SharedArrayBuffer, when the page is cross-origin isolated), written every quantum as the
    // native app's audio thread writes its heard time: seq (odd while writing), then the sim time at this quantum's
    // end, the context time of that end, and the floor of (context time - wall time): the lead the audio clock has
    // when a quantum is made just as it is needed. A phone that renders in bursts makes many quanta at once and then
    // none; the floor stays still through that, rising 2 ms a second to follow the clocks' drift.
    this.seq = null; this.clk = null; this.floor = null; this.floorW = 0;
    if (o.processorOptions.clock) { this.seq = new Int32Array(o.processorOptions.clock, 0, 2); this.clk = new Float64Array(o.processorOptions.clock, 8, 3); }
    this.buf = null; this.pl = 0; this.pr = 0; this.vl = null; this.vr = null;
    this.port.postMessage(new Uint8Array([123, 34, 116, 121, 112, 101, 34, 58, 34, 114, 101, 97, 100, 121, 34, 125])); // {"type":"ready"}
  }
  process(inputs, outputs) {
    const o = outputs[0], x = this.x;
    const pl = x.cogs_block(currentTime), pr = x.cogs_right(), m = x.memory.buffer;
    if (m !== this.buf || pl !== this.pl || pr !== this.pr) {
      this.buf = m; this.pl = pl; this.pr = pr;
      this.vl = new Float32Array(m, pl, 128); this.vr = new Float32Array(m, pr, 128);
    }
    o[0].set(this.vl); if (o[1]) o[1].set(this.vr);
    if (this.clk) {
      const st = x.cogs_sim_t();
      if (st === st) {
        const ct = currentTime + 128 / sampleRate, w = Date.now() / 1000, d = ct - w;
        this.floor = this.floor === null || w - this.floorW > 5 ? d : Math.min(d, this.floor + 0.002 * (w - this.floorW));
        this.floorW = w;
        Atomics.add(this.seq, 0, 1); this.clk[0] = st; this.clk[1] = ct; this.clk[2] = this.floor; Atomics.add(this.seq, 0, 1);
      }
    }
    const n = x.cogs_outbox_len();
    if (n) {
      const msg = new Uint8Array(x.memory.buffer, x.cogs_outbox_ptr(), n).slice();
      x.cogs_outbox_clear();
      this.port.postMessage(msg, [msg.buffer]);
    }
    return true;
  }
}
registerProcessor('cogs', CogsProcessor);
