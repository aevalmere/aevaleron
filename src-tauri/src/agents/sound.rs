//! The chime that comes with a card: one for "finished", one for "needs
//! you", in five styles and five volumes. Every sound is a WAV file built
//! into the exe, so there is nothing to go missing. Port of Aevalsistant's
//! `Sound.cs`.

use std::collections::HashMap;
use std::sync::OnceLock;

use parking_lot::Mutex;

use super::native;

/// The choices in Settings, in the order `soundStyle` numbers them.
pub const STYLES: [&str; 5] = ["Glass", "Marimba", "Bell", "Harp", "Blip"];
/// The choices in Settings, in the order `volume` numbers them.
pub const VOLUMES: [&str; 5] = ["Quiet", "Soft", "Normal", "Loud", "Max"];

/// The files peak at -12 dBFS, so the loudest step still stays a decibel
/// under full scale. The middle step plays the files as they are.
const GAIN_DB: [f64; 5] = [-12.0, -6.0, 0.0, 6.0, 11.0];

/// Each style's pair: finished, needs you.
static WAVS: [[&[u8]; 2]; 5] = [
    [
        include_bytes!("../../assets/sounds/done.wav"),
        include_bytes!("../../assets/sounds/needs-you.wav"),
    ],
    [
        include_bytes!("../../assets/sounds/marimba-done.wav"),
        include_bytes!("../../assets/sounds/marimba-needs-you.wav"),
    ],
    [
        include_bytes!("../../assets/sounds/bell-done.wav"),
        include_bytes!("../../assets/sounds/bell-needs-you.wav"),
    ],
    [
        include_bytes!("../../assets/sounds/harp-done.wav"),
        include_bytes!("../../assets/sounds/harp-needs-you.wav"),
    ],
    [
        include_bytes!("../../assets/sounds/blip-done.wav"),
        include_bytes!("../../assets/sounds/blip-needs-you.wav"),
    ],
];

/// The sounds made so far, by style, kind and volume.
type Made = HashMap<(usize, bool, usize), &'static [u8]>;

/// A style or volume as stored, kept inside the five there are.
fn step(value: u8) -> usize {
    usize::from(value).min(4)
}

/// The sound for a card, at a volume: the file itself at the middle step,
/// else a copy with the volume in its samples, made on first use and kept
/// for the life of the app. A sound that is playing must stay in memory,
/// and there are fifty at most.
fn sound(needs_you: bool, style: u8, volume: u8) -> &'static [u8] {
    let (style, volume) = (step(style), step(volume));
    let wav = WAVS[style][usize::from(needs_you)];
    if GAIN_DB[volume] == 0.0 {
        return wav;
    }
    static MADE: OnceLock<Mutex<Made>> = OnceLock::new();
    let mut made = MADE.get_or_init(|| Mutex::new(HashMap::new())).lock();
    let kept: &'static [u8] = made
        .entry((style, needs_you, volume))
        .or_insert_with(|| Box::leak(scaled(wav, GAIN_DB[volume]).into_boxed_slice()));
    kept
}

/// Plays the chime and returns at once. Windows plays one such sound per
/// process, so a newer chime cuts off one still ringing, which is wanted.
/// Silent while Windows says not to interrupt: a presentation, a
/// full-screen app or a game.
pub fn play(needs_you: bool, style: u8, volume: u8) {
    if native::do_not_disturb() {
        return;
    }
    native::play_wav(sound(needs_you, style, volume));
}

/// A copy of a 16-bit PCM WAV with every sample multiplied by the gain.
/// PlaySound has no volume of its own, and changing this app's volume in
/// the Windows mixer would outlive the app, so the samples carry it.
/// Anything that would pass full scale is held there.
pub fn scaled(wav: &[u8], gain_db: f64) -> Vec<u8> {
    let mut copy = wav.to_vec();
    if gain_db == 0.0 {
        return copy;
    }
    let gain = 10f64.powf(gain_db / 20.0);
    let Some((body, size)) = data_chunk(&copy) else {
        return copy;
    };
    for pair in copy[body..body + size].chunks_exact_mut(2) {
        let sample = f64::from(i16::from_le_bytes([pair[0], pair[1]]));
        let loud = (sample * gain)
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX));
        pair.copy_from_slice(&(loud as i16).to_le_bytes());
    }
    copy
}

