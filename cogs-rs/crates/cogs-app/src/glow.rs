//! The glow's data: each sounding part's spectrum as the audio last analysed it (cogs_dsp::tap), however it got here
//! (the audio thread's meters on Android and desktop, the worklet's state messages on the web). The stage's glow layer
//! (stage/glow.rs) draws them.
pub use cogs_dsp::tap::BANDS;

#[derive(Clone, Copy, Debug)]
pub struct Tap {
    /// the part's id
    pub id: u32,
    /// 0..1, dB-scaled RMS
    pub level: f32,
    /// 0..1 each, dB-scaled, log-spaced low to high (cogs_dsp::tap::F_LO .. F_HI)
    pub bands: [f32; BANDS],
}
impl Tap {
    /// From bytes: level, then the bands, 0..255 each.
    pub fn from_bytes(id: u32, b: &[u8]) -> Self {
        let mut bands = [0f32; BANDS];
        for (i, x) in bands.iter_mut().enumerate() { *x = b.get(i + 1).copied().unwrap_or(0) as f32 / 255. }
        Tap { id, level: b.first().copied().unwrap_or(0) as f32 / 255., bands }
    }
}

/// The latest analysis: `seq` moves on with each new one.
#[derive(Clone, Debug, Default)]
pub struct Spectra { pub seq: u32, pub taps: Vec<Tap> }

impl Spectra {
    /// The web's form, in a state message: `"taps":[[id, level, b0 .. b23], ..]`, 0..255 each but the id.
    pub fn from_json(v: &serde_json::Value, seq: u32) -> Option<Self> {
        let a = v.as_array()?;
        let taps = a.iter().filter_map(|t| {
            let t = t.as_array()?;
            let id = t.first()?.as_u64()? as u32;
            let b: Vec<u8> = t[1..].iter().map(|x| x.as_u64().unwrap_or(0).min(255) as u8).collect();
            Some(Tap::from_bytes(id, &b))
        }).collect();
        Some(Spectra { seq, taps })
    }
}
