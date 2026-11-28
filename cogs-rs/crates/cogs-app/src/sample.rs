//! Samples for turntables: a file the user picked (wav, mp3, ogg, flac, m4a/aac, aiff), decoded whole into memory at
//! its own rate. Never saved: a world names the sample, and it is loaded again by hand after a restart.
use cogs_dsp::Sample;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// The longest sample kept: 6 minutes (about 120 MB as stereo floats at 44.1 kHz).
pub const MAX_SECS: f64 = 360.;

/// Decode a whole file. `name` (its file name, if known) helps guess the format; the bytes decide.
pub fn decode(bytes: Vec<u8>, name: &str) -> Result<Sample, String> {
    let mut hint = Hint::new();
    if let Some(ext) = name.rsplit('.').next().filter(|e| e.len() <= 5 && *e != name) { hint.with_extension(&ext.to_ascii_lowercase()); }
    let mss = MediaSourceStream::new(Box::new(std::io::Cursor::new(bytes)), Default::default());
    let probed = symphonia::default::get_probe().format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map_err(|e| format!("not an audio file this can read ({e})"))?;
    let mut format = probed.format;
    let track = format.default_track().ok_or("no audio in it")?;
    let tid = track.id;
    let sr = track.codec_params.sample_rate.ok_or("no sample rate")? as f64;
    let mut dec = symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(|e| format!("can't decode it ({e})"))?;
    let max = (MAX_SECS * sr) as usize;
    let cap = track.codec_params.n_frames.map_or(0, |n| (n as usize).min(max));
    let (mut l, mut r) = (Vec::with_capacity(cap), Vec::with_capacity(cap));
    let mut buf: Option<SampleBuffer<f32>> = None;
    loop {
        let pkt = match format.next_packet() { Ok(p) => p, Err(_) => break };
        if pkt.track_id() != tid { continue }
        let d = match dec.decode(&pkt) { Ok(d) => d, Err(symphonia::core::errors::Error::DecodeError(_)) => continue, Err(_) => break };
        let spec = *d.spec();
        let ch = spec.channels.count().max(1);
        if buf.as_ref().map_or(true, |b| b.capacity() < d.capacity() * ch) { buf = Some(SampleBuffer::new(d.capacity() as u64, spec)) }
        let b = buf.as_mut().unwrap();
        b.copy_interleaved_ref(d);
        for f in b.samples().chunks(ch) {
            l.push(f[0]);
            r.push(if ch > 1 { f[1] } else { f[0] });
        }
        if l.len() >= max { l.truncate(max); r.truncate(max); break }
    }
    if l.is_empty() { return Err("it decoded to nothing".into()) }
    l.shrink_to_fit(); r.shrink_to_fit();
    Ok(Sample { l, r, sr })
}
