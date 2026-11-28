//! Renders every factory wave preset, filter stability stress cases, and modal bodies in f32
//! for exact before/after rms_diff & max_diff comparison.
//!   cargo run --release -p cogs-dsp --example synth_parity -- --dump /tmp/golden
//!   cargo run --release -p cogs-dsp --example synth_parity -- --check /tmp/golden

use cogs_dsp::{
    modal::{ModalVoice, BODIES},
    patch::WavePatch,
    verb::V_WET,
    Cmd, CompiledPatch, Engine, Sends, SpaceParams, WAVE_PRESET_NAMES,
};
use std::path::Path;
use std::sync::Arc;

const FS: f32 = 48_000.0;

fn render_cmds(secs: f32, cmds: &[(f32, Cmd)]) -> (Vec<f32>, Vec<f32>) {
    let mut e = Engine::new(FS);
    e.set_raw(true);
    let mut sp = SpaceParams::default();
    sp.verb.0[V_WET] = 0.0;
    e.command(Cmd::Space(sp));
    let n = (secs * FS) as usize;
    let (mut l, mut r) = (vec![0f32; n], vec![0f32; n]);
    let mut sorted = cmds.to_vec();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut ci = 0;
    let block = 128;
    let mut done = 0;
    while done < n {
        let m = block.min(n - done);
        while ci < sorted.len() && ((sorted[ci].0 * FS) as usize) < done + m {
            let at = (sorted[ci].0 * FS) as u64;
            let c = match sorted[ci].1.clone() {
                Cmd::Note { part, key, midi, amp, vel, pan, hold, dark, sends, .. } => {
                    Cmd::Note { at, part, key, midi, amp, vel, pan, hold, dark, sends }
                }
                Cmd::Off { key, .. } => Cmd::Off { at, key },
                Cmd::Modal { key, voice, midi, amp, pan, x, hold, dark, sends, .. } => {
                    Cmd::Modal { at, key, voice, midi, amp, pan, x, hold, dark, sends }
                }
                other => other,
            };
            e.command(c);
            ci += 1;
        }
        e.process(&mut l[done..done + m], &mut r[done..done + m]);
        done += m;
    }
    (l, r)
}

fn note(part: u32, key: u32, midi: f32, amp: f32, hold: f32) -> Cmd {
    Cmd::Note { at: 0, part, key, midi, amp, vel: amp, pan: 0., hold, dark: 0., sends: Sends::default() }
}

fn build_cases() -> Vec<(String, f32, Vec<(f32, Cmd)>)> {
    let mut cases = Vec::new();
    let arp = |part| -> Vec<(f32, Cmd)> {
        (0..8)
            .map(|i| (i as f32 * 0.25, note(part, i, [60., 64., 67., 72.][i as usize % 4], 0.8, 0.2)))
            .collect()
    };

    // All 8 factory presets
    for name in WAVE_PRESET_NAMES {
        let cp = Arc::new(CompiledPatch::new(&WavePatch::preset(name).unwrap()));
        let mut cmds = vec![(0.0, Cmd::Patch { part: 1, patch: cp })];
        if ["pad", "super saw"].contains(&name) {
            for (i, m) in [48., 55., 60., 64.].iter().enumerate() {
                cmds.push((0.0, note(1, i as u32, *m, 0.8, 2.0)));
            }
        } else {
            cmds.extend(arp(1));
        }
        cases.push((format!("patch_{}", name.replace(' ', "_")), 4.0, cmds));
    }

    // Sub bass test (sub osc + amp_on)
    {
        let mut p = WavePatch::preset("init").unwrap();
        p.set("sub.level", 0.7);
        p.set("sub.oct", -1.0);
        p.set("noise.level", 0.15);
        p.amp_on = true;
        p.set("amp.a", 0.02);
        p.set("amp.d", 0.3);
        p.set("amp.s", 0.6);
        p.set("amp.r", 0.4);
        let cp = Arc::new(CompiledPatch::new(&p));
        let mut cmds = vec![(0.0, Cmd::Patch { part: 1, patch: cp })];
        cmds.extend(arp(1));
        cases.push(("extra_sub_amp_on".into(), 3.0, cmds));
    }

    // High-resonance & extreme cutoff stability test across all 7 filter types
    for ft in 1..=7u8 {
        let mut p = WavePatch::preset("init").unwrap();
        p.osc[0].filter = ft;
        p.set("osc1.pos", 0.667);
        p.set("osc1.uni", 3.0);
        p.set("osc1.detune", 0.3);
        p.set("osc1.cut", if ft % 2 == 0 { 16000.0 } else { 120.0 });
        p.set("osc1.res", 0.98);
        p.set("osc1.famt", if ft % 2 == 0 { -0.5 } else { 0.8 });
        p.set("osc1.fa", 0.05);
        p.set("osc1.fd", 0.8);
        p.set("osc1.fs", 0.2);
        p.set("osc1.drive", 0.3);
        let cp = Arc::new(CompiledPatch::new(&p));
        let cmds = vec![
            (0.0, Cmd::Patch { part: 1, patch: cp }),
            (0.0, note(1, 1, 48.0, 0.8, 1.5)),
            (0.4, note(1, 2, 72.0, 0.8, 1.2)),
        ];
        cases.push((format!("filter_hiq_ft{ft}"), 2.5, cmds));
    }

    // All 5 modal bodies (12 partials)
    for (bi, bname) in BODIES.iter().enumerate() {
        let mut mv = ModalVoice::default();
        mv.body = bi as u8;
        mv.partials = 12;
        mv.decay = 2.0;
        let cmds: Vec<(f32, Cmd)> = [60., 64., 67.]
            .iter()
            .enumerate()
            .map(|(i, m)| {
                (
                    i as f32 * 0.25,
                    Cmd::Modal {
                        at: 0, key: 100 + i as u32, voice: mv, midi: *m, amp: 0.8,
                        pan: i as f32 * 0.5 - 0.5, x: 0.7, hold: 0., dark: 0., sends: Sends::default(),
                    },
                )
            })
            .collect();
        cases.push((format!("modal_{bname}"), 3.0, cmds));
    }

    cases
}

