//! The audio worklet's wasm: `cogs_app::link::AudioSide` behind a few C-ABI exports for web/worklet.js.
//! Single-threaded (the worklet's own thread); the state lives in one static.
use cogs::link::{AudioSide, QUANTUM};

static mut SIDE: Option<AudioSide> = None;
static mut INBOX: Vec<u8> = Vec::new();

#[allow(static_mut_refs)]
fn side() -> &'static mut AudioSide { unsafe { SIDE.as_mut().expect("cogs_init first") } }

/// Make the engine and an empty machine (slow: call it from the processor's constructor).
#[no_mangle]
pub extern "C" fn cogs_init(sample_rate: f32) { unsafe { SIDE = Some(AudioSide::new(sample_rate)) } }

/// Room for a message of `len` bytes; write it there, then call `cogs_message(len)`.
#[no_mangle]
#[allow(static_mut_refs)]
pub extern "C" fn cogs_inbox(len: usize) -> *mut u8 {
    unsafe { INBOX.clear(); INBOX.resize(len, 0); INBOX.as_mut_ptr() }
}
#[no_mangle]
#[allow(static_mut_refs)]
pub extern "C" fn cogs_message(len: usize) {
    let bytes = unsafe { &INBOX[..len.min(INBOX.len())] };
    if let Ok(s) = std::str::from_utf8(bytes) { side().message(s) }
}

/// Render one quantum; returns where its 2 × 128 samples are (left, then right). `ct`: the worklet's currentTime.
#[no_mangle]
pub extern "C" fn cogs_block(ct: f64) -> *const f32 {
    let s = side();
    s.block(ct);
    s.l.as_ptr()
}
/// The sim time after the last quantum, for the page's shared clock (NaN if the world was busy).
#[no_mangle]
pub extern "C" fn cogs_sim_t() -> f64 { side().sim_t() }
/// The right channel of the last quantum.
#[no_mangle]
pub extern "C" fn cogs_right() -> *const f32 { side().r.as_ptr() }
#[no_mangle]
pub extern "C" fn cogs_quantum() -> usize { QUANTUM }

/// A state message for the UI after the last quantum: its length (0: none), at `cogs_outbox_ptr()`.
#[no_mangle]
pub extern "C" fn cogs_outbox_len() -> usize { side().outbox().map_or(0, |s| s.len()) }
#[no_mangle]
pub extern "C" fn cogs_outbox_ptr() -> *const u8 { side().outbox().map_or(std::ptr::null(), |s| s.as_ptr()) }
#[no_mangle]
pub extern "C" fn cogs_outbox_clear() { side().clear_outbox() }

/// A turntable's sample from the page, `frames` long: write its left channel at the pointer returned, its right at
/// `cogs_sample_right()`, its name through `cogs_inbox`, then call `cogs_sample_add`.
static mut SAMPLE: (Vec<f32>, Vec<f32>) = (Vec::new(), Vec::new());
#[no_mangle]
#[allow(static_mut_refs)]
pub extern "C" fn cogs_sample_alloc(frames: usize) -> *mut f32 {
    unsafe { SAMPLE = (vec![0.; frames], vec![0.; frames]); SAMPLE.0.as_mut_ptr() }
}
#[no_mangle]
#[allow(static_mut_refs)]
pub extern "C" fn cogs_sample_right() -> *mut f32 { unsafe { SAMPLE.1.as_mut_ptr() } }
/// The next sample's attacks, `n` of them, three numbers each (start seconds, strength, high-band rise): written at
/// the pointer returned before `cogs_sample_add`. None given, it has none (they are never found here, on the audio
/// thread).
static mut ONSETS: Vec<f64> = Vec::new();
#[no_mangle]
#[allow(static_mut_refs)]
pub extern "C" fn cogs_onsets_alloc(n: usize) -> *mut f64 {
    unsafe { ONSETS = vec![0.; 3 * n]; ONSETS.as_mut_ptr() }
}
#[no_mangle]
#[allow(static_mut_refs)]
pub extern "C" fn cogs_sample_add(name_len: usize, sr: f64) {
    let (l, r) = unsafe { std::mem::take(&mut SAMPLE) };
    let q = unsafe { std::mem::take(&mut ONSETS) };
    let ons = q.chunks_exact(3).map(|c| cogs_dsp::onset::Onset { t: c[0], strength: c[1] as f32, hf: c[2] as f32 }).collect();
    let name = unsafe { String::from_utf8_lossy(&INBOX[..name_len.min(INBOX.len())]).into_owned() };
    side().sh.add_sample_with(&name, cogs_dsp::Sample { l, r, sr }, ons);
}

/// Warming, for a Worker holding this same module before the first tap: a throwaway machine playing the shipped world,
/// `quanta` blocks per call. V8 tiers wasm up per module, and a module posted to the worklet shares that code, so the
/// worklet's first seconds run optimized code instead of stalling on lazy compiles and baseline code (20-30 ms quanta
/// cold). Never called in the worklet itself; its state lives apart from `SIDE`.
static mut WARM: Option<(AudioSide, u64)> = None;
#[no_mangle]
#[allow(static_mut_refs)]
pub extern "C" fn cogs_warm(sample_rate: f32, quanta: usize) {
    let (s, q) = unsafe {
        WARM.get_or_insert_with(|| {
            let mut s = AudioSide::new(sample_rate);
            s.message(&format!(r#"{{"type":"world","t":0,"paused":false,"at_start":false,"world":{}}}"#, cogs::WORLDS[0].1));
            (s, 0)
        })
    };
    for _ in 0..quanta {
        s.block(*q as f64 * QUANTUM as f64 / sample_rate as f64);
        s.clear_outbox();
        *q += 1;
    }
}
