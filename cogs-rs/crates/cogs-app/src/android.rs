//! Android: AAudio for sound (low-latency, exclusive where the phone allows), a NativeActivity for the window, and a
//! thin Kotlin layer (MainActivity, MidiHub) for Bluetooth permission and MIDI devices, which hands every message to
//! `Native.midi` here.
use crate::{aaudio, midi, play, ui};
use winit::platform::android::activity::AndroidApp;
use jni::{objects::{JClass, JObject, JString}, sys::{jboolean, jint}, JNIEnv, JavaVM};
use std::sync::{atomic::Ordering::Relaxed, Arc, Mutex, OnceLock};

/// The running app's, replaced if the system recreates the activity in the same process.
static SHARED: Mutex<Option<Arc<play::Shared>>> = Mutex::new(None);
static STATUS: OnceLock<Arc<Mutex<String>>> = OnceLock::new();

#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_midi(_env: JNIEnv, _c: JClass, st: jint, d1: jint, d2: jint) {
    // parked, nothing would read it until the sound comes back, and it would all play at that moment
    if let (Ok(g), Some(m)) = (SHARED.lock(), midi::decode(st as u8, d1 as u8, d2 as u8)) { if let Some(sh) = g.as_ref().filter(|s| !s.idle.load(Relaxed)) { sh.midi(m) } }
}

/// The activity's lifecycle (1 resume, 2 pause, 3 start, 4 stop, 5 first window focus), for the audio supervisor.
#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_lifecycle(_env: JNIEnv, _c: JClass, what: jint) { aaudio::lifecycle(what) }

/// The machine is running, for the activity deciding whether leaving needs the playback service.
#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_playing(_env: JNIEnv, _c: JClass) -> jboolean {
    let sh = SHARED.lock().ok().and_then(|g| g.clone());
    sh.map(|s| !s.paused.load(Relaxed)).unwrap_or(false) as jboolean
}

/// The media output is Bluetooth, from the activity at launch and whenever outputs come or go.
#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_route(_env: JNIEnv, _c: JClass, bluetooth: jboolean) { aaudio::route(bluetooth != 0) }

/// The notification's and media session's buttons: 1 play, 2 pause, 3 stop.
#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_control(_env: JNIEnv, _c: JClass, what: jint) { aaudio::control(what) }

#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_status(mut env: JNIEnv, _c: JClass, text: JString, _connected: jboolean) {
    if let (Some(s), Ok(t)) = (STATUS.get(), env.get_string(&text)) { if let Ok(mut s) = s.lock() { *s = t.into() } }
}

/// The window's insets in pixels, from the activity, whenever they change.
#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_insets(_env: JNIEnv, _c: JClass, top: jint, bottom: jint) {
    ui::SAFE_PX[0].store(top.max(0) as u32, std::sync::atomic::Ordering::Relaxed);
    ui::SAFE_PX[1].store(bottom.max(0) as u32, std::sync::atomic::Ordering::Relaxed);
}

/// A picked file's text (or why there is none), for the UI to open.
#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_fileText(mut env: JNIEnv, _c: JClass, text: JString, error: JString) {
    let get = |env: &mut JNIEnv, s: &JString| if s.is_null() { None } else { env.get_string(s).ok().map(String::from) };
    let r = match (get(&mut env, &text), get(&mut env, &error)) { (Some(t), _) => Ok(t), (None, Some(e)) => Err(e), (None, None) => Err(String::new()) };
    if let Ok(mut f) = ui::FILE_IN.lock() { *f = Some(r) }
}

/// A file of the samples folder, read for a turntable: decoded here, on the thread that read it, into the session's
/// samples; the UI is told (its picture, or why not) through `ui::SAMPLE_IN`.
#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_sampleBytes(mut env: JNIEnv, _c: JClass, name: JString, bytes: jni::objects::JByteArray, error: JString) -> jboolean {
    let get = |env: &mut JNIEnv, s: &JString| if s.is_null() { None } else { env.get_string(s).ok().map(String::from) };
    let (n, e) = (get(&mut env, &name).unwrap_or_default(), get(&mut env, &error));
    let data = if bytes.is_null() { None } else { env.convert_byte_array(&bytes).ok() };
    let r = match (data, e) {
        (Some(b), _) => {
            let sh = SHARED.lock().ok().and_then(|g| g.clone());
            match (crate::sample::decode(b, &n), sh) {
                (Ok(s), Some(sh)) => {
                    log::info!("sample {n}: {:.1} s at {} Hz", s.secs(), s.sr);
                    let ons = cogs_dsp::onset::detect(&s);
                    let p = crate::stage::deck::Peaks::with_onsets(&s, &ons);
                    sh.add_sample_with(&n, s, ons);
                    Ok(p)
                }
                // what this cannot decode (Opus, HE-AAC) the phone's own decoders are asked next: say so
                (Err(e), _) => { log::info!("sample {n}: {e}; trying the phone's decoder"); return 0 }
                (_, None) => Err("the sound is not running".into()),
            }
        }
        (_, Some(e)) => Err(e),
        _ => Err("could not read the file".into()),
    };
    if let Ok(mut f) = ui::SAMPLE_IN.lock() { f.push((n, r)) }
    1
}

