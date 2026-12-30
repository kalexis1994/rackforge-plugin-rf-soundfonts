use rackforge_plugin_sdk::{MidiEvent, ParameterEvent, Processor, export_processor};
use rustysynth::{SoundFont, Synthesizer, SynthesizerSettings};
use std::io::Cursor;
use std::sync::Arc;

mod nki_bank;
mod nki_effects;
mod resident_wave;
#[cfg(target_arch = "wasm32")]
mod sample_decoder;

const RESOURCE_ID: &str = "factory-soundfont";
/// Persistent user bank; delivered after the factory one, so it wins.
const USER_RESOURCE_ID: &str = "user-soundfont";
/// Sound id published by releases up to 0.2.1, kept so saved racks restore.
const LEGACY_PRESET_ID: &str = "factory.ydp-grand-piano";
const MAX_BANK_BYTES: usize = 224 * 1024 * 1024;
const MAX_FRAMES: usize = 4096;
const MAX_TRANSFER_BYTES: usize = 256 * 1024;
const MASTER_VOLUME_INDEX: u32 = 0;
const DEFAULT_MASTER_VOLUME: f64 = 0.9;
const FX_AMOUNT_INDEX: u32 = 1;
const DEFAULT_FX_AMOUNT: f64 = 1.0;
/// More presets than any playable bank needs, few enough that the serialized
/// catalog always has a chance to fit the transfer buffer.
const MAX_CATALOG_PRESETS: usize = 1536;
const MIDI_CHANNELS: i32 = 16;
/// Saved state: magic, layout version, parameter count, then each parameter
/// as its index and value, little-endian. It is written straight into the
/// host's transfer buffer so saving allocates nothing, since RackForge may ask
/// for it from its audio thread.
const STATE_MAGIC: &[u8; 4] = b"RFSF";
const STATE_LAYOUT: u16 = 1;
const STATE_HEADER_BYTES: usize = 8;
const STATE_ENTRY_BYTES: usize = 12;
/// Parameters 0 through 10: volume, FX amount and the nine effect controls.
const PARAMETER_COUNT: u32 = 11;
const PERCUSSION_CHANNEL: i32 = 9;
const DRUM_BANK_OFFSET: i32 = 128;

