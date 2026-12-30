use rf_soundfonts::{SampleParams, SoundfontError, Voice, VoiceConfig, Wave};

#[derive(Clone, Debug)]
pub(crate) enum ResidentWave {
    Float(Wave),
    Paged(rf_soundfonts::paged_audio::PagedWave),
    Pcm16(Wave<i16>),
}

impl ResidentWave {
    pub fn bytes(&self) -> u64 {
        match self {
            Self::Paged(wave) => std::mem::size_of_val(wave.head.samples.as_ref()) as u64,
            Self::Float(wave) => std::mem::size_of_val(wave.samples.as_ref()) as u64,
            Self::Pcm16(wave) => std::mem::size_of_val(wave.samples.as_ref()) as u64,
        }
    }

    pub fn frame_count(&self) -> usize {
        match self {
            Self::Paged(wave) => wave.frames,
            Self::Float(wave) => wave.frame_count(),
            Self::Pcm16(wave) => wave.frame_count(),
        }
    }

    pub fn sample_params(&self) -> Option<SampleParams> {
        match self {
            Self::Paged(wave) => wave.head.sample_params,
            Self::Float(wave) => wave.sample_params,
            Self::Pcm16(wave) => wave.sample_params,
        }
    }

    pub fn start(
        &self,
        params: SampleParams,
        note: u8,
        velocity: u8,
        sample_rate: u32,
        config: VoiceConfig,
    ) -> Result<Voice, SoundfontError> {
        match self {
            Self::Paged(wave) => {
                Voice::from_paged(wave, params, note, velocity, sample_rate, config)
            }
            Self::Float(wave) => {
                Voice::from_wave(wave, params, note, velocity, sample_rate, config)
            }
            Self::Pcm16(wave) => {
                Voice::from_pcm16(wave, params, note, velocity, sample_rate, config)
            }
        }
    }
}
