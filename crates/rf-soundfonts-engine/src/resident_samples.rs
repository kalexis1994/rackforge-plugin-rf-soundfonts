use std::sync::Arc;

#[derive(Debug, Clone)]
pub(crate) enum ResidentSamples {
    Float(Arc<[f32]>),
    Pcm16(Arc<[i16]>),
}

impl From<Arc<[f32]>> for ResidentSamples {
    fn from(samples: Arc<[f32]>) -> Self {
        Self::Float(samples)
    }
}
impl From<Arc<[i16]>> for ResidentSamples {
    fn from(samples: Arc<[i16]>) -> Self {
        Self::Pcm16(samples)
    }
}

impl ResidentSamples {
    #[inline]
    pub(crate) fn frame(&self, frame: usize, channels: usize) -> Option<[f32; 2]> {
        let left = frame.checked_mul(channels)?;
        let right = left.checked_add(usize::from(channels > 1))?;
        match self {
            Self::Float(data) => Some([*data.get(left)?, *data.get(right)?]),
            Self::Pcm16(data) => Some([
                f32::from(*data.get(left)?) / 32768.0,
                f32::from(*data.get(right)?) / 32768.0,
            ]),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pcm_and_float_resident_frames_agree() {
        let packed = ResidentSamples::Pcm16(Arc::from([i16::MIN, 16384, 0, i16::MAX]));
        let float = ResidentSamples::Float(Arc::from([-1.0, 0.5, 0.0, 32767.0 / 32768.0]));
        for channels in [1, 2] {
            for frame in 0..=4 {
                assert_eq!(packed.frame(frame, channels), float.frame(frame, channels));
            }
        }
    }
}
