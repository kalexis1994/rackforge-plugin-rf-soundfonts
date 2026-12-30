//! NCW samples are decoded once on the control thread. Storing PCM at its
//! original 16-bit depth leaves room for the compressed bank during import.
use crate::{SoundfontError, Wave};
use ncw::{NcwReader, SampleFormat};
use std::io::Cursor;

pub fn decode_pcm16(bytes: &[u8], name: &str, allowance: u64) -> Result<Wave<i16>, SoundfontError> {
    let invalid = |error: ncw::NcwError| SoundfontError::Invalid(format!("{name}: {error}"));
    let mut reader = NcwReader::read(Cursor::new(bytes)).map_err(invalid)?;
    let header = &reader.header;
    if header.bits_per_sample != 16
        || reader.sample_format != SampleFormat::Pcm
        || !(1..=2).contains(&header.channels)
        || !(8000..=384000).contains(&header.sample_rate)
        || header.num_samples == 0
    {
        return Err(SoundfontError::Unsupported(format!(
            "{name}: expected mono or stereo 16-bit NCW PCM"
        )));
    }
    let total = u64::from(header.channels) * u64::from(header.num_samples);
    if total * 2 > allowance || total > 8 * 1024 * 1024 {
        return Err(SoundfontError::TooLarge {
            name: name.into(),
            limit: (allowance / 2).min(8 * 1024 * 1024) as usize,
        });
    }
    let samples = reader.decode_samples().map_err(invalid)?;
    if samples.len() as u64 != total {
        return Err(SoundfontError::Invalid(format!(
            "{name}: incomplete NCW sample"
        )));
    }
    Ok(Wave {
        name: name.into(),
        sample_rate: reader.header.sample_rate,
        channels: reader.header.channels as u8,
        source_bits: 16,
        samples: samples.into_iter().map(|value| value as i16).collect(),
        sample_params: None,
    })
}
