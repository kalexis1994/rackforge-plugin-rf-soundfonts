//! An import-free WASM instance shares a bounded page cache with its host
//! between process calls. Page zero means empty. Each voice starts on a
//! resident attack and requests pages ahead of its playback cursor.
use crate::{SampleLoop, SampleParams, Wave};
use std::cell::RefCell;

const SAMPLES: usize = 8192;
const SLOTS: usize = 512;
const LOOKAHEAD: u32 = 3;

#[repr(C)]
struct Slot {
    wanted: u32,
    loaded: u32,
    samples: [f32; SAMPLES],
}
struct Cache {
    slots: Vec<Slot>,
    used: [u64; SLOTS],
    clock: u64,
    misses: u32,
}

thread_local! {static CACHE:RefCell<Option<Cache>>=const{RefCell::new(None)};}

pub fn initialize() -> usize {
    CACHE.with_borrow_mut(|cache| {
        let mut slots = Vec::with_capacity(SLOTS);
        slots.resize_with(SLOTS, || Slot {
            wanted: 0,
            loaded: 0,
            samples: [0.0; SAMPLES],
        });
        let ptr = slots.as_mut_ptr() as usize;
        *cache = Some(Cache {
            slots,
            used: [0; SLOTS],
            clock: 0,
            misses: 0,
        });
        ptr
    })
}
pub fn missed_frames() -> u32 {
    CACHE.with_borrow(|cache| cache.as_ref().map_or(0, |c| c.misses))
}

impl Cache {
    fn request(&mut self, page: u32) -> usize {
        self.clock = self.clock.wrapping_add(1);
        let index = self
            .slots
            .iter()
            .position(|slot| slot.wanted == page)
            .unwrap_or_else(|| {
                let index = self
                    .used
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, age)| **age)
                    .unwrap()
                    .0;
                self.slots[index].wanted = page;
                self.slots[index].loaded = 0;
                index
            });
        self.used[index] = self.clock;
        index
    }
}

#[derive(Clone, Debug)]
pub struct PagedWave {
    pub head: Wave,
    pub frames: usize,
    pub peak: f32,
    first: u32,
}
impl PagedWave {
    pub fn parse(name: &str, bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 32 || !bytes.starts_with(b"RFPG") || !CACHE.with_borrow(Option::is_some) {
            return None;
        }
        let word = |i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
        let first = word(4);
        let frames = word(8) as usize;
        let channels = word(12);
        let rate = word(16);
        let peak = f32::from_bits(word(28));
        if first == 0
            || first > 524_289
            || !(1..=2).contains(&channels)
            || !(1..=16 * 1024 * 1024).contains(&frames)
            || !(8000..=384000).contains(&rate)
            || !peak.is_finite()
            || peak < 0.0
            || bytes.len() != 32 + 4 * (frames * channels as usize).min(SAMPLES)
        {
            return None;
        }
        let start = word(20) as usize;
        let end = word(24) as usize;
        let sample_params = (start < end && end <= frames).then_some(SampleParams {
            unity_note: 60,
            fine_tune: 0,
            attenuation_db: 0.0,
            sample_loop: Some(SampleLoop { start, end }),
        });
        let samples = bytes[32..]
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(f32::from_le_bytes)
            .collect();
        Some(Self {
            head: Wave {
                name: name.into(),
                sample_rate: rate,
                channels: channels as u8,
                source_bits: 32,
                samples,
                sample_params,
            },
            frames,
            peak,
            first,
        })
    }

    pub(crate) fn cursor(&self, looping: Option<SampleLoop>) -> PageCursor {
        let channels = self.head.channels as usize;
        let page_frames = SAMPLES / channels;
        let pages = self.frames.div_ceil(page_frames) as u32 - 1;
        let mut cursor = PageCursor {
            first: self.first,
            last: self.first + pages,
            channels,
            page_frames,
            page: 0,
            slot: 0,
            loop_page: looping
                .filter(|range| range.start >= page_frames)
                .map(|range| self.first + (range.start / page_frames) as u32 - 1),
        };
        if pages > 0 {
            CACHE.with_borrow_mut(|cache| {
                if let Some(cache) = cache {
                    cursor.schedule(cache, self.first)
                }
            });
        }
        cursor
    }
}

#[derive(Debug)]
pub(crate) struct PageCursor {
    first: u32,
    last: u32,
    channels: usize,
    page_frames: usize,
    page: u32,
    slot: usize,
    loop_page: Option<u32>,
}
impl PageCursor {
    fn schedule(&mut self, cache: &mut Cache, page: u32) {
        self.page = page;
        self.slot = cache.request(page);
        for ahead in page + 1..(page + LOOKAHEAD).min(self.last) {
            cache.request(ahead);
        }
        if let Some(start) = self.loop_page {
            cache.request(start);
        }
    }
    pub(crate) fn frame(&mut self, frame: usize) -> Option<[f32; 2]> {
        let tail = frame.checked_sub(self.page_frames)?;
        let page = self.first + (tail / self.page_frames) as u32;
        if page >= self.last {
            return None;
        }
        CACHE.with_borrow_mut(|cache| {
            let cache = cache.as_mut()?;
            if page != self.page || cache.slots[self.slot].wanted != page {
                self.schedule(cache, page);
            }
            let slot = &cache.slots[self.slot];
            if slot.loaded != page {
                cache.misses = cache.misses.saturating_add(1);
                return None;
            }
            let left = (tail % self.page_frames) * self.channels;
            Some([slot.samples[left], slot.samples[left + self.channels - 1]])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attacks_tails_and_backward_seeks_use_the_same_frame_numbers() {
        initialize();
        let mut bytes = b"RFPG".to_vec();
        for value in [1u32, 16384, 2, 48000, 4200, 15500, 1.0f32.to_bits()] {
            bytes.extend(value.to_le_bytes());
        }
        bytes.resize(32 + SAMPLES * 4, 0);
        let sample = PagedWave::parse("test", &bytes).unwrap();
        let mut cursor = sample.cursor(Some(SampleLoop {
            start: 4200,
            end: 15500,
        }));
        assert_eq!(sample.head.frame_count(), 4096);
        assert_eq!(cursor.frame(4096), None);
        CACHE.with_borrow_mut(|state| {
            for slot in &mut state.as_mut().unwrap().slots {
                slot.loaded = slot.wanted;
                slot.samples.fill(slot.wanted as f32);
            }
        });
        assert_eq!(cursor.frame(4096), Some([1.0, 1.0]));
        assert_eq!(cursor.frame(15499), Some([3.0, 3.0]));
        assert_eq!(cursor.frame(4200), Some([1.0, 1.0]));
        assert_eq!(cursor.frame(16384), None);
        assert_eq!(missed_frames(), 1);
    }
}
