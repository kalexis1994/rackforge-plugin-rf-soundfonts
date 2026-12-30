//! Map the playable parts of a Kontakt preset onto the resident sample player.
use super::{
    chunk::PresetChunk,
    container::{Item, PRESET_CHUNK_ITEM, Payload},
    program::{Program, file_paths},
};
use crate::{
    SampleLoop, SoundfontError,
    nki::document::{NkiDocument, NkiZone},
};

pub fn read(bytes: &[u8], name: &str) -> Result<NkiDocument, SoundfontError> {
    let invalid = |reason: &str| SoundfontError::Invalid(format!("{name}: {reason}"));
    let item = Item::parse(bytes)?;
    let Some(Payload::Preset(preset)) = item.find(PRESET_CHUNK_ITEM).map(|chunk| &chunk.payload)
    else {
        return Err(invalid("missing or protected Kontakt preset"));
    };
    let chunks = PresetChunk::parse_all(preset)?;
    let paths = file_paths(&chunks)?;
    let programs = Program::read_all(&chunks)?;
    let mut document = NkiDocument {
        name: name.to_owned(),
        ..Default::default()
    };
    for (group, program) in programs.into_iter().enumerate() {
        for zone in program.zones {
            let Some(index) = zone.file else { continue };
            let sample = paths
                .get(index)
                .ok_or_else(|| invalid("sample index outside file list"))?;
            let volume = zone.volume * program.volume;
            let tune = zone.tune * program.tune;
            let pan = zone.pan + program.pan;
            if zone.key_low > zone.key_high
                || zone.key_high > 127
                || zone.root_key > 127
                || zone.velocity_low > zone.velocity_high
                || zone.velocity_high > 127
                || !(0.0..=64.0).contains(&volume)
                || !(0.001..=128.0).contains(&tune)
                || !pan.is_finite()
                || document.zones.len() >= 8192
            {
                return Err(invalid(
                    "invalid zone range, gain or tuning, or too many zones",
                ));
            }
            let sample_loop = zone
                .loops
                .iter()
                .find(|entry| entry.length > 0 && entry.mode != 0)
                .and_then(|entry| {
                    Some(SampleLoop {
                        start: entry.start as usize,
                        end: entry.start.checked_add(entry.length)? as usize,
                    })
                });
            document.zones.push(NkiZone {
                sample: sample.replace('\\', "/"),
                group,
                volume,
                tune,
                pan: pan.clamp(-1.0, 1.0),
                key_low: zone.key_low as u8,
                key_high: zone.key_high as u8,
                velocity_low: zone.velocity_low as u8,
                velocity_high: zone.velocity_high as u8,
                root_key: zone.root_key as u8,
                sample_start: zone.sample_start as usize,
                sample_loop,
            });
        }
    }
    if document.zones.is_empty() {
        return Err(invalid("no mapped samples"));
    }
    Ok(document)
}