/// A sample the phone's own decoder (MediaCodec) is turning into 16-bit PCM, arriving in chunks: its name, rate,
/// channels, the two channels so far, and a reusable JNI scratch buffer.
struct PcmState {
    name: String,
    sr: f64,
    ch: usize,
    l: Vec<f32>,
    r: Vec<f32>,
    buf: Vec<i16>,
}
static PCM: Mutex<Option<PcmState>> = Mutex::new(None);
#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_pcmBegin(mut env: JNIEnv, _c: JClass, name: JString, rate: jint, channels: jint) {
    let n: String = env.get_string(&name).map(String::from).unwrap_or_default();
    let sr = rate.max(1) as f64;
    let init_cap = ((sr as usize).saturating_mul(16)).min((crate::sample::MAX_SECS * sr) as usize);
    if let Ok(mut p) = PCM.lock() {
        *p = Some(PcmState {
            name: n,
            sr,
            ch: channels.max(1) as usize,
            l: Vec::with_capacity(init_cap),
            r: Vec::with_capacity(init_cap),
            buf: Vec::new(),
        });
    }
}
/// More interleaved frames; false once the sample is as long as a sample may be (stop decoding).
#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_pcmChunk(env: JNIEnv, _c: JClass, data: jni::objects::JShortArray, len: jint) -> jboolean {
    let Ok(mut g) = PCM.lock() else { return 0 };
    let Some(p) = g.as_mut() else { return 0 };
    let n = len.max(0) as usize;
    if p.buf.len() < n { p.buf.resize(n, 0); }
    if env.get_short_array_region(&data, 0, &mut p.buf[..n]).is_err() { return 0 }
    let max = (crate::sample::MAX_SECS * p.sr) as usize;
    let ch = p.ch;
    let frames = (n / ch).min(max.saturating_sub(p.l.len()));
    p.l.reserve(frames);
    p.r.reserve(frames);
    const INV: f32 = 1.0 / 32768.0;
    for f in p.buf[..frames * ch].chunks_exact(ch) {
        p.l.push(f[0] as f32 * INV);
        p.r.push(if ch > 1 { f[1] } else { f[0] } as f32 * INV);
    }
    if p.l.len() >= max { return 0 }
    1
}
/// The decode is over: keep the sample, or say why there is none.
#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_pcmEnd(mut env: JNIEnv, _c: JClass, error: JString) {
    let err: Option<String> = if error.is_null() { None } else { env.get_string(&error).ok().map(String::from) };
    let Some(PcmState { name: n, sr, mut l, mut r, .. }) = PCM.lock().ok().and_then(|mut p| p.take()) else { return };
    let res = match err {
        Some(e) => Err(e),
        None if l.is_empty() => Err("it decoded to nothing".into()),
        None => match SHARED.lock().ok().and_then(|g| g.clone()) {
            Some(sh) => {
                l.shrink_to_fit(); r.shrink_to_fit();
                let s = cogs_dsp::Sample { l, r, sr };
                log::info!("sample {n} (phone decoder): {:.1} s at {} Hz", s.secs(), s.sr);
                let ons = cogs_dsp::onset::detect(&s);
                    let p = crate::stage::deck::Peaks::with_onsets(&s, &ons);
                sh.add_sample_with(&n, s, ons);
                Ok(p)
            }
            None => Err("the sound is not running".into()),
        },
    };
    if let Ok(mut f) = ui::SAMPLE_IN.lock() { f.push((n, res)) }
}

/// The samples folder's name (null: none chosen, or it can no longer be read) and its audio files, one per line.
#[no_mangle]
pub extern "system" fn Java_help_techmate_cogs_Native_sampleList(mut env: JNIEnv, _c: JClass, folder: JString, names: JString) {
    let get = |env: &mut JNIEnv, s: &JString| if s.is_null() { None } else { env.get_string(s).ok().map(String::from) };
    let folder = get(&mut env, &folder);
    let files = get(&mut env, &names).unwrap_or_default().lines().filter(|l| !l.is_empty()).map(String::from).collect();
    if let Ok(mut l) = ui::SAMPLE_LIST.lock() { *l = Some((folder, files)) }
}

