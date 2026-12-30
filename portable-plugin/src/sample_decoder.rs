//! Control-thread exports for hosts that can page the tails of bank samples.
//! Storage lives until the next call. The guest never receives a file path.
use rf_soundfonts::{Wave, flac, kontakt5, paged_audio, wav};
use std::cell::RefCell;

#[derive(Default)]
struct Decoder {
    input: Vec<u8>,
    wave: Option<Wave>,
    descriptor: [u32; 7],
}
thread_local! {static DECODER:RefCell<Decoder>=RefCell::new(Decoder::default());}

#[unsafe(no_mangle)]
pub extern "C" fn rackforge_sample_reserve_v1(len: usize) -> usize {
    if len == 0 || len > 64 * 1024 * 1024 {
        return 0;
    }
    DECODER.with_borrow_mut(|decoder| {
        decoder.wave = None;
        decoder.input.clear();
        if decoder.input.try_reserve_exact(len).is_err() {
            return 0;
        }
        decoder.input.resize(len, 0);
        decoder.input.as_mut_ptr() as usize
    })
}

fn decode(codec: i32, raw: &[u8]) -> Option<Wave> {
    const LIMIT: usize = 16 * 1024 * 1024;
    match codec {
        1 => wav::decode_limited(raw, "stream.wav".into(), LIMIT).ok(),
        2 => flac::decode_limited(raw, "stream.flac".into(), LIMIT).ok(),
        3 => {
            let pcm = kontakt5::sample::decode_pcm16(raw, "stream.ncw", (LIMIT * 2) as u64).ok()?;
            Some(Wave {
                name: pcm.name,
                sample_rate: pcm.sample_rate,
                channels: pcm.channels,
                source_bits: 16,
                samples: pcm
                    .samples
                    .iter()
                    .map(|value| f32::from(*value) / 32768.0)
                    .collect(),
                sample_params: None,
            })
        }
        _ => None,
    }
}
#[unsafe(no_mangle)]
pub extern "C" fn rackforge_sample_decode_v1(codec: i32) -> usize {
    DECODER.with_borrow_mut(|decoder| {
        let Some(wave) = decode(codec, &decoder.input) else {
            return 0;
        };
        let looping = wave.sample_params.and_then(|params| params.sample_loop);
        let peak = wave
            .samples
            .iter()
            .fold(0.0f32, |peak, value| peak.max(value.abs()));
        decoder.descriptor = [
            wave.samples.as_ptr() as u32,
            wave.frame_count() as u32,
            wave.channels.into(),
            wave.sample_rate,
            looping.map_or(0, |range| range.start as u32),
            looping.map_or(0, |range| range.end as u32),
            peak.to_bits(),
        ];
        decoder.wave = Some(wave);
        decoder.descriptor.as_ptr() as usize
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn rackforge_sample_pages_v1() -> usize {
    DECODER.with_borrow_mut(|decoder| *decoder = Decoder::default());
    paged_audio::initialize()
}
#[unsafe(no_mangle)]
pub extern "C" fn rackforge_sample_misses_v1() -> u32 {
    paged_audio::missed_frames()
}
