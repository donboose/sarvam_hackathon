use base64::{Engine, prelude::BASE64_STANDARD};

const LOUD: f64 = 300.0;
const END_SILENCE_MS: u64 = 500;

#[derive(Debug, PartialEq)]
pub enum Heard {
    Start,
    End,
}

/// Finds where speech starts and ends in 16-bit audio, standing in for Sarvam's own detector.
#[derive(Default)]
pub struct Listener {
    speaking: bool,
    quiet_ms: u64,
}

impl Listener {
    pub fn hear(&mut self, samples: &[u8], rate: u32) -> Option<Heard> {
        let count = samples.len() / 2;
        if count == 0 {
            return None;
        }
        let energy: f64 = samples
            .as_chunks()
            .0
            .iter()
            .map(|pair| f64::from(i16::from_le_bytes(*pair)).powi(2))
            .sum();
        if (energy / count as f64).sqrt() > LOUD {
            self.quiet_ms = 0;
            if !self.speaking {
                self.speaking = true;
                return Some(Heard::Start);
            }
        } else if self.speaking {
            self.quiet_ms += count as u64 * 1000 / u64::from(rate.max(1));
            if self.quiet_ms >= END_SILENCE_MS {
                return self.stop();
            }
        }
        None
    }

    /// Ends the current utterance early, as a flush does.
    pub fn stop(&mut self) -> Option<Heard> {
        self.quiet_ms = 0;
        std::mem::take(&mut self.speaking).then_some(Heard::End)
    }
}

/// Decodes a base64 audio message, dropping a WAV header if there is one.
pub fn decode(data: &str) -> Vec<u8> {
    let bytes = BASE64_STANDARD.decode(data).unwrap_or_default();
    if !bytes.starts_with(b"RIFF") {
        return bytes;
    }
    match bytes.windows(4).position(|window| window == b"data") {
        Some(start) => bytes.get(start + 8..).unwrap_or_default().to_vec(),
        None => bytes,
    }
}

/// 16-bit audio whose peak is 1000 times `number`, which marks the text it belongs to.
pub fn tone(number: u64, ms: u64, rate: u32) -> Vec<u8> {
    let peak = (number.min(30) * 1000) as i16;
    (0..u64::from(rate) * ms / 1000)
        .flat_map(|index| {
            let sample = if index / 20 % 2 == 0 { peak } else { -peak };
            sample.to_le_bytes()
        })
        .collect()
}

pub fn wav(samples: &[u8], rate: u32) -> Vec<u8> {
    let length = samples.len() as u32;
    let mut out = Vec::with_capacity(samples.len() + 44);
    out.extend(b"RIFF");
    out.extend((36 + length).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(rate.to_le_bytes());
    out.extend((rate * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend(length.to_le_bytes());
    out.extend(samples);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hears_one_utterance() {
        let mut listener = Listener::default();
        let speech = tone(5, 100, 16000);
        let silence = vec![0; 3200];
        assert_eq!(listener.hear(&silence, 16000), None);
        assert_eq!(listener.hear(&speech, 16000), Some(Heard::Start));
        assert_eq!(listener.hear(&speech, 16000), None);
        let heard: Vec<_> = (0..10)
            .filter_map(|_| listener.hear(&silence, 16000))
            .collect();
        assert_eq!(heard, [Heard::End]);
        assert_eq!(listener.stop(), None);
    }

    #[test]
    fn strips_wav_header() {
        let samples = tone(1, 10, 16000);
        let encoded = BASE64_STANDARD.encode(wav(&samples, 16000));
        assert_eq!(decode(&encoded), samples);
    }
}