/// Call a method on the activity from any thread.
fn call_activity(vm: usize, act: usize, name: &str, sig: &str, args: &[jni::objects::JValue]) {
    let Ok(vm) = (unsafe { JavaVM::from_raw(vm as *mut _) }) else { return };
    let Ok(mut env) = vm.attach_current_thread() else { return };
    let act = unsafe { JObject::from_raw(act as jni::sys::jobject) };
    if let Err(e) = env.call_method(&act, name, sig, args) { log::error!("{name}: {e}") }
}

/// The launch's `--es audio ...` (aaudio.rs): `adb shell am start -S -n help.techmate.cogs/.MainActivity --es audio probe`.
fn intent_audio(vm: usize, act: usize) -> String {
    let run = || -> jni::errors::Result<String> {
        let vm = unsafe { JavaVM::from_raw(vm as *mut _) }?;
        let mut env = vm.attach_current_thread()?;
        let act = unsafe { JObject::from_raw(act as jni::sys::jobject) };
        let intent = env.call_method(&act, "getIntent", "()Landroid/content/Intent;", &[])?.l()?;
        if intent.is_null() { return Ok(String::new()) }
        let key = env.new_string("audio")?;
        let v = env.call_method(&intent, "getStringExtra", "(Ljava/lang/String;)Ljava/lang/String;", &[(&key).into()])?.l()?;
        if v.is_null() { return Ok(String::new()) }
        let s: String = env.get_string(&JString::from(v))?.into();
        Ok(s)
    };
    run().unwrap_or_default()
}

/// What the phone says about its output, for reading beside what each stream is granted.
fn log_audio_device(vm: usize, act: usize) {
    let run = || -> jni::errors::Result<()> {
        let vm = unsafe { JavaVM::from_raw(vm as *mut _) }?;
        let mut env = vm.attach_current_thread()?;
        let act = unsafe { JObject::from_raw(act as jni::sys::jobject) };
        let name = env.new_string("audio")?;
        let am = env.call_method(&act, "getSystemService", "(Ljava/lang/String;)Ljava/lang/Object;", &[(&name).into()])?.l()?;
        let mut line = String::from("audio device:");
        for key in ["android.media.property.OUTPUT_SAMPLE_RATE", "android.media.property.OUTPUT_FRAMES_PER_BUFFER", "android.media.property.SUPPORT_AUDIO_SOURCE_UNPROCESSED"] {
            let k = env.new_string(key)?;
            let v = env.call_method(&am, "getProperty", "(Ljava/lang/String;)Ljava/lang/String;", &[(&k).into()])?.l()?;
            let s: String = if v.is_null() { "-".into() } else { env.get_string(&JString::from(v))?.into() };
            line += &format!(" {}={s}", key.rsplit('.').next().unwrap_or(key));
        }
        let pm = env.call_method(&act, "getPackageManager", "()Landroid/content/pm/PackageManager;", &[])?.l()?;
        for f in ["android.hardware.audio.low_latency", "android.hardware.audio.pro"] {
            let k = env.new_string(f)?;
            let has = env.call_method(&pm, "hasSystemFeature", "(Ljava/lang/String;)Z", &[(&k).into()])?.z()?;
            line += &format!(" {}={has}", f.rsplit('.').next().unwrap_or(f));
        }
        log::info!("{line}");
        Ok(())
    };
    if let Err(e) = run() { log::warn!("audio device: {e}") }
}