/// Where a WAV chunk's bytes are: the offset of its body and its length.
/// Chunks follow the 12-byte RIFF header, each an id, a length and a body
/// padded to an even length.
fn chunk(wav: &[u8], id: &[u8; 4]) -> Option<(usize, usize)> {
    let mut at = 12usize;
    while at + 8 <= wav.len() {
        let size = u32::from_le_bytes(wav[at + 4..at + 8].try_into().ok()?) as usize;
        let body = at + 8;
        if body + size > wav.len() {
            return None;
        }
        if &wav[at..at + 4] == id {
            return Some((body, size));
        }
        at = body + size + (size & 1);
    }
    None
}

fn data_chunk(wav: &[u8]) -> Option<(usize, usize)> {
    chunk(wav, b"data")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A WAV with one odd-length chunk before its samples.
    fn wav(samples: &[i16]) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        out.extend_from_slice(b"LIST");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&[1, 2, 3, 0]);
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(samples.len() as u32 * 2).to_le_bytes());
        for s in samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    fn samples(wav: &[u8]) -> Vec<i16> {
        let (body, size) = data_chunk(wav).unwrap();
        wav[body..body + size]
            .chunks_exact(2)
            .map(|p| i16::from_le_bytes([p[0], p[1]]))
            .collect()
    }

    #[test]
    fn the_volume_is_in_the_samples() {
        let quiet = wav(&[1000, -1000, 0, 20_000, -20_000]);
        // Six decibels down is half, six up is double (near enough).
        assert_eq!(
            samples(&scaled(&quiet, -6.0)),
            [501, -501, 0, 10_024, -10_024]
        );
        assert_eq!(samples(&scaled(&quiet, 6.0))[..3], [1995, -1995, 0]);
        // Past full scale it is held there, not wrapped round.
        assert_eq!(samples(&scaled(&quiet, 6.0))[3..], [i16::MAX, i16::MIN]);
        // No gain is the same bytes; so is everything outside the samples.
        assert_eq!(scaled(&quiet, 0.0), quiet);
        let loud = scaled(&quiet, 11.0);
        let (body, _) = data_chunk(&quiet).unwrap();
        assert_eq!(loud[..body], quiet[..body]);
        assert_eq!(loud.len(), quiet.len());
        // Not a WAV: handed back as it came.
        assert_eq!(scaled(b"nope", 6.0), b"nope");
        assert_eq!(scaled(&quiet[..30], 6.0), quiet[..30]);
    }

    #[test]
    fn every_chime_is_sixteen_bit_pcm_with_room_to_get_louder() {
        for (style, pair) in WAVS.iter().enumerate() {
            for wav in pair {
                assert_eq!(&wav[..4], b"RIFF", "{}", STYLES[style]);
                assert_eq!(&wav[8..12], b"WAVE");
                let (fmt, _) = chunk(wav, b"fmt ").unwrap();
                let word = |at: usize| u16::from_le_bytes([wav[fmt + at], wav[fmt + at + 1]]);
                assert_eq!(word(0), 1, "PCM");
                assert_eq!(word(14), 16, "16 bits a sample");
                let peak = samples(wav).iter().map(|s| s.unsigned_abs()).max().unwrap();
                assert!(peak > 0, "{} is not silence", STYLES[style]);
                // The loudest step adds 11 dB and must not clip.
                let loudest = samples(&scaled(wav, GAIN_DB[4]));
                let top = loudest.iter().map(|s| s.unsigned_abs()).max().unwrap();
                assert!(top < 32_767, "{} clips at Max", STYLES[style]);
            }
        }
    }

    #[test]
    fn the_five_volumes_are_five_different_sounds() {
        let peaks: Vec<u16> = (0..5u8)
            .map(|v| {
                let wav = sound(false, 0, v);
                samples(wav).iter().map(|s| s.unsigned_abs()).max().unwrap()
            })
            .collect();
        assert!(peaks.windows(2).all(|w| w[0] < w[1]), "{peaks:?}");
        // The middle step is the file itself, and a made sound is kept.
        assert_eq!(sound(true, 2, 2).as_ptr(), WAVS[2][1].as_ptr());
        assert_eq!(sound(true, 3, 4).as_ptr(), sound(true, 3, 4).as_ptr());
        // A stored number out of range reads as the last choice.
        assert_eq!(sound(false, 9, 2).as_ptr(), WAVS[4][0].as_ptr());
        assert_eq!((STYLES.len(), VOLUMES.len()), (5, 5));
    }
}
