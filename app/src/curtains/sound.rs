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

const CLIP_TICKET_RIP: &[u8] = include_bytes!("../../artwork/foley/ticket_rip.ima");
const CLIP_HUSH_HALL: &[u8] = include_bytes!("../../artwork/foley/hush_hall.ima");
const CLIP_SHH_VOICE: &[u8] = include_bytes!("../../artwork/foley/shh_voice.ima");
const CLIP_POPCORN_BAG: &[u8] = include_bytes!("../../artwork/foley/popcorn_bag.ima");
const CLIP_PLASTIC_BAG: &[u8] = include_bytes!("../../artwork/foley/plastic_bag.ima");
const CLIP_PROJECTOR: &[u8] = include_bytes!("../../artwork/foley/projector.ima");
const CLIP_THROAT_CLEAR: &[u8] = include_bytes!("../../artwork/foley/throat_clear.ima");
const CLIP_COUGH: &[u8] = include_bytes!("../../artwork/foley/cough.ima");

const IMA_INDEX_TABLE: [i32; 16] = [-1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8];
const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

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
        let seed = (uuid::Uuid::new_v4().as_u128() as u32) | 1;
        let worker = thread::Builder::new()
            .name("finseerr-intro".into())
            .spawn(move || {
                let Some(samples) = mix_with_seed(music, ambience, seed, &cancelled) else {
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

    /// Play the perforated ticket tear cue aligned to the visual ticket-rip
    /// animation when a Cinema Mode screening begins.
    pub(crate) fn play_ticket_rip(reduced_motion: bool, volume: f64) -> Option<Self> {
        if !volume.is_finite() || volume <= 0. {
            return None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let worker = thread::Builder::new()
            .name("finseerr-ticket-rip".into())
            .spawn(move || {
                let samples = ticket_rip_samples(reduced_motion);
                if samples.is_empty() || cancelled.load(Ordering::Acquire) {
                    return;
                }
                let cue = wav_url(&samples, volume);
                if !cancelled.load(Ordering::Acquire) {
                    let _ = crate::player::play_intro(&cue, &cancelled);
                }
            })
            .ok()?
            .thread()
            .clone();
        Some(Self { stop, worker })
    }

    /// Play one subtle random audience sound (bags, cough, throat clear, or hush —
    /// never the ticket tear or projector) in the background while a movie plays.
    pub(crate) fn play_audience_cue(volume: f64) -> Option<Self> {
        if !volume.is_finite() || volume <= 0. {
            return None;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let cancelled = stop.clone();
        let seed = (uuid::Uuid::new_v4().as_u128() as u32) | 1;
        let worker = thread::Builder::new()
            .name("finseerr-audience".into())
            .spawn(move || {
                let samples = audience_cue_samples(seed);
                if samples.is_empty() || cancelled.load(Ordering::Acquire) {
                    return;
                }
                let cue = wav_url(&samples, volume);
                if !cancelled.load(Ordering::Acquire) {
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

fn rand01(seed: &mut u32) -> f32 {
    (noise(seed) + 1.) * 0.5
}

fn decode_ima(data: &[u8]) -> Vec<f32> {
    if data.len() < 4 {
        return Vec::new();
    }
    let mut predictor = i32::from(i16::from_le_bytes([data[0], data[1]]));
    let mut index = i32::from(data[2].min(88));
    let mut out = Vec::with_capacity(1 + (data.len() - 4) * 2);
    out.push(predictor as f32 / 32_768.);
    for &byte in &data[4..] {
        for code in [byte & 0x0F, (byte >> 4) & 0x0F] {
            let step = IMA_STEP_TABLE[index as usize];
            let mut vpdiff = step >> 3;
            if code & 4 != 0 {
                vpdiff += step;
            }
            if code & 2 != 0 {
                vpdiff += step >> 1;
            }
            if code & 1 != 0 {
                vpdiff += step >> 2;
            }
            if code & 8 != 0 {
                predictor -= vpdiff;
            } else {
                predictor += vpdiff;
            }
            predictor = predictor.clamp(-32_768, 32_767);
            index = (index + IMA_INDEX_TABLE[code as usize]).clamp(0, 88);
            out.push(predictor as f32 / 32_768.);
        }
    }
    out
}

/// Render the standalone perforated ticket tear cue aligned to the opening
/// visual ticket-rip overlay (`0.55 s` normal, `0.45 s` reduced motion).
fn ticket_rip_samples(reduced_motion: bool) -> Vec<Stereo> {
    let rip_start = if reduced_motion { 0.42 } else { 0.52 };
    let total_frames = (RATE * 14) / 10;
    let mut out = vec![[0.; 2]; total_frames];
    mix_foley_clip(&mut out, CLIP_TICKET_RIP, rip_start, 0.14, 0.06, 0.70, 0.15);
    out
}

/// Render one standalone subtle mid-movie theatre audience cue (2.6 s stereo).
/// Never includes the opening ticket tear or 16mm projector.
fn audience_cue_samples(seed_init: u32) -> Vec<Stereo> {
    let mut rng = seed_init.wrapping_mul(0x85eb_ca6b) ^ 0xc2b2_ae35;
    let (clip, gain, air) = match (rand01(&mut rng) * 6.0) as usize {
        0 => (CLIP_POPCORN_BAG, 0.11, 0.48),
        1 => (CLIP_PLASTIC_BAG, 0.10, 0.50),
        2 => (CLIP_THROAT_CLEAR, 0.095, 0.42),
        3 => (CLIP_COUGH, 0.095, 0.42),
        4 => (CLIP_HUSH_HALL, 0.11, 0.48),
        _ => (CLIP_SHH_VOICE, 0.105, 0.48),
    };
    let pan = (0.30 + rand01(&mut rng) * 0.44) * if rand01(&mut rng) < 0.5 { -1. } else { 1. };
    let total_frames = (RATE * 26) / 10;
    let mut out = vec![[0.; 2]; total_frames];
    mix_foley_clip(&mut out, clip, 0.12, gain, pan, air, 0.25);
    out
}

/// Mix a real CC0 foley clip into the stereo auditorium with gentle air
/// absorption, constant-power panning, and soft damped room early reflections.
fn mix_foley_clip(
    out: &mut [Stereo],
    clip: &[u8],
    start_secs: f32,
    gain: f32,
    pan: f32,
    air_alpha: f32,
    tail_fade_secs: f32,
) {
    let mono = decode_ima(clip);
    if mono.is_empty() {
        return;
    }
    let from = (start_secs.max(0.) * RATE as f32) as usize;
    if from >= out.len() {
        return;
    }
    // Distance air-absorption 1-pole LPF (softens harsh close-mic top end).
    let mut lp = 0.0_f32;
    let mut shaped = Vec::with_capacity(mono.len());
    for s in mono {
        lp += air_alpha * (s - lp);
        shaped.push(lp * gain);
    }
    let angle = (pan.clamp(-0.85, 0.85) + 1.) * 0.25 * std::f32::consts::PI;
    let dl = angle.cos();
    let dr = angle.sin();
    let tap_a = (0.021 * RATE as f32) as usize;
    let tap_b = (0.037 * RATE as f32) as usize;
    let tail = tap_b + 1;
    let total = (shaped.len() + tail).min(out.len() - from);
    let end_secs = out.len() as f32 / RATE as f32;
    let fade_out = tail_fade_secs.max(0.05);
    let mut rl_lp = 0.0_f32;
    let mut rr_lp = 0.0_f32;
    for i in 0..total {
        let dry = if i < shaped.len() { shaped[i] } else { 0. };
        let refl_a = i
            .checked_sub(tap_a)
            .and_then(|j| shaped.get(j))
            .copied()
            .unwrap_or(0.);
        let refl_b = i
            .checked_sub(tap_b)
            .and_then(|j| shaped.get(j))
            .copied()
            .unwrap_or(0.);
        rl_lp += 0.34 * ((refl_a * 0.14 + refl_b * 0.09) - rl_lp);
        rr_lp += 0.34 * ((refl_b * 0.14 + refl_a * 0.09) - rr_lp);
        let idx = from + i;
        let t = idx as f32 / RATE as f32;
        let edge = smooth(t / 0.10) * smooth((end_secs - t) / fade_out);
        out[idx][0] += (dry * dl + rl_lp) * edge;
        out[idx][1] += (dry * dr + rr_lp) * edge;
    }
}

#[cfg(test)]
#[cfg(test)]
const PROJECTOR_DURATION_SECS: f32 = 2.80;

#[derive(Clone, Copy)]
struct FoleyCue {
    clip: &'static [u8],
    start_secs: f32,
    gain: f32,
    pan: f32,
    air_alpha: f32,
    tail_fade_secs: f32,
}

struct FoleyPlan {
    audience: Vec<FoleyCue>,
    shush: Option<FoleyCue>,
    projector: Option<FoleyCue>,
}

/// Plan the randomized CC0 foley for the 8-second curtain reveal (never
/// includes the ticket tear, which plays separately when the ticket rips).
///
/// - When the 16mm projector rolls (~28%), it starts early enough (~4.92–5.12 s)
///   for the full 2.80 s clip (click + reel whir) to play and fade cleanly into
///   the opening of the movie at 8.0 s, and pre-projector audience ambience is
///   scaled back (0 or 1 brief early cue, no shush) to leave room for it.
/// - Otherwise, 1 or 2 distinct random audience noises play before the curtains
///   pull (opposite stereo sides when 2), followed by a shush at a 45% chance
///   from the opposite side of the preceding noise.
fn plan_opening_foley(seed_init: u32) -> FoleyPlan {
    const NOISES: [(&[u8], f32, f32); 4] = [
        (CLIP_POPCORN_BAG, 0.155, 0.58),
        (CLIP_PLASTIC_BAG, 0.145, 0.58),
        (CLIP_THROAT_CLEAR, 0.135, 0.46),
        (CLIP_COUGH, 0.135, 0.46),
    ];

    let mut rng = seed_init.wrapping_mul(0x9e37_79b1) ^ 0x5f37_59df;
    let first_pan =
        (0.28 + rand01(&mut rng) * 0.36) * if rand01(&mut rng) < 0.5 { -1. } else { 1. };
    let opposite_pan = |pan: f32, r: &mut u32| -pan * (0.75 + rand01(r) * 0.35);

    if rand01(&mut rng) < 0.28 {
        // Projector lands: leave room in the opening so the entire 2.80 s reel
        // plays cleanly and fades into the feature start at 8.0 s.
        let mut audience = Vec::with_capacity(1);
        if rand01(&mut rng) < 0.55 {
            let idx = (rand01(&mut rng) * NOISES.len() as f32).min(3.0) as usize;
            let (clip, gain, air_alpha) = NOISES[idx];
            audience.push(FoleyCue {
                clip,
                start_secs: 0.55 + rand01(&mut rng) * 0.95,
                gain: gain * 0.85,
                pan: first_pan,
                air_alpha,
                tail_fade_secs: 0.46,
            });
        }
        let proj_start = 4.92 + rand01(&mut rng) * 0.20;
        let proj_pan = -0.08 + rand01(&mut rng) * 0.16;
        return FoleyPlan {
            audience,
            shush: None,
            projector: Some(FoleyCue {
                clip: CLIP_PROJECTOR,
                start_secs: proj_start,
                gain: 0.165,
                pan: proj_pan,
                air_alpha: 0.56,
                tail_fade_secs: 0.45,
            }),
        };
    }

    let two_noises = rand01(&mut rng) < 0.50;
    let has_shush = rand01(&mut rng) < 0.45;
    let idx1 = (rand01(&mut rng) * NOISES.len() as f32).min(3.0) as usize;
    let (clip1, gain1, air1) = NOISES[idx1];

    let mut audience = Vec::with_capacity(2);
    let (last_t, last_pan) = if two_noises {
        let t1 = 0.55 + rand01(&mut rng) * 0.70;
        audience.push(FoleyCue {
            clip: clip1,
            start_secs: t1,
            gain: gain1,
            pan: first_pan,
            air_alpha: air1,
            tail_fade_secs: 0.46,
        });

        let idx2 = (idx1 + 1 + (rand01(&mut rng) * 3.0).min(2.0) as usize) % NOISES.len();
        let (clip2, gain2, air2) = NOISES[idx2];
        let pan2 = opposite_pan(first_pan, &mut rng);
        let t2 = (t1 + 1.20 + rand01(&mut rng) * 0.65).min(3.10);
        audience.push(FoleyCue {
            clip: clip2,
            start_secs: t2,
            gain: gain2,
            pan: pan2,
            air_alpha: air2,
            tail_fade_secs: 0.46,
        });
        (t2, pan2)
    } else {
        let t1 = if has_shush {
            0.65 + rand01(&mut rng) * 1.15
        } else {
            0.75 + rand01(&mut rng) * 1.85
        };
        audience.push(FoleyCue {
            clip: clip1,
            start_secs: t1,
            gain: gain1,
            pan: first_pan,
            air_alpha: air1,
            tail_fade_secs: 0.46,
        });
        (t1, first_pan)
    };

    let shush = has_shush.then(|| {
        let (clip, gain) = if rand01(&mut rng) < 0.52 {
            (CLIP_HUSH_HALL, 0.165)
        } else {
            (CLIP_SHH_VOICE, 0.16)
        };
        let t_shush = if two_noises {
            (last_t + 0.95 + rand01(&mut rng) * 0.55).min(4.45)
        } else {
            (last_t + 1.05 + rand01(&mut rng) * 0.70).min(3.80)
        };
        FoleyCue {
            clip,
            start_secs: t_shush,
            gain,
            pan: opposite_pan(last_pan, &mut rng),
            air_alpha: 0.55,
            tail_fade_secs: 0.46,
        }
    });

    FoleyPlan {
        audience,
        shush,
        projector: None,
    }
}

/// Mix the planned CC0 cinema foley cues into the stereo auditorium buffer.
fn add_cinema_foley(out: &mut [Stereo], plan: &FoleyPlan) {
    for cue in plan
        .audience
        .iter()
        .chain(plan.shush.iter())
        .chain(plan.projector.iter())
    {
        mix_foley_clip(
            out,
            cue.clip,
            cue.start_secs,
            cue.gain,
            cue.pan,
            cue.air_alpha,
            cue.tail_fade_secs,
        );
    }
}

fn ambience_stem(
    out: &mut [Stereo],
    seed_init: u32,
    has_projector: bool,
    stop: &AtomicBool,
) -> Option<()> {
    let mut seed = seed_init ^ 0x33dc98e1;
    let crowd_scale = if has_projector { 0.72 } else { 1.0 };
    let cloth_scale = if has_projector { 0.60 } else { 1.0 };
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
                    * crowd_scale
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
        let house = 0.031 * crowd_scale * smooth((3.9 - t) / 2.);
        let cloth = 0.15 * cloth_scale * smooth((t - 5.94) / 0.56) * smooth((7.94 - t) / 1.10);
        for c in 0..2 {
            let input = noise(&mut seed);
            slow[c] += 0.016 * (input - slow[c]);
            fast[c] += 0.21 * (input - fast[c]);
            frame[c] += (slow[c] * 1.1 + fast[c] * 0.34) * (house + cloth);
        }
    }
    Some(())
}

#[cfg(test)]
fn mix(music: bool, ambience: bool, stop: &AtomicBool) -> Option<Vec<Stereo>> {
    mix_with_seed(music, ambience, 0, stop)
}

fn mix_with_seed(music: bool, ambience: bool, seed: u32, stop: &AtomicBool) -> Option<Vec<Stereo>> {
    if stop.load(Ordering::Acquire) {
        return None;
    }
    let foley_plan = ambience.then(|| plan_opening_foley(seed));
    let mut out = vec![[0.; 2]; FRAMES];
    if music {
        music_stem(&mut out, stop)?;
    }
    if let Some(plan) = &foley_plan {
        ambience_stem(&mut out, seed, plan.projector.is_some(), stop)?;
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
    // Layer real CC0 foley AFTER the 59/91 ms reflection loop so crisp transients
    // sit cleanly in the plush theatre without metallic slapback echo.
    if let Some(plan) = &foley_plan {
        add_cinema_foley(&mut out, plan);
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
    fn random_foley_seeds_vary_audibly_and_stay_within_headroom() {
        let stop = AtomicBool::new(false);
        for clip in [
            CLIP_TICKET_RIP,
            CLIP_HUSH_HALL,
            CLIP_SHH_VOICE,
            CLIP_POPCORN_BAG,
            CLIP_PLASTIC_BAG,
            CLIP_PROJECTOR,
            CLIP_THROAT_CLEAR,
            CLIP_COUGH,
        ] {
            let pcm = decode_ima(clip);
            assert!(pcm.len() > 2_000);
            assert!(pcm.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
        }
        let a = mix_with_seed(true, true, 101, &stop).unwrap();
        let b = mix_with_seed(true, true, 202, &stop).unwrap();
        assert_ne!(a[RATE..RATE * 3], b[RATE..RATE * 3]);
        for seed in [1, 7, 19, 42, 101, 202, 777, 1337] {
            let mix = mix_with_seed(true, true, seed, &stop).unwrap();
            assert!(
                mix.iter().flatten().all(|v| v.is_finite() && v.abs() < 1.),
                "seed {seed} exceeded headroom"
            );
            let cue = audience_cue_samples(seed);
            assert!(cue.iter().flatten().any(|v| v.abs() > 0.005));
            assert!(cue.iter().flatten().all(|v| v.is_finite() && v.abs() < 0.4));
            assert!(cue.last().unwrap().iter().all(|v| v.abs() < 1e-6));
        }
        for reduced_motion in [false, true] {
            let rip = ticket_rip_samples(reduced_motion);
            assert!(rip.iter().flatten().any(|v| v.abs() > 0.005));
            assert!(rip.iter().flatten().all(|v| v.is_finite() && v.abs() < 0.4));
            assert!(rip.last().unwrap().iter().all(|v| v.abs() < 1e-6));
        }
    }

    #[test]
    fn opening_foley_excludes_ticket_rip_fits_full_projector_and_balances_non_projector_cues() {
        let mut projector_hits = 0usize;
        let mut non_projector = 0usize;
        let mut shush_hits = 0usize;
        let mut one_noise_hits = 0usize;
        let mut two_noise_hits = 0usize;
        for seed in 1u32..=600 {
            let plan = plan_opening_foley(seed);
            for cue in plan
                .audience
                .iter()
                .chain(plan.shush.iter())
                .chain(plan.projector.iter())
            {
                assert!(
                    !std::ptr::eq(cue.clip, CLIP_TICKET_RIP),
                    "opening curtains foley must not include the ticket tear"
                );
            }
            if let Some(proj) = plan.projector {
                projector_hits += 1;
                assert!(
                    proj.start_secs + PROJECTOR_DURATION_SECS <= 8.0,
                    "full 2.80 s projector clip must fit inside the 8 s opening (start={})",
                    proj.start_secs
                );
                assert!(
                    plan.audience.len() <= 1,
                    "projector opening should reduce pre-projector audience cues"
                );
                assert!(plan.shush.is_none());
            } else {
                non_projector += 1;
                assert!((1..=2).contains(&plan.audience.len()));
                if plan.audience.len() == 1 {
                    one_noise_hits += 1;
                } else {
                    two_noise_hits += 1;
                    assert!(!std::ptr::eq(plan.audience[0].clip, plan.audience[1].clip));
                    assert!(
                        plan.audience[0].pan.signum() != plan.audience[1].pan.signum(),
                        "two audience noises should sit on opposite sides"
                    );
                }
                if let Some(shush) = plan.shush {
                    shush_hits += 1;
                    let last = plan.audience.last().unwrap();
                    assert!(shush.start_secs > last.start_secs);
                    assert!(
                        shush.pan.signum() != last.pan.signum(),
                        "shush should answer from the opposite stereo side"
                    );
                }
            }
        }
        assert!(
            (110..=230).contains(&projector_hits),
            "projector={projector_hits}"
        );
        assert!(one_noise_hits > 100 && two_noise_hits > 100);
        let shush_rate = shush_hits as f32 / non_projector as f32;
        assert!(
            (0.35..=0.55).contains(&shush_rate),
            "expected ~45% shush rate, got {shush_rate:.2}"
        );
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