#[no_mangle]
fn android_main(app: AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("cogs"));
    let status = STATUS.get_or_init(|| Arc::new(Mutex::new("No keyboard · tap Connect".into()))).clone();
    let (vm, act) = (app.vm_as_ptr() as usize, app.activity_as_ptr() as usize);
    let opts = aaudio::Options::parse(&intent_audio(vm, act));
    log_audio_device(vm, act);
    if opts.bench { aaudio::bench() }
    if opts.probe { aaudio::probe("early", &opts) }
    let data = app.internal_data_path();
    // a panic ends the app (panic = abort): say where in the log, and keep it for the next launch to show
    if let Some(d) = data.clone() {
        let file = d.join("crash.txt");
        if let Ok(last) = std::fs::read_to_string(&file) {
            log::warn!("the last run ended in a panic: {last}");
            if let Ok(mut s) = status.lock() { *s = format!("Last run crashed: {}", last.lines().next().unwrap_or("")) }
            let _ = std::fs::remove_file(&file);
        }
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let thread = std::thread::current().name().unwrap_or("?").to_string();
            let line = format!("{info} (thread {thread}, {})", env!("CARGO_PKG_VERSION"));
            log::error!("panic: {line}");
            let _ = std::fs::write(&file, &line);
            prev(info);
        }));
    }
    // the theme chosen last (ui.rs keeps it)
    if let Some(t) = data.as_ref().and_then(|d| std::fs::read_to_string(d.join("theme")).ok()) { crate::stage::theme::set_theme(&t); }
    // The world as it was left; the first launch (or a save that no longer loads) starts on the default world.
    let saved = data.as_ref().and_then(|d| std::fs::read_to_string(d.join("world.json")).ok()).and_then(|s| cogs_sim::World::from_str(&s).ok());
    // `world=N` in the launch options starts on a shipped world, for testing
    let forced = opts.world.and_then(|i| crate::WORLDS.get(i)).and_then(|w| cogs_sim::World::from_str(w.1).ok());
    let world = forced.or(saved).unwrap_or_else(|| cogs_sim::World::from_str(crate::WORLDS[0].1).unwrap_or_else(|_| cogs_sim::World::demo()));
    // The stream first: the engine runs at the rate it is granted. The engine is made here, off the audio thread.
    let stream = aaudio::open_best(&opts, None);
    let sr = stream.as_ref().map_or(48000, |s| s.info.rate) as f32;
    let (sh, render) = play::start(world, sr);
    if let Ok(mut g) = SHARED.lock() { *g = Some(sh.clone()) }
    if opts.stats || opts.probe { aaudio::log_stats(sh.clone()) }
    let st = status.clone();
    let first = if opts.probe { drop(stream); None } else { stream };
    let audio = aaudio::supervise(first, render, sh.clone(), opts, sr as i32, move || { if let Ok(mut s) = st.lock() { *s = "Audio failed to open".into() } });
    let connect = Box::new(move || call_activity(vm, act, "connectMidi", "()V", &[]));
    let leave: Box<dyn Fn()> = Box::new(move || call_activity(vm, act, "leaveApp", "()V", &[]));
    let open_file: Box<dyn Fn()> = Box::new(move || call_activity(vm, act, "openFile", "()V", &[]));
    let pick_folder: Box<dyn Fn()> = Box::new(move || call_activity(vm, act, "pickSampleFolder", "()V", &[]));
    let load_sample: Box<dyn Fn(&str)> = Box::new(move |name| {
        let Ok(jvm) = (unsafe { JavaVM::from_raw(vm as *mut _) }) else { return };
        let Ok(mut env) = jvm.attach_current_thread() else { return };
        let Ok(n) = env.new_string(name) else { return };
        let act = unsafe { JObject::from_raw(act as jni::sys::jobject) };
        if let Err(e) = env.call_method(&act, "loadSample", "(Ljava/lang/String;)V", &[(&n).into()]) { log::error!("loadSample: {e}") }
    });
    // the samples folder as it was left: its listing, so the saved world's decks load their samples
    call_activity(vm, act, "listSamples", "()V", &[]);
    let save_file: Box<dyn Fn(&str, &str)> = Box::new(move |name, text| {
        let Ok(jvm) = (unsafe { JavaVM::from_raw(vm as *mut _) }) else { return };
        let Ok(mut env) = jvm.attach_current_thread() else { return };
        let (Ok(n), Ok(t)) = (env.new_string(name), env.new_string(text)) else { return };
        let act = unsafe { JObject::from_raw(act as jni::sys::jobject) };
        if let Err(e) = env.call_method(&act, "saveFile", "(Ljava/lang/String;Ljava/lang/String;)V", &[(&n).into(), (&t).into()]) { log::error!("saveFile: {e}") }
    });
    let sh_end = sh.clone();
    let opts = eframe::NativeOptions { android_app: Some(app), ..Default::default() };
    let _ = eframe::run_native("cogs", opts, Box::new(move |_cc| { let mut a = ui::App::new(sh, status, connect); a.data = data; a.open_file = Some(open_file); a.pick_folder = Some(pick_folder); a.load_sample = Some(load_sample); a.save_file = Some(save_file); a.leave = Some(leave); Ok(Box::new(a)) }));
    sh_end.running.store(false, std::sync::atomic::Ordering::Relaxed);
    let _ = audio.join();
}
