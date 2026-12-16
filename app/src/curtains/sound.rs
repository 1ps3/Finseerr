//! A short stereo score for the reveal. Render only requested stems on a
//! worker. libmpv accepts the PCM WAV directly via its in-memory hex protocol.
use std::{
    f32::consts::TAU,
    ffi::CString,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

const RATE: usize = 24_000;
const FRAMES: usize = RATE * 8;
type Stereo = [f32; 2];

pub(crate) struct Sound {
    stop: Arc<AtomicBool>,
    worker: thread::Thread,
}

impl Sound {
    pub(crate) fn start(music: bool, ambience: bool, volume: f64) -> Option<Self> {
        if !(music || ambience) || !volume.is_finite() || volume <= 0. {
            return None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let worker = thread::Builder::new()
            .name("finseerr-intro".into())
            .spawn(move || {
                let Some(samples) = mix(music, ambience, &cancelled) else {
                    return;
                };
                let cue = wav_url(&samples, volume);
                if !cancelled.load(Ordering::Acquire) {
                    // An unavailable audio device must never delay the feature.
                    let _ = crate::player::play_intro(&cue, &cancelled);
                }
            })
            .ok()?
            .thread()
            .clone();
        Some(Self { stop, worker })
    }
}
impl Drop for Sound {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.worker.unpark();
    }
}

fn smooth(t: f32) -> f32 {
    let u = t.clamp(0., 1.);
    u * u * (3. - 2. * u)
}

// Voice the lower fifths in the strings and let the upper brass answer.
// Each pair has a slightly different tuning and stereo position.
fn note(out: &mut [Stereo], start: f32, end: f32, hz: f32, gain: f32, pan: f32, horn: bool) {
    let from = (start * RATE as f32) as usize;
    let until = ((end * RATE as f32) as usize).min(out.len());
    let step = TAU * hz / RATE as f32;
    let (attack, release) = if horn { (0.16, 0.70) } else { (0.62, 1.08) };
    for (i, stereo) in out[from..until].iter_mut().enumerate() {
        let t = i as f32 / RATE as f32;
        let env = smooth(t / attack) * smooth((end - start - t) / release);
        let phase = step * i as f32 + 0.086 * (t * TAU * 4.7).sin();
        let a = phase.sin();
        let b = (phase * 1.0027).sin();
        let overtone =
            (2. * phase).sin() * (if horn { 0.39 } else { 0.15 }) + (3. * phase).sin() * 0.12;
        let v = gain * env;
        stereo[0] += v * (0.62 * a + 0.38 * b + overtone) * (1. - pan);
        stereo[1] += v * (0.38 * a + 0.62 * b + overtone) * (1. + pan);
    }
}

fn music_stem(out: &mut [Stereo], stop: &AtomicBool) -> Option<()> {
    // Dadd9, Gmaj9, Asus4, D. The resolution lands as the track starts moving.
    for (start, end, notes) in [
        (1.12, 3.94, [73.42, 110., 185., 220., 329.63]),
        (2.98, 5.07, [98., 146.83, 220., 246.94, 369.99]),
        (4.22, 6.10, [110., 164.81, 220., 293.66, 329.63]),
        (5.36, 7.88, [73.42, 110., 146.83, 220., 369.99]),
    ] {
        for (index, hz) in notes.into_iter().enumerate() {
            if stop.load(Ordering::Acquire) {
                return None;
            }
            let pan = [0., 0.28, -0.22, 0.43, -0.47][index];
            note(
                out,
                start + index as f32 * 0.052,
                end,
                hz,
                0.047,
                pan,
                false,
            );
        }
    }
    for (start, end, hz) in [
        (1.94, 3.06, 220.),
        (2.56, 3.57, 293.66),
        (3.17, 4.54, 369.99),
        (4.03, 5.08, 440.),
        (4.67, 5.99, 329.63),
        (5.46, 7.54, 587.33),
        (5.56, 7.88, 293.66),
    ] {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        note(out, start, end, hz, 0.072, -0.08, true);
    }
    Some(())
}

fn noise(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    (*seed >> 8) as f32 / 8_388_608. - 1.
}

fn ambience_stem(out: &mut [Stereo], stop: &AtomicBool) -> Option<()> {
    let mut seed = 0x33dc98e1;
    // Overlapping, wordless voices in the stalls. Break each voice into
    // irregular syllables and let the crowd settle as the logo lights up.
    for _ in 0..13 {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        let pan = noise(&mut seed) * 0.82;
        let fundamental = 157. + noise(&mut seed) * 58.;
        let mut first = ((noise(&mut seed) + 1.) * 0.22 * RATE as f32) as usize;
        while first < RATE * 4 {
            let length = ((0.22 + noise(&mut seed) * 0.10) * RATE as f32) as usize;
            let step = TAU * fundamental * (1. + noise(&mut seed) * 0.09) / RATE as f32;
            let vowel = 3. + noise(&mut seed).round();
            for (i, frame) in out[first..first + length].iter_mut().enumerate() {
                let t = (first + i) as f32 / RATE as f32;
                let u = i as f32 / length as f32;
                let a = step * i as f32 * (1. - u * 0.03);
                let voice = 0.38 * a.sin() + 0.44 * (vowel * a).sin() + 0.18 * (a * 7.).sin();
                let sample = 0.009
                    * voice
                    * smooth(u * 6.)
                    * smooth((1. - u) * 2.5)
                    * smooth((3.95 - t) / 2.1);
                frame[0] += sample * (1. - pan);
                frame[1] += sample * (1. + pan);
            }
            first += length + ((noise(&mut seed) + 1.) * 0.07 * RATE as f32) as usize;
        }
    }
    // Diffuse room wash, then a wide rolling fabric sound as the curtains part.
    let mut slow = [0.; 2];
    let mut fast = [0.; 2];
    for (i, frame) in out.iter_mut().enumerate() {
        let t = i as f32 / RATE as f32;
        let house = 0.031 * smooth((3.9 - t) / 2.);
        let cloth = 0.15 * smooth((t - 5.94) / 0.56) * smooth((7.94 - t) / 1.10);
        for c in 0..2 {
            let input = noise(&mut seed);
            slow[c] += 0.016 * (input - slow[c]);
            fast[c] += 0.21 * (input - fast[c]);
            frame[c] += (slow[c] * 1.1 + fast[c] * 0.34) * (house + cloth);
        }
    }
    Some(())
}

fn mix(music: bool, ambience: bool, stop: &AtomicBool) -> Option<Vec<Stereo>> {
    if stop.load(Ordering::Acquire) {
        return None;
    }
    let mut out = vec![[0.; 2]; FRAMES];
    if music {
        music_stem(&mut out, stop)?;
    }
    if ambience {
        ambience_stem(&mut out, stop)?;
    }
    // Short, cross-fed reflections provide depth without a persistent mixer.
    for i in 0..out.len() {
        if i > RATE / 11 {
            let a = out[i - RATE / 11];
            let b = out[i - RATE / 17];
            out[i][0] += 0.17 * a[1] + 0.10 * b[0];
            out[i][1] += 0.14 * b[0] + 0.12 * a[1];
        }
        let t = i as f32 / RATE as f32;
        let edge = smooth(t / 0.42) * smooth((8. - t) / 0.46);
        out[i][0] *= edge;
        out[i][1] *= edge;
    }
    Some(out)
}

fn wav_url(samples: &[Stereo], volume: f64) -> CString {
    let len = (samples.len() * 4) as u32;
    let rate = RATE as u32;
    let mut data = Vec::with_capacity(44 + len as usize);
    data.extend(b"RIFF");
    data.extend((len + 36).to_le_bytes());
    data.extend(b"WAVEfmt ");
    data.extend(16u32.to_le_bytes());
    data.extend(1u16.to_le_bytes());
    data.extend(2u16.to_le_bytes());
    data.extend(rate.to_le_bytes());
    data.extend((rate * 4).to_le_bytes());
    data.extend(4u16.to_le_bytes());
    data.extend(16u16.to_le_bytes());
    data.extend(b"data");
    data.extend(len.to_le_bytes());
    let gain = (volume.clamp(0., 100.) / 100.) as f32;
    for s in samples.iter().flatten() {
        let pcm = (s.clamp(-1., 1.) * gain * i16::MAX as f32).round() as i16;
        data.extend(pcm.to_le_bytes());
    }
    const HEX: &[u8] = b"0123456789abcdef";
    let mut url = Vec::with_capacity(6 + 2 * data.len());
    url.extend(b"hex://");
    for byte in data {
        url.push(HEX[(byte >> 4) as usize]);
        url.push(HEX[(byte & 15) as usize]);
    }
    CString::new(url).expect("hexadecimal contains no NUL bytes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn muted_or_cancelled_cues_do_no_work() {
        assert!(Sound::start(false, false, 100.).is_none());
        assert!(Sound::start(true, true, 0.).is_none());
        assert!(Sound::start(true, true, f64::NAN).is_none());
        assert!(mix(true, true, &AtomicBool::new(true)).is_none());
    }

    #[test]
    fn music_and_ambience_are_independent_and_fade_to_silence() {
        let stop = AtomicBool::new(false);
        let music = mix(true, false, &stop).unwrap();
        let ambience = mix(false, true, &stop).unwrap();
        assert_eq!(music.len(), FRAMES);
        assert_eq!(ambience.len(), FRAMES);
        assert!(music[..RATE].iter().flatten().all(|&v| v == 0.));
        assert!(music[2 * RATE..].iter().flatten().any(|v| v.abs() > 0.08));
        assert!(ambience[..RATE].iter().flatten().any(|v| v.abs() > 0.005));
        assert!(
            ambience[6 * RATE..]
                .iter()
                .flatten()
                .any(|v| v.abs() > 0.005)
        );
        assert!(
            music
                .iter()
                .flatten()
                .zip(ambience.iter().flatten())
                .all(|(a, b)| (a + b).abs() < 1.)
        );
        for stem in [music, ambience] {
            assert_eq!(stem[0], [0., 0.]);
            assert!(stem.last().unwrap().iter().all(|v| v.abs() < 1e-6));
        }
    }

    #[test]
    #[ignore = "requires the staged libmpv, uses its null audio sink"]
    fn native_intro_wav() {
        let stop = AtomicBool::new(false);
        let samples = mix(true, true, &stop).unwrap();
        let url = wav_url(&samples, 65.);
        assert!(url.to_bytes().starts_with(b"hex://52494646"));
        crate::player::play_intro(&url, &stop).unwrap();
    }
}