struct PendingResource {
    source: BankSource,
    expected_bytes: usize,
    bytes: Vec<u8>,
    /// The instrument selected in the bank this delivery supersedes, so the
    /// replacement can keep playing it when it offers the same one.
    previous_selection: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BankSource {
    Factory,
    User,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BankFormat {
    SoundFont,
    InstrumentBank,
}

impl BankSource {
    fn bank_name(self, bank: i32) -> String {
        match self {
            Self::Factory if bank == 0 => "YDP Grand Piano".into(),
            Self::Factory => format!("YDP Grand Piano · Bank {bank}"),
            Self::User if bank >= DRUM_BANK_OFFSET => format!("User SoundFont · Drums {bank}"),
            Self::User => format!("User SoundFont · Bank {bank}"),
        }
    }
}

/// One playable SoundFont preset: bank number, patch number, display name.
type CatalogEntry = (i32, i32, String);

/// Reads a saved state, validating all of it before any value is applied.
/// Indices this build does not know, written by a newer one, are skipped.
fn parse_state(state: &[u8]) -> Option<[Option<f64>; PARAMETER_COUNT as usize]> {
    let header = state.get(..STATE_HEADER_BYTES)?;
    if &header[..4] != STATE_MAGIC || u16::from_le_bytes([header[4], header[5]]) != STATE_LAYOUT {
        return None;
    }
    let count = usize::from(u16::from_le_bytes([header[6], header[7]]));
    let body = &state[STATE_HEADER_BYTES..];
    if body.len() != count * STATE_ENTRY_BYTES {
        return None;
    }
    let mut values = [None; PARAMETER_COUNT as usize];
    for entry in body.as_chunks::<STATE_ENTRY_BYTES>().0 {
        let index = u32::from_le_bytes(entry[..4].try_into().ok()?);
        let value = f64::from_le_bytes(entry[4..].try_into().ok()?);
        if !value.is_finite() {
            return None;
        }
        if let Some(slot) = values.get_mut(index as usize) {
            *slot = Some(value);
        }
    }
    Some(values)
}

struct PortableSoundfonts {
    sound_font: Option<Arc<SoundFont>>,
    synth: Option<Synthesizer>,
    instrument_bank: Option<nki_bank::Player>,
    pending: Option<PendingResource>,
    active_source: Option<BankSource>,
    active_format: Option<BankFormat>,
    sample_rate: i32,
    selected: Option<(i32, i32)>,
    master_volume: f64,
    fx_amount: f64,
    fx_controls: nki_effects::EffectControls,
    left: Vec<f32>,
    right: Vec<f32>,
}

impl Default for PortableSoundfonts {
    fn default() -> Self {
        Self {
            sound_font: None,
            synth: None,
            instrument_bank: None,
            pending: None,
            active_source: None,
            active_format: None,
            sample_rate: 48_000,
            selected: None,
            master_volume: DEFAULT_MASTER_VOLUME,
            fx_amount: DEFAULT_FX_AMOUNT,
            fx_controls: nki_effects::EffectControls::default(),
            left: vec![0.0; MAX_FRAMES],
            right: vec![0.0; MAX_FRAMES],
        }
    }
}

fn preset_id(bank: i32, patch: i32) -> String {
    format!("sf.b{bank:03}.p{patch:03}")
}

fn parse_preset_id(id: &str) -> Option<(i32, i32)> {
    let rest = id.strip_prefix("sf.b")?;
    let (bank, patch) = rest.split_once(".p")?;
    if bank.len() != 3 || patch.len() != 3 {
        return None;
    }
    Some((bank.parse().ok()?, patch.parse().ok()?))
}

/// Sorts by bank and patch, drops duplicate locations, and caps the list, so
/// the catalog and preset lookup agree on which entries exist.
fn normalize_entries(mut entries: Vec<CatalogEntry>) -> Vec<CatalogEntry> {
    entries.sort_by_key(|entry| (entry.0, entry.1));
    entries.dedup_by_key(|entry| (entry.0, entry.1));
    entries.truncate(MAX_CATALOG_PRESETS);
    entries
}

fn build_catalog_json(entries: &[CatalogEntry], source: BankSource) -> Vec<u8> {
    let mut banks: Vec<i32> = entries.iter().map(|entry| entry.0).collect();
    banks.dedup();
    let banks_json: Vec<serde_json::Value> = banks
        .iter()
        .enumerate()
        .map(|(order, bank)| {
            serde_json::json!({
                "id": format!("b{bank:03}"),
                "name": source.bank_name(*bank),
                "order": order as i32,
            })
        })
        .collect();
    let presets_json: Vec<serde_json::Value> = entries
        .iter()
        .enumerate()
        .map(|(order, (bank, patch, name))| {
            let name = name.trim();
            serde_json::json!({
                "id": preset_id(*bank, *patch),
                "name": if name.is_empty() {
                    format!("Preset {bank}:{patch:03}")
                } else {
                    name.to_string()
                },
                "bank": format!("b{bank:03}"),
                "order": order as i32,
            })
        })
        .collect();
    serde_json::to_vec(&serde_json::json!({
        "schema_version": 1,
        "banks": banks_json,
        "presets": presets_json,
    }))
    .unwrap_or_default()
}

/// Serializes the catalog into `destination`, halving the preset list until
/// it fits rather than publishing nothing for an oversized bank.
fn fit_catalog(
    mut entries: Vec<CatalogEntry>,
    source: BankSource,
    destination: &mut [u8],
) -> Option<usize> {
    loop {
        let bytes = build_catalog_json(&entries, source);
        if bytes.len() <= destination.len() {
            destination[..bytes.len()].copy_from_slice(&bytes);
            return Some(bytes.len());
        }
        if entries.is_empty() {
            return None;
        }
        entries.truncate(entries.len() / 2);
    }
}

impl PortableSoundfonts {
    /// Drops every loaded bank and the synthesizer built on one.
    fn release_banks(&mut self) {
        self.instrument_bank = None;
        self.sound_font = None;
        self.synth = None;
    }

    fn catalog_entries(sound_font: &SoundFont) -> Vec<CatalogEntry> {
        normalize_entries(
            sound_font
                .get_presets()
                .iter()
                .map(|preset| {
                    (
                        preset.get_bank_number(),
                        preset.get_patch_number(),
                        preset.get_name().to_string(),
                    )
                })
                .collect(),
        )
    }

    fn rebuild_synth(&mut self) -> bool {
        if self.active_format == Some(BankFormat::InstrumentBank) {
            self.synth = None;
            return true;
        }
        let Some(sound_font) = self.sound_font.as_ref() else {
            self.synth = None;
            return true;
        };
        let mut settings = SynthesizerSettings::new(self.sample_rate);
        settings.block_size = 64;
        settings.maximum_polyphony = 96;
        settings.enable_reverb_and_chorus = false;
        match Synthesizer::new(sound_font, &settings) {
            Ok(mut synth) => {
                synth.set_master_volume(self.master_volume as f32);
                Self::apply_selection(&mut synth, self.selected);
                self.synth = Some(synth);
                true
            }
            Err(_) => {
                self.synth = None;
                false
            }
        }
    }

    /// Points every channel at the selected preset. The percussion channel
    /// adds the drum offset itself, so it receives the bank without it.
    fn apply_selection(synth: &mut Synthesizer, selection: Option<(i32, i32)>) {
        let Some((bank, patch)) = selection else {
            return;
        };
        for channel in 0..MIDI_CHANNELS {
            let channel_bank = if channel == PERCUSSION_CHANNEL && bank >= DRUM_BANK_OFFSET {
                bank - DRUM_BANK_OFFSET
            } else {
                bank
            };
            synth.process_midi_message(channel, 0xB0, 0x00, channel_bank);
            synth.process_midi_message(channel, 0xC0, patch, 0);
        }
    }

    fn dispatch_midi(synth: &mut Synthesizer, event: MidiEvent) {
        let status = event.data[0];
        if event.length == 0 || !(0x80..0xF0).contains(&status) {
            return;
        }
        synth.process_midi_message(
            i32::from(status & 0x0F),
            i32::from(status & 0xF0),
            i32::from(event.data[1] & 0x7F),
            i32::from(event.data[2] & 0x7F),
        );
    }

    fn apply_parameter(
        synth: &mut Synthesizer,
        master_volume: &mut f64,
        fx_amount: &mut f64,
        fx_controls: &mut nki_effects::EffectControls,
        event: ParameterEvent,
    ) {
        if !event.value.is_finite() {
            return;
        }
        match event.index {
            MASTER_VOLUME_INDEX => {
                *master_volume = event.value.clamp(0.0, 1.0);
                synth.set_master_volume(*master_volume as f32);
            }
            FX_AMOUNT_INDEX => *fx_amount = event.value.clamp(0.0, 1.0),
            _ => {
                let _ = fx_controls.set_parameter(event.index, event.value as f32);
            }
        }
    }

    fn render_segment(
        synth: &mut Synthesizer,
        left: &mut [f32],
        right: &mut [f32],
        output: &mut [f32],
        channels: usize,
        start: usize,
        end: usize,
    ) {
        let length = end.saturating_sub(start);
        if length == 0 {
            return;
        }
        synth.render(&mut left[..length], &mut right[..length]);
        for frame in 0..length {
            let target = (start + frame) * channels;
            if channels == 1 {
                output[target] = (left[frame] + right[frame]) * 0.5;
            } else {
                output[target] = left[frame];
                output[target + 1] = right[frame];
            }
        }
    }
}

impl Processor for PortableSoundfonts {
    fn prepare(
        &mut self,
        sample_rate: f64,
        maximum_frames: u32,
        _input_channels: u32,
        output_channels: u32,
    ) -> bool {
        if !sample_rate.is_finite()
            || !(16_000.0..=192_000.0).contains(&sample_rate)
            || maximum_frames as usize > MAX_FRAMES
            || !(1..=2).contains(&output_channels)
        {
            return false;
        }
        self.sample_rate = sample_rate.round() as i32;
        if let Some(player) = self.instrument_bank.as_mut() {
            player.set_sample_rate(self.sample_rate as u32);
            player.set_effect_controls(self.fx_controls);
        }
        self.rebuild_synth()
    }

    fn set_parameter(&mut self, index: u32, value: f64) -> bool {
        if !value.is_finite() {
            return false;
        }
        match index {
            MASTER_VOLUME_INDEX => {
                self.master_volume = value.clamp(0.0, 1.0);
                if let Some(synth) = self.synth.as_mut() {
                    synth.set_master_volume(self.master_volume as f32);
                }
            }
            FX_AMOUNT_INDEX => self.fx_amount = value.clamp(0.0, 1.0),
            _ => {
                if !self.fx_controls.set_parameter(index, value as f32) {
                    return false;
                }
                if let Some(player) = self.instrument_bank.as_mut() {
                    player.set_effect_controls(self.fx_controls);
                }
            }
        }
        true
    }

    fn get_parameter(&self, index: u32) -> Option<f64> {
        match index {
            MASTER_VOLUME_INDEX => Some(self.master_volume),
            FX_AMOUNT_INDEX => Some(self.fx_amount),
            _ => self.fx_controls.parameter(index),
        }
    }

    fn save_state(&self, destination: &mut [u8]) -> Option<usize> {
        let length = STATE_HEADER_BYTES + PARAMETER_COUNT as usize * STATE_ENTRY_BYTES;
        let state = destination.get_mut(..length)?;
        state[..4].copy_from_slice(STATE_MAGIC);
        state[4..6].copy_from_slice(&STATE_LAYOUT.to_le_bytes());
        state[6..8].copy_from_slice(&(PARAMETER_COUNT as u16).to_le_bytes());
        for (index, entry) in (0..PARAMETER_COUNT).zip(
            state[STATE_HEADER_BYTES..]
                .as_chunks_mut::<STATE_ENTRY_BYTES>()
                .0,
        ) {
            entry[..4].copy_from_slice(&index.to_le_bytes());
            entry[4..].copy_from_slice(&self.get_parameter(index)?.to_le_bytes());
        }
        Some(length)
    }

    fn load_state(&mut self, state: &[u8]) -> bool {
        // Sessions and presets saved before parameters were stored carry an
        // empty state; they restore to the defaults every instance starts with.
        if state.is_empty() {
            return true;
        }
        let Some(values) = parse_state(state) else {
            return false;
        };
        for (index, value) in (0..PARAMETER_COUNT).zip(values) {
            if let Some(value) = value {
                self.set_parameter(index, value);
            }
        }
        true
    }

    fn reset(&mut self) {
        if let Some(player) = self.instrument_bank.as_mut() {
            player.reset();
        }
        if let Some(synth) = self.synth.as_mut() {
            synth.reset();
            Self::apply_selection(synth, self.selected);
            synth.set_master_volume(self.master_volume as f32);
        }
    }

    fn begin_resource(&mut self, id: &str, total_bytes: u64) -> bool {
        let Ok(expected_bytes) = usize::try_from(total_bytes) else {
            return false;
        };
        let source = match id {
            RESOURCE_ID => BankSource::Factory,
            USER_RESOURCE_ID => BankSource::User,
            _ => return false,
        };
        if expected_bytes == 0 || expected_bytes > MAX_BANK_BYTES || self.pending.is_some() {
            return false;
        }
        let previous_selection = self
            .instrument_bank
            .as_ref()
            .and_then(|bank| bank.selected_id())
            .map(str::to_string);
        if source == BankSource::User {
            // A user bank supersedes everything this instance holds, so it is
            // released before the new bank's bytes are reserved: holding the
            // 113 MB factory SoundFont beside a user bank is what pushed real
            // libraries past the component's memory. Nothing released here has
            // to survive a failed delivery, because RackForge discards the
            // whole instance when one fails.
            self.release_banks();
        }
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(expected_bytes).is_err() {
            return false;
        }
        self.pending = Some(PendingResource {
            source,
            expected_bytes,
            bytes,
            previous_selection,
        });
        true
    }

    fn write_resource(&mut self, offset: u64, bytes: &[u8]) -> bool {
        let Some(pending) = self.pending.as_mut() else {
            return false;
        };
        if offset != pending.bytes.len() as u64
            || pending.bytes.len().saturating_add(bytes.len()) > pending.expected_bytes
        {
            return false;
        }
        pending.bytes.extend_from_slice(bytes);
        true
    }

    fn end_resource(&mut self) -> bool {
        let Some(pending) = self.pending.take() else {
            return false;
        };
        if pending.bytes.len() != pending.expected_bytes {
            return false;
        }
        if pending.bytes.starts_with(b"PK\x03\x04") {
            if pending.source != BankSource::User {
                return false;
            }
            let Ok(mut player) =
                nki_bank::Player::from_bytes(pending.bytes, self.sample_rate as u32)
            else {
                return false;
            };
            let selection = pending
                .previous_selection
                .filter(|id| player.load_preset(id))
                .unwrap_or_else(|| {
                    let id = player.first_id().to_string();
                    let _ = player.load_preset(&id);
                    id
                });
            if player.selected_id() != Some(selection.as_str()) {
                return false;
            }
            player.set_effect_controls(self.fx_controls);
            self.instrument_bank = Some(player);
            self.synth = None;
            self.active_source = Some(BankSource::User);
            self.active_format = Some(BankFormat::InstrumentBank);
            return true;
        }

        let mut source = Cursor::new(pending.bytes.as_slice());
        let Ok(sound_font) = SoundFont::new(&mut source) else {
            return false;
        };
        let sound_font = Arc::new(sound_font);
        if let Some((bank, patch)) = self.selected {
            let entries = Self::catalog_entries(&sound_font);
            if !entries
                .iter()
                .any(|entry| entry.0 == bank && entry.1 == patch)
            {
                self.selected = None;
            }
        }
        self.sound_font = Some(sound_font);
        self.instrument_bank = None;
        self.active_source = Some(pending.source);
        self.active_format = Some(BankFormat::SoundFont);
        self.rebuild_synth()
    }

    fn write_preset_catalog(&mut self, destination: &mut [u8]) -> Option<usize> {
        if self.active_format == Some(BankFormat::InstrumentBank) {
            let bytes = self.instrument_bank.as_ref()?.catalog_json();
            if bytes.len() > destination.len() {
                return None;
            }
            destination[..bytes.len()].copy_from_slice(&bytes);
            return Some(bytes.len());
        }
        let sound_font = self.sound_font.as_ref()?;
        fit_catalog(
            Self::catalog_entries(sound_font),
            self.active_source.unwrap_or(BankSource::Factory),
            destination,
        )
    }

    fn load_preset(&mut self, id: &str) -> bool {
        if self.active_format == Some(BankFormat::InstrumentBank) {
            let Some(player) = self.instrument_bank.as_mut() else {
                return false;
            };
            if !player.load_preset(id) {
                return false;
            }
            player.set_effect_controls(self.fx_controls);
            return true;
        }
        let Some(sound_font) = self.sound_font.as_ref() else {
            return false;
        };
        let entries = Self::catalog_entries(sound_font);
        let selection = if id == LEGACY_PRESET_ID {
            entries.first().map(|entry| (entry.0, entry.1))
        } else {
            parse_preset_id(id).filter(|(bank, patch)| {
                entries
                    .iter()
                    .any(|entry| entry.0 == *bank && entry.1 == *patch)
            })
        };
        let Some(selection) = selection else {
            return false;
        };
        self.selected = Some(selection);
        if let Some(synth) = self.synth.as_mut() {
            synth.note_off_all(false);
            Self::apply_selection(synth, self.selected);
        }
        true
    }

    fn process(
        &mut self,
        _input: &[f32],
        output: &mut [f32],
        midi: &[MidiEvent],
        parameters: &[ParameterEvent],
        frames: u32,
        _input_channels: u32,
        output_channels: u32,
    ) {
        output.fill(0.0);
        let frames = frames as usize;
        let channels = output_channels as usize;
        if frames > MAX_FRAMES || !(1..=2).contains(&channels) {
            return;
        }
        let master_volume = &mut self.master_volume;
        let fx_amount = &mut self.fx_amount;
        let fx_controls = &mut self.fx_controls;
        if self.active_format == Some(BankFormat::InstrumentBank) {
            let Some(player) = self.instrument_bank.as_mut() else {
                return;
            };
            let mut midi_index = 0;
            let mut parameter_index = 0;
            let mut position = 0;
            loop {
                let midi_frame = midi
                    .get(midi_index)
                    .map(|event| (event.frame as usize).min(frames));
                let parameter_frame = parameters
                    .get(parameter_index)
                    .map(|event| (event.frame as usize).min(frames));
                let boundary = midi_frame
                    .unwrap_or(frames)
                    .min(parameter_frame.unwrap_or(frames));
                player.render(
                    output,
                    channels,
                    position,
                    boundary,
                    *master_volume as f32,
                    *fx_amount as f32,
                );
                position = boundary;
                let mut dispatched = false;
                while let Some(event) = midi.get(midi_index) {
                    if (event.frame as usize).min(frames) > position {
                        break;
                    }
                    if event.length > 0 && (0x80..0xF0).contains(&event.data[0]) {
                        player.dispatch_midi(
                            event.data[0],
                            event.data[1] & 0x7f,
                            event.data[2] & 0x7f,
                        );
                    }
                    midi_index += 1;
                    dispatched = true;
                }
                while let Some(event) = parameters.get(parameter_index) {
                    if (event.frame as usize).min(frames) > position {
                        break;
                    }
                    if event.value.is_finite() {
                        match event.index {
                            MASTER_VOLUME_INDEX => *master_volume = event.value.clamp(0.0, 1.0),
                            FX_AMOUNT_INDEX => *fx_amount = event.value.clamp(0.0, 1.0),
                            _ => {
                                if fx_controls.set_parameter(event.index, event.value as f32) {
                                    player.set_effect_controls(*fx_controls);
                                }
                            }
                        }
                    }
                    parameter_index += 1;
                    dispatched = true;
                }
                if !dispatched {
                    break;
                }
            }
            return;
        }
        let Some(synth) = self.synth.as_mut() else {
            // Keep the published volume honest even while no bank is loaded.
            for event in parameters {
                if event.value.is_finite() {
                    match event.index {
                        MASTER_VOLUME_INDEX => *master_volume = event.value.clamp(0.0, 1.0),
                        FX_AMOUNT_INDEX => *fx_amount = event.value.clamp(0.0, 1.0),
                        _ => {
                            let _ = fx_controls.set_parameter(event.index, event.value as f32);
                        }
                    }
                }
            }
            return;
        };
        let mut midi_index = 0;
        let mut parameter_index = 0;
        let mut position = 0;
        loop {
            let midi_frame = midi
                .get(midi_index)
                .map(|event| (event.frame as usize).min(frames));
            let parameter_frame = parameters
                .get(parameter_index)
                .map(|event| (event.frame as usize).min(frames));
            let boundary = midi_frame
                .unwrap_or(frames)
                .min(parameter_frame.unwrap_or(frames));
            Self::render_segment(
                synth,
                &mut self.left,
                &mut self.right,
                output,
                channels,
                position,
                boundary,
            );
            position = boundary;
            let mut dispatched = false;
            while let Some(event) = midi.get(midi_index) {
                if (event.frame as usize).min(frames) > position {
                    break;
                }
                Self::dispatch_midi(synth, *event);
                midi_index += 1;
                dispatched = true;
            }
            while let Some(event) = parameters.get(parameter_index) {
                if (event.frame as usize).min(frames) > position {
                    break;
                }
                Self::apply_parameter(synth, master_volume, fx_amount, fx_controls, *event);
                parameter_index += 1;
                dispatched = true;
            }
            if !dispatched {
                break;
            }
        }
    }
}

export_processor!(
    PortableSoundfonts,
    max_frames = MAX_FRAMES,
    max_input_channels = 0,
    max_output_channels = 2,
    max_midi_events = 512,
    max_parameter_events = 64,
    max_transfer_bytes = MAX_TRANSFER_BYTES
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_silent_before_the_factory_bank_arrives() {
        let mut plugin = PortableSoundfonts::default();
        assert!(plugin.prepare(48_000.0, 64, 0, 2));
        let mut output = [1.0; 128];
        plugin.process(&[], &mut output, &[], &[], 64, 0, 2);
        assert!(output.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn rejects_unknown_resources_and_presets() {
        let mut plugin = PortableSoundfonts::default();
        assert!(!plugin.begin_resource("other", 1));
        assert!(!plugin.load_preset("other"));
        assert!(!plugin.load_preset("sf.b000.p000"));
    }

    #[test]
    fn accepts_both_declared_bank_resources() {
        let mut plugin = PortableSoundfonts::default();
        assert!(plugin.begin_resource(RESOURCE_ID, 4));
        let mut plugin = PortableSoundfonts::default();
        assert!(plugin.begin_resource(USER_RESOURCE_ID, 4));
    }

    #[test]
    fn preset_ids_round_trip() {
        assert_eq!(preset_id(0, 0), "sf.b000.p000");
        assert_eq!(preset_id(128, 25), "sf.b128.p025");
        assert_eq!(parse_preset_id("sf.b000.p000"), Some((0, 0)));
        assert_eq!(parse_preset_id("sf.b128.p025"), Some((128, 25)));
        assert_eq!(parse_preset_id("factory.ydp-grand-piano"), None);
        assert_eq!(parse_preset_id("sf.b0.p0"), None);
        assert_eq!(parse_preset_id("sf.b00a.p000"), None);
        assert_eq!(parse_preset_id(""), None);
    }

    #[test]
    fn entries_are_sorted_deduplicated_and_capped() {
        let entries = normalize_entries(vec![
            (1, 5, "Later".into()),
            (0, 3, "Piano".into()),
            (0, 3, "Duplicate".into()),
            (0, 1, "First".into()),
        ]);
        assert_eq!(
            entries,
            vec![
                (0, 1, "First".into()),
                (0, 3, "Piano".into()),
                (1, 5, "Later".into()),
            ]
        );
        let many = (0..2 * MAX_CATALOG_PRESETS)
            .map(|index| (0, index as i32, format!("P{index}")))
            .collect();
        assert_eq!(normalize_entries(many).len(), MAX_CATALOG_PRESETS);
    }

    #[test]
    fn catalog_json_is_valid_and_named() {
        let bytes = build_catalog_json(
            &[
                (0, 0, "Grand Piano".into()),
                (0, 1, "   ".into()),
                (128, 0, "Standard Kit".into()),
            ],
            BankSource::Factory,
        );
        let catalog: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(catalog["schema_version"], 1);
        assert_eq!(catalog["banks"][0]["id"], "b000");
        assert_eq!(catalog["banks"][0]["name"], "YDP Grand Piano");
        assert_eq!(catalog["banks"][1]["name"], "YDP Grand Piano · Bank 128");
        assert_eq!(catalog["presets"][0]["id"], "sf.b000.p000");
        assert_eq!(catalog["presets"][0]["name"], "Grand Piano");
        assert_eq!(catalog["presets"][1]["name"], "Preset 0:001");
        assert_eq!(catalog["presets"][2]["bank"], "b128");
    }

    #[test]
    fn oversized_catalogs_shrink_to_fit() {
        let entries: Vec<CatalogEntry> = (0..200)
            .map(|index| (0, index, format!("Preset number {index}")))
            .collect();
        let mut small = [0u8; 2048];
        let length = fit_catalog(entries.clone(), BankSource::User, &mut small).unwrap();
        let catalog: serde_json::Value = serde_json::from_slice(&small[..length]).unwrap();
        assert!(catalog["presets"].as_array().unwrap().len() < entries.len());
        assert_eq!(catalog["banks"][0]["name"], "User SoundFont · Bank 0");
        let mut tiny = [0u8; 8];
        assert_eq!(fit_catalog(entries, BankSource::User, &mut tiny), None);
    }

    #[test]
    fn parameters_are_clamped_and_readable() {
        let mut plugin = PortableSoundfonts::default();
        assert_eq!(plugin.get_parameter(0), Some(DEFAULT_MASTER_VOLUME));
        assert_eq!(plugin.get_parameter(1), Some(DEFAULT_FX_AMOUNT));
        assert!(plugin.set_parameter(0, 0.4));
        assert_eq!(plugin.get_parameter(0), Some(0.4));
        assert!(plugin.set_parameter(0, 7.0));
        assert_eq!(plugin.get_parameter(0), Some(1.0));
        assert!(plugin.set_parameter(1, -2.0));
        assert_eq!(plugin.get_parameter(1), Some(0.0));
        assert!(plugin.set_parameter(nki_effects::REVERB_DECAY_INDEX, 9.0));
        assert_eq!(
            plugin.get_parameter(nki_effects::REVERB_DECAY_INDEX),
            Some(4.0)
        );
        assert!(plugin.set_parameter(nki_effects::DELAY_FEEDBACK_INDEX, -9.0));
        assert_eq!(
            plugin.get_parameter(nki_effects::DELAY_FEEDBACK_INDEX),
            Some(-0.5)
        );
        assert!(!plugin.set_parameter(0, f64::NAN));
        assert!(!plugin.set_parameter(11, 0.5));
        assert_eq!(plugin.get_parameter(11), None);
    }

    #[test]
    fn parameter_events_apply_without_a_loaded_bank() {
        let mut plugin = PortableSoundfonts::default();
        assert!(plugin.prepare(48_000.0, 64, 0, 2));
        let mut output = [0.0; 128];
        let events = [
            ParameterEvent {
                frame: 10,
                index: 0,
                value: 0.25,
            },
            ParameterEvent {
                frame: 20,
                index: 1,
                value: 0.45,
            },
            ParameterEvent {
                frame: 30,
                index: nki_effects::REVERB_SIZE_INDEX,
                value: 1.25,
            },
        ];
        plugin.process(&[], &mut output, &[], &events, 64, 0, 2);
        assert_eq!(plugin.get_parameter(0), Some(0.25));
        assert_eq!(plugin.get_parameter(1), Some(0.45));
        assert_eq!(
            plugin.get_parameter(nki_effects::REVERB_SIZE_INDEX),
            Some(1.25)
        );
    }

    #[test]
    #[ignore = "set RF_SOUNDFONTS_SF2 to a local SoundFont file to run"]
    fn a_real_bank_lists_selects_and_sounds() {
        let path = std::env::var("RF_SOUNDFONTS_SF2").expect("RF_SOUNDFONTS_SF2 not set");
        let bytes = std::fs::read(path).expect("cannot read the SoundFont");
        let mut plugin = PortableSoundfonts::default();
        assert!(plugin.prepare(48_000.0, 128, 0, 2));
        assert!(plugin.begin_resource(RESOURCE_ID, bytes.len() as u64));
        for (index, chunk) in bytes.chunks(65536).enumerate() {
            assert!(plugin.write_resource((index * 65536) as u64, chunk));
        }
        assert!(plugin.end_resource());

        let mut destination = vec![0u8; MAX_TRANSFER_BYTES];
        let length = plugin.write_preset_catalog(&mut destination).unwrap();
        let catalog: serde_json::Value = serde_json::from_slice(&destination[..length]).unwrap();
        let first_id = catalog["presets"][0]["id"].as_str().unwrap().to_string();
        assert!(plugin.load_preset(&first_id));
        assert!(plugin.load_preset(LEGACY_PRESET_ID));
        assert!(!plugin.load_preset("sf.b999.p999"));

        let note_on = MidiEvent {
            frame: 0,
            data: [0x90, 60, 100],
            length: 3,
        };
        let mut output = vec![0.0f32; 128 * 2];
        plugin.process(&[], &mut output, &[note_on], &[], 128, 0, 2);
        assert!(
            output.iter().any(|sample| sample.abs() > 0.0),
            "a selected preset must produce audio"
        );
    }

    #[test]
    #[ignore = "set RF_SOUNDFONTS_DIRECT_BUNDLES to a directory of single-NKI RF banks"]
    fn direct_nki_bundles_pass_resource_end() {
        let directory = std::env::var("RF_SOUNDFONTS_DIRECT_BUNDLES")
            .expect("RF_SOUNDFONTS_DIRECT_BUNDLES not set");
        let mut paths: Vec<_> = std::fs::read_dir(directory)
            .expect("cannot read direct-bundle directory")
            .map(|entry| entry.expect("cannot read direct-bundle entry").path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("rfbank"))
            })
            .collect();
        paths.sort();
        assert!(!paths.is_empty(), "no direct NKI bundles found");

        for path in paths {
            let bytes = std::fs::read(&path).expect("cannot read direct NKI bundle");
            let mut plugin = PortableSoundfonts::default();
            assert!(plugin.prepare(48_000.0, 128, 0, 2));
            assert!(
                plugin.begin_resource(USER_RESOURCE_ID, bytes.len() as u64),
                "resource_begin rejected {}",
                path.display()
            );
            for (index, chunk) in bytes.chunks(64 * 1024).enumerate() {
                assert!(
                    plugin.write_resource((index * 64 * 1024) as u64, chunk),
                    "resource_write rejected {}",
                    path.display()
                );
            }
            assert!(
                plugin.end_resource(),
                "resource_end rejected {}",
                path.display()
            );
            let mut catalog = vec![0_u8; MAX_TRANSFER_BYTES];
            let length = plugin
                .write_preset_catalog(&mut catalog)
                .unwrap_or_else(|| panic!("catalog failed for {}", path.display()));
            let catalog: serde_json::Value = serde_json::from_slice(&catalog[..length]).unwrap();
            assert_eq!(
                catalog["presets"].as_array().map(Vec::len),
                Some(1),
                "direct bundle should contain one NKI: {}",
                path.display()
            );
            let mut output = [0.0; 256];
            let mut peak = 0.0f32;
            let note = MidiEvent {
                frame: 0,
                data: [0x90, 60, 100],
                length: 3,
            };
            for block in 0..96 {
                let midi = if block == 0 {
                    std::slice::from_ref(&note)
                } else {
                    &[]
                };
                plugin.process(&[], &mut output, midi, &[], 128, 0, 2);
                for value in output {
                    assert!(value.is_finite());
                    peak = peak.max(value.abs());
                }
            }
            eprintln!("{} peak={peak}", path.display());
            assert!(peak > 0.0, "silent instrument {}", path.display());
        }
    }

    fn deliver(plugin: &mut PortableSoundfonts, id: &str, bytes: &[u8]) -> bool {
        if !plugin.begin_resource(id, bytes.len() as u64) {
            return false;
        }
        for (index, chunk) in bytes.chunks(64 * 1024).enumerate() {
            if !plugin.write_resource((index * 64 * 1024) as u64, chunk) {
                return false;
            }
        }
        plugin.end_resource()
    }

    #[test]
    fn state_round_trips_every_parameter() {
        let mut plugin = PortableSoundfonts::default();
        let values = [
            (0, 0.4),
            (1, 0.6),
            (2, 1.2),
            (3, 2.5),
            (4, 0.5),
            (5, -0.2),
            (6, 0.8),
            (7, 3.0),
            (8, -0.3),
            (9, 0.25),
            (10, 1.1),
        ];
        for (index, value) in values {
            assert!(plugin.set_parameter(index, value), "{index}");
        }
        let mut buffer = vec![0_u8; MAX_TRANSFER_BYTES];
        let length = plugin.save_state(&mut buffer).unwrap();

        let mut restored = PortableSoundfonts::default();
        assert!(restored.load_state(&buffer[..length]));
        for index in 0..PARAMETER_COUNT {
            assert_eq!(
                restored.get_parameter(index),
                plugin.get_parameter(index),
                "parameter {index}"
            );
        }
    }

    #[test]
    fn an_empty_state_restores_the_defaults() {
        // What every preset and session saved before 0.6.4 carries.
        let mut plugin = PortableSoundfonts::default();
        assert!(plugin.load_state(&[]));
        assert_eq!(plugin.get_parameter(0), Some(DEFAULT_MASTER_VOLUME));
        assert_eq!(plugin.get_parameter(1), Some(DEFAULT_FX_AMOUNT));
    }

    #[test]
    fn a_malformed_state_changes_nothing() {
        let mut source = PortableSoundfonts::default();
        assert!(source.set_parameter(0, 0.3));
        let mut buffer = vec![0_u8; 512];
        let length = source.save_state(&mut buffer).unwrap();
        let good = buffer[..length].to_vec();

        let mut bad_magic = good.clone();
        bad_magic[0] = b'X';
        let mut bad_layout = good.clone();
        bad_layout[4] = 9;
        let truncated = good[..length - 1].to_vec();
        // The last value is not a number; the first, volume, is valid and
        // must still not be applied.
        let mut not_finite = good.clone();
        not_finite[length - 8..].copy_from_slice(&f64::NAN.to_le_bytes());

        for case in [bad_magic, bad_layout, truncated, not_finite] {
            let mut plugin = PortableSoundfonts::default();
            assert!(!plugin.load_state(&case));
            assert_eq!(plugin.get_parameter(0), Some(DEFAULT_MASTER_VOLUME));
        }
    }

    #[test]
    fn parameters_a_newer_build_saved_are_skipped() {
        let mut state = STATE_MAGIC.to_vec();
        state.extend_from_slice(&STATE_LAYOUT.to_le_bytes());
        state.extend_from_slice(&2_u16.to_le_bytes());
        for (index, value) in [(0_u32, 0.5_f64), (99, 7.0)] {
            state.extend_from_slice(&index.to_le_bytes());
            state.extend_from_slice(&value.to_le_bytes());
        }
        let mut plugin = PortableSoundfonts::default();
        assert!(plugin.load_state(&state));
        assert_eq!(plugin.get_parameter(0), Some(0.5));
    }

    #[test]
    fn state_covers_every_published_parameter() {
        let schema: serde_json::Value =
            serde_json::from_str(include_str!("../package/metadata/parameters.json")).unwrap();
        let mut indices: Vec<u64> = schema["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .map(|parameter| parameter["index"].as_u64().unwrap())
            .collect();
        indices.sort_unstable();
        let expected: Vec<u64> = (0..u64::from(PARAMETER_COUNT)).collect();
        assert_eq!(indices, expected);
    }

    #[test]
    fn a_replacement_user_bank_keeps_the_selected_instrument() {
        let bank = nki_bank::test_rf_bank(&[("left", 960), ("right", 960)]);
        let mut plugin = PortableSoundfonts::default();
        assert!(plugin.prepare(48_000.0, 128, 0, 2));
        assert!(deliver(&mut plugin, USER_RESOURCE_ID, &bank));
        assert!(plugin.load_preset("rf.right"));
        assert!(deliver(&mut plugin, USER_RESOURCE_ID, &bank));
        let player = plugin.instrument_bank.as_ref().unwrap();
        assert!(player.is_preloaded());
        assert_eq!(player.selected_id(), Some("rf.right"));
    }

    #[test]
    #[ignore = "set RF_SOUNDFONTS_SF2 to a local SoundFont file to run"]
    fn a_user_bank_releases_the_factory_soundfont() {
        let path = std::env::var("RF_SOUNDFONTS_SF2").expect("RF_SOUNDFONTS_SF2 not set");
        let factory = std::fs::read(path).expect("cannot read the SoundFont");
        let mut plugin = PortableSoundfonts::default();
        assert!(plugin.prepare(48_000.0, 128, 0, 2));
        assert!(deliver(&mut plugin, RESOURCE_ID, &factory));
        assert!(plugin.sound_font.is_some() && plugin.synth.is_some());

        let bank = nki_bank::test_rf_bank(&[("left", 960)]);
        assert!(deliver(&mut plugin, USER_RESOURCE_ID, &bank));
        assert!(
            plugin.sound_font.is_none(),
            "factory SoundFont still resident"
        );
        assert!(plugin.synth.is_none());

        let note_on = MidiEvent {
            frame: 0,
            data: [0x90, 60, 100],
            length: 3,
        };
        let mut output = vec![0.0_f32; 128 * 2];
        plugin.process(&[], &mut output, &[note_on], &[], 128, 0, 2);
        assert!(output.iter().any(|sample| sample.abs() > 0.0));
    }

    #[test]
    fn the_declared_api_covers_the_host_methods_the_surfaces_call() {
        // RackForge added these between plugin API 1.8 and 1.9; the comment
        // above `[api]` in the manifest says why 1.9 is the floor.
        let surfaces = include_str!("../package/web/app.js");
        let needs_1_9 = [
            "plugin.preview_resource",
            "plugin.activate_resource",
            "edit_mode",
        ]
        .iter()
        .any(|feature| surfaces.contains(feature));
        let manifest = include_str!("../package/rackforge-plugin.toml");
        let minor: u32 = manifest
            .lines()
            .skip_while(|line| line.trim() != "[api]")
            .find_map(|line| line.trim().strip_prefix("minor = "))
            .and_then(|value| value.parse().ok())
            .expect("the manifest declares [api] minor");
        if needs_1_9 {
            assert!(
                minor >= 9,
                "the surfaces need plugin API 1.9, manifest says 1.{minor}"
            );
        }
    }

    #[test]
    fn package_metadata_matches_the_crate_version() {
        let version = env!("CARGO_PKG_VERSION");
        let manifest = include_str!("../package/rackforge-plugin.toml");
        assert!(
            manifest.contains(&format!("version = \"{version}\"")),
            "rackforge-plugin.toml version must match the crate version {version}"
        );
        let runtime = include_str!("../package/metadata/runtime.json");
        assert!(
            runtime.contains(&format!("\"version\": \"{version}\"")),
            "runtime.json version must match the crate version {version}"
        );
    }
}
