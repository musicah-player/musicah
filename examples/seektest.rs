//! Seek check: seeks a file to several times and counts the frames
//! left, to verify the real landing position (regression for the vendored
//! symphonia-format-mkv fix). Usage: cargo run --release --example seektest -- <file>
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::units::Time;

fn main() {
    let path = std::env::args().nth(1).expect("path");
    for t in [0.5f64, 2.0, 6.0, 30.0, 55.0] {
        let src = std::fs::File::open(&path).unwrap();
        let mss = MediaSourceStream::new(Box::new(src), Default::default());
        let mut fmt = symphonia::default::get_probe()
            .probe(&Hint::new(), mss, FormatOptions::default(), Default::default())
            .unwrap();
        let tr = fmt.default_track(TrackType::Audio).unwrap().clone();
        let r = fmt.seek(
            SeekMode::Accurate,
            SeekTo::Time { time: Time::try_from_secs_f64(t).unwrap(), track_id: Some(tr.id) },
        );
        let ok = r.is_ok();
        let actual = r.map(|s| s.actual_ts);
        // Ground truth: count the frames left until EOF.
        let mut dec = {
            let mut reg = symphonia::core::codecs::registry::CodecRegistry::new();
            symphonia::default::register_enabled_codecs(&mut reg);
            reg.register_audio_decoder::<symphonia_adapter_libopus::OpusDecoder>();
            reg.make_audio_decoder(tr.codec_params.as_ref().unwrap().audio().unwrap(), &Default::default()).unwrap()
        };
        let rate = tr.codec_params.as_ref().unwrap().audio().unwrap().sample_rate.unwrap() as f64;
        let mut left = 0usize;
        while let Ok(Some(p)) = fmt.next_packet() {
            if let Ok(b) = dec.decode(&p) { left += b.frames(); }
        }
        println!("seek {t:>5}s -> {actual:?} ; remaining audio {:.3}s{}", left as f64 / rate, if ok {""} else {" (seek failed)"});
    }
}