fn write_f32(path: &Path, l: &[f32], r: &[f32]) {
    let mut bytes = Vec::with_capacity((l.len() + r.len()) * 4);
    for &x in l.iter().chain(r.iter()) {
        bytes.extend_from_slice(&x.to_le_bytes());
    }
    std::fs::write(path, bytes).unwrap();
}

fn read_f32(path: &Path) -> Vec<f32> {
    let bytes = std::fs::read(path).unwrap();
    bytes.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(|s| s.as_str()).unwrap_or("--check");
    let dir = Path::new(args.get(2).map(|s| s.as_str()).unwrap_or("/tmp/synth-pass-baseline/f32"));
    let cases = build_cases();

    if mode == "--dump" {
        std::fs::create_dir_all(dir).unwrap();
        for (name, secs, cmds) in &cases {
            let (l, r) = render_cmds(*secs, cmds);
            let nan = l.iter().chain(r.iter()).any(|x| !x.is_finite());
            let pk = l.iter().chain(r.iter()).fold(0f32, |a, &x| a.max(x.abs()));
            assert!(!nan, "{name} produced NaN/Inf!");
            write_f32(&dir.join(format!("{name}.f32")), &l, &r);
            println!("dumped {name:<24} peak={pk:.4}  len={}", l.len());
        }
    } else {
        let mut worst_patch = (String::new(), 0.0f64);
        println!("{:<24} | {:>10} | {:>10} | {:>8} | status", "case", "rms_diff", "max_diff", "peak");
        println!("{}", "-".repeat(72));
        for (name, secs, cmds) in &cases {
            let (l, r) = render_cmds(*secs, cmds);
            let nan = l.iter().chain(r.iter()).any(|x| !x.is_finite());
            let pk = l.iter().chain(r.iter()).fold(0f32, |a, &x| a.max(x.abs()));
            let ref_buf = read_f32(&dir.join(format!("{name}.f32")));
            let mut sq = 0.0f64;
            let mut mx = 0.0f64;
            for (&a, &b) in l.iter().chain(r.iter()).zip(ref_buf.iter()) {
                let d = (a as f64 - b as f64).abs();
                sq += d * d;
                if d > mx { mx = d; }
            }
            let rms = (sq / ref_buf.len().max(1) as f64).sqrt();
            let status = if nan { "NaN!" } else if mx <= 1e-4 { "OK" } else { "OVER >1e-4" };
            println!("{name:<24} | {rms:10.3e} | {mx:10.3e} | {pk:8.4} | {status}");
            if name.starts_with("patch_") && mx > worst_patch.1 {
                worst_patch = (name.clone(), mx);
            }
        }
        println!("\nWorst factory patch max_diff: {} = {:.3e}", worst_patch.0, worst_patch.1);
    }
}
