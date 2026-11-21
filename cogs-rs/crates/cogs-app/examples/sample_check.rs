//! Decode audio files as a turntable would load them, and say what came out.
//!   cargo run -p cogs-app --release --example sample_check -- FILE...
fn main() {
    let mut ok = true;
    for p in std::env::args().skip(1) {
        let bytes = std::fs::read(&p).expect("read");
        match cogs::sample::decode(bytes, &p) {
            Ok(s) => {
                let zc = s.l.windows(2).filter(|w| (w[0] >= 0.) != (w[1] >= 0.)).count() as f64 / 2. / s.secs();
                let rp = s.r.iter().fold(0f32, |m, x| m.max(x.abs()));
                println!("ok   {p}: {:.2} s at {} Hz, left ~{zc:.0} Hz, right peak {rp:.3}", s.secs(), s.sr);
            }
            Err(e) => { println!("FAIL {p}: {e}"); ok = false }
        }
    }
    if !ok { std::process::exit(1) }
}
