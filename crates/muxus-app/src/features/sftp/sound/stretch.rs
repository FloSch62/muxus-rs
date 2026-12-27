//! Sound made faster or slower with its pitch kept, as a media element plays it at a
//! playback rate other than 1 (`preservesPitch`), and sound brought to another rate of
//! frames.
//!
//! [`Stretch`] is waveform-similarity overlap-add, the method of Chromium's
//! `AudioRendererAlgorithm`: the output is made of windows of the input, 20 ms long and half
//! overlapping; each is taken from where the playback rate says the sound should be by now,
//! moved by up to 15 ms to where it continues the window before it best.

/// The length of a window, in seconds (`kOlaWindowSizeMs`).
const WINDOW_SECONDS: f64 = 0.02;
/// How far around its place a window is looked for, in seconds to either side (half of
/// `kWsolaSearchIntervalMs`).
const REACH_SECONDS: f64 = 0.015;

/// Changes the speed of interleaved sound and keeps its pitch.
pub struct Stretch {
    channels: usize,
    speed: f64,
    /// Frames of a window, an even number, and of how far one is looked for.
    window: usize,
    reach: usize,
    /// One in how many frames is looked at when a window is first looked for.
    thin: usize,
    /// The window's rising half; the falling half is its mirror.
    rise: Vec<f32>,
    /// Input not done with, interleaved, and the frame of all input its first frame is.
    input: Vec<f32>,
    base: i64,
    /// All frames given so far.
    given: i64,
    /// Where in the input the next window belongs by the speed.
    place: f64,
    /// Where the window before was taken from.
    taken: Option<i64>,
    /// The falling half of the window before, already faded.
    tail: Vec<f32>,
    mono: Vec<f32>,
}

impl Stretch {
    pub fn new(rate: u32, channels: usize) -> Self {
        let half = ((WINDOW_SECONDS * f64::from(rate) / 2.).round() as usize).max(4);
        let window = half * 2;
        let rise = (0..half)
            .map(|i| {
                (0.5 - 0.5 * (std::f64::consts::PI * (i as f64 + 0.5) / half as f64).cos()) as f32
            })
            .collect();
        Self {
            channels,
            speed: 1.,
            window,
            reach: ((REACH_SECONDS * f64::from(rate)).round() as usize).max(4),
            thin: (rate / 12_000).clamp(1, 8) as usize,
            rise,
            input: Vec::new(),
            base: 0,
            given: 0,
            place: 0.,
            taken: None,
            tail: Vec::new(),
            mono: Vec::new(),
        }
    }

    /// How many times as fast the sound gets from now on.
    pub fn set_speed(&mut self, speed: f64) {
        self.speed = speed;
    }

    /// Forgets the sound given so far.
    pub fn reset(&mut self) {
        self.input.clear();
        self.base = 0;
        self.given = 0;
        self.place = 0.;
        self.taken = None;
        self.tail.clear();
    }

    /// Takes sound and appends what can be made of it so far to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.input.extend_from_slice(input);
        self.given += (input.len() / self.channels) as i64;
        self.windows(out, false);
    }

    /// Appends what is left of the sound given: its end.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        self.windows(out, true);
        out.append(&mut self.tail);
        self.reset();
    }

    fn windows(&mut self, out: &mut Vec<f32>, to_the_end: bool) {
        let (window, half, reach) = (
            self.window as i64,
            self.window as i64 / 2,
            self.reach as i64,
        );
        loop {
            let place = self.place.round() as i64;
            let follows = self.taken.map(|taken| taken + half);
            // What a window and the search for it need of the input.
            let needed = place.max(follows.unwrap_or(place)) + reach + window;
            if to_the_end {
                if place >= self.given {
                    break;
                }
                let have = self.base + (self.input.len() / self.channels) as i64;
                if needed > have {
                    self.input.resize(
                        self.input.len() + (needed - have) as usize * self.channels,
                        0.,
                    );
                }
            } else if needed > self.given {
                break;
            }
            let from = match follows {
                None => place,
                // The sound simply goes on where that is close enough to its place.
                Some(follows) if (follows - place).abs() <= reach => follows,
                Some(follows) => self.most_alike(follows, place),
            }
            .max(self.base);
            self.overlap(from, out);
            self.taken = Some(from);
            self.place += half as f64 * self.speed;
            // Input before the next search and before what follows this window is done with.
            let keep = (self.place.round() as i64 - reach)
                .min(from + half)
                .max(self.base);
            self.input
                .drain(..(keep - self.base) as usize * self.channels);
            self.base = keep;
        }
    }

    /// One channel made of all, of `frames` frames from frame `from` on.
    fn mixed(&mut self, from: i64, frames: usize) {
        let channels = self.channels;
        let start = (from - self.base).max(0) as usize * channels;
        self.mono.clear();
        self.mono.extend(
            self.input[start..]
                .chunks_exact(channels)
                .take(frames)
                .map(|frame| frame.iter().sum::<f32>()),
        );
        self.mono.resize(frames, 0.);
    }

    /// Where, around `place`, a window is most like the one at `follows`, which would go on
    /// the sound unbroken.
    fn most_alike(&mut self, follows: i64, place: i64) -> i64 {
        let (window, reach, thin) = (self.window, self.reach as i64, self.thin);
        self.mixed(follows, window);
        let wanted = std::mem::take(&mut self.mono);
        let first = (place - reach).max(self.base);
        let last = place + reach;
        self.mixed(first, (last - first) as usize + window);
        let around = std::mem::take(&mut self.mono);
        let alike = |at: usize, step: usize| {
            let (mut both, mut power) = (0f32, 1e-9f32);
            for (a, b) in around[at..at + window]
                .iter()
                .step_by(step)
                .zip(wanted.iter().step_by(step))
            {
                both += a * b;
                power += a * a;
            }
            both / power.sqrt()
        };
        let span = (last - first) as usize;
        let middle = ((place - first) as usize).min(span);
        // Of places as good as one another, the one nearest to where the sound should be:
        // they are tried from there outwards, and a farther one must be better to be taken.
        let best = |places: &mut dyn Iterator<Item = usize>, step: usize| {
            let mut best: Option<(usize, f32)> = None;
            for at in places {
                let like = alike(at, step);
                if best.is_none_or(|(_, most)| like > most + most.abs() * 1e-4) {
                    best = Some((at, like));
                }
            }
            best.map_or(middle, |(at, _)| at)
        };
        let outwards = |around: usize, steps: usize, step: usize| {
            (0..=steps)
                .flat_map(move |i| [around.checked_sub(i * step), Some(around + i * step)])
                .flatten()
        };
        // Roughly first, then to the frame around the best rough place.
        let rough = best(
            &mut outwards(middle, span / thin + 1, thin).filter(|at| *at <= span),
            thin,
        );
        let fine = best(&mut outwards(rough, thin, 1).filter(|at| *at <= span), 1);
        self.mono = around;
        first + fine as i64
    }

    /// Adds the window at `from` to the output: its rising half over the falling half of the
    /// window before, which is the output's next stretch; its falling half is kept.
    fn overlap(&mut self, from: i64, out: &mut Vec<f32>) {
        let (channels, half) = (self.channels, self.window / 2);
        let start = (from - self.base) as usize * channels;
        let block = &self.input[start..start + self.window * channels];
        if self.tail.is_empty() {
            // The first window starts the sound as it is.
            out.extend_from_slice(&block[..half * channels]);
        } else {
            for (i, frame) in block[..half * channels].chunks_exact(channels).enumerate() {
                for (channel, sample) in frame.iter().enumerate() {
                    out.push(self.tail[i * channels + channel] + sample * self.rise[i]);
                }
            }
        }
        self.tail.clear();
        for (i, frame) in block[half * channels..].chunks_exact(channels).enumerate() {
            let fall = self.rise[half - 1 - i];
            self.tail.extend(frame.iter().map(|sample| sample * fall));
        }
    }
}

/// How many input frames a resampled frame is made of, to either side.
const TAPS: usize = 16;

/// Brings interleaved sound from one rate of frames to another (a sinc filter under a Hann
/// window), for a device that plays at a rate of its own.
pub struct Resample {
    channels: usize,
    /// Input frames per output frame.
    step: f64,
    /// How much of the input's band is kept: all of it, or what the lower rate can hold.
    band: f64,
    /// Input not done with, interleaved, with `TAPS` frames of what came before.
    input: Vec<f32>,
    /// Where in `input` the next output frame is, in frames.
    at: f64,
}

impl Resample {
    pub fn new(from: u32, to: u32, channels: usize) -> Self {
        let step = f64::from(from) / f64::from(to);
        let mut resample = Self {
            channels,
            step,
            band: (1. / step).min(1.),
            input: Vec::new(),
            at: 0.,
        };
        resample.reset();
        resample
    }

    /// Forgets the sound given so far.
    pub fn reset(&mut self) {
        self.input.clear();
        self.input.resize(TAPS * self.channels, 0.);
        self.at = TAPS as f64;
    }

    /// Takes sound and appends what can be made of it so far to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.input.extend_from_slice(input);
        let channels = self.channels;
        let frames = self.input.len() / channels;
        while self.at.floor() as usize + TAPS < frames {
            let whole = self.at.floor() as usize;
            let part = self.at - whole as f64;
            let first = whole + 1 - TAPS;
            let start = out.len();
            out.resize(start + channels, 0.);
            let mut total = 0f64;
            for tap in 0..2 * TAPS {
                // How far this input frame is from the output frame, in input frames.
                let away = tap as f64 - (TAPS - 1) as f64 - part;
                let angle = std::f64::consts::PI * away * self.band;
                let sinc = if angle.abs() < 1e-9 {
                    1.
                } else {
                    angle.sin() / angle
                };
                let weight = sinc * (0.5 + 0.5 * (std::f64::consts::PI * away / TAPS as f64).cos());
                total += weight;
                let frame = &self.input[(first + tap) * channels..(first + tap + 1) * channels];
                for (sum, sample) in out[start..].iter_mut().zip(frame) {
                    *sum += (f64::from(*sample) * weight) as f32;
                }
            }
            for sum in &mut out[start..] {
                *sum = (f64::from(*sum) / total) as f32;
            }
            self.at += self.step;
        }
        let done = (self.at.floor() as usize + 1)
            .saturating_sub(TAPS)
            .min(frames);
        self.input.drain(..done * channels);
        self.at -= done as f64;
    }

    /// Appends what is left of the sound given: its end.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        let silence = vec![0.; TAPS * self.channels];
        self.process(&silence, out);
        self.reset();
    }
}

/// Interleaved sound of some channels as sound of others: one channel on both of two, two
/// as their mean on one, and more than two folded down to two (the centre and the
/// surrounds of 5.1 at -3 dB to both sides, as ITU-R BS.775 has it).
pub fn remix(input: &[f32], from: usize, to: usize, out: &mut Vec<f32>) {
    if from == to {
        out.extend_from_slice(input);
        return;
    }
    for frame in input.chunks_exact(from) {
        let (left, right) = match from {
            1 => (frame[0], frame[0]),
            2 => (frame[0], frame[1]),
            6 => {
                let half = std::f32::consts::FRAC_1_SQRT_2;
                let (left, right) = (
                    frame[0] + half * (frame[2] + frame[4]),
                    frame[1] + half * (frame[2] + frame[5]),
                );
                (left / (1. + 2. * half), right / (1. + 2. * half))
            }
            _ => {
                let lefts = frame.iter().step_by(2).sum::<f32>() / from.div_ceil(2) as f32;
                let rights =
                    frame.iter().skip(1).step_by(2).sum::<f32>() / (from / 2).max(1) as f32;
                (lefts, rights)
            }
        };
        match to {
            1 => out.push((left + right) / 2.),
            _ => {
                out.push(left);
                out.push(right);
                out.extend(std::iter::repeat_n(0., to - 2));
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A tone of `hz`, of `seconds`, on `channels`.
    pub(crate) fn tone(hz: f64, rate: u32, channels: usize, seconds: f64) -> Vec<f32> {
        let frames = (seconds * f64::from(rate)) as usize;
        (0..frames)
            .flat_map(|i| {
                let sample =
                    (std::f64::consts::TAU * hz * i as f64 / f64::from(rate)).sin() as f32 * 0.5;
                std::iter::repeat_n(sample, channels)
            })
            .collect()
    }

    /// The pitch of the first channel, as times it rises through zero in a second.
    pub(crate) fn pitch(samples: &[f32], rate: u32, channels: usize) -> f64 {
        let first: Vec<f32> = samples
            .chunks_exact(channels)
            .map(|frame| frame[0])
            .collect();
        let rising = first
            .windows(2)
            .filter(|pair| pair[0] < 0. && pair[1] >= 0.)
            .count();
        rising as f64 * f64::from(rate) / first.len() as f64
    }

    pub(crate) fn loudness(samples: &[f32]) -> f64 {
        (samples
            .iter()
            .map(|sample| f64::from(*sample).powi(2))
            .sum::<f64>()
            / samples.len() as f64)
            .sqrt()
    }

    #[test]
    fn sound_gets_faster_or_slower_and_keeps_its_pitch_and_loudness() {
        for (rate, channels) in [(48_000, 2), (44_100, 1), (8_000, 1)] {
            let sound = tone(440., rate, channels, 2.);
            for speed in [0.25, 0.5, 0.75, 1.25, 1.5, 1.75, 2., 4.] {
                let mut stretch = Stretch::new(rate, channels);
                stretch.set_speed(speed);
                let mut out = Vec::new();
                // Given as a decoder gives it: a packet at a time.
                for packet in sound.chunks(1024 * channels) {
                    stretch.process(packet, &mut out);
                }
                stretch.finish(&mut out);
                let seconds = out.len() as f64 / channels as f64 / f64::from(rate);
                assert!(
                    (seconds - 2. / speed).abs() < 0.03,
                    "{rate} x{speed}: {seconds} s"
                );
                // Up to where the sound fades out, which is within 50 ms of its end.
                let body = &out[..out.len() - rate as usize / 20 * channels];
                let heard = pitch(body, rate, channels);
                assert!((heard - 440.).abs() < 3., "{rate} x{speed}: {heard} Hz");
                let loud = loudness(body) / loudness(&sound);
                assert!(
                    (0.95..1.05).contains(&loud),
                    "{rate} x{speed}: {loud} as loud"
                );
                // No window is put on the one before it out of step: nothing clicks.
                let steepest = sound
                    .windows(2)
                    .fold(0f32, |max, pair| max.max((pair[1] - pair[0]).abs()));
                let jump = body
                    .chunks_exact(channels)
                    .map(|frame| frame[0])
                    .collect::<Vec<_>>();
                let jump = jump
                    .windows(2)
                    .fold(0f32, |max, pair| max.max((pair[1] - pair[0]).abs()));
                assert!(jump < steepest * 1.5, "{rate} x{speed}: a jump of {jump}");
            }
        }
    }

    #[test]
    fn at_its_own_speed_sound_comes_out_as_it_went_in() {
        let sound = tone(330., 22_050, 2, 0.5);
        let mut stretch = Stretch::new(22_050, 2);
        let mut out = Vec::new();
        for packet in sound.chunks(700) {
            stretch.process(packet, &mut out);
        }
        stretch.finish(&mut out);
        assert!(out.len() >= sound.len());
        let off = out
            .iter()
            .zip(&sound)
            .fold(0f32, |max, (a, b)| max.max((a - b).abs()));
        assert!(off < 1e-5, "off by {off}");
    }

    #[test]
    fn a_change_of_speed_takes_hold_in_the_middle_of_a_sound() {
        let sound = tone(440., 16_000, 1, 2.);
        let mut stretch = Stretch::new(16_000, 1);
        let mut out = Vec::new();
        stretch.process(&sound[..16_000], &mut out);
        stretch.set_speed(2.);
        stretch.process(&sound[16_000..], &mut out);
        stretch.finish(&mut out);
        // A second as it is and a second in half the time.
        let seconds = out.len() as f64 / 16_000.;
        assert!((seconds - 1.5).abs() < 0.05, "{seconds} s");
        assert!((pitch(&out[..out.len() - 800], 16_000, 1) - 440.).abs() < 3.);
    }

    #[test]
    fn sound_is_brought_to_another_rate_of_frames_with_its_pitch_and_loudness() {
        for (from, to) in [
            (44_100, 48_000),
            (48_000, 44_100),
            (8_000, 48_000),
            (96_000, 44_100),
            (22_050, 22_050),
        ] {
            let sound = tone(440., from, 2, 1.);
            let mut resample = Resample::new(from, to, 2);
            let mut out = Vec::new();
            for packet in sound.chunks(2 * 1152) {
                resample.process(packet, &mut out);
            }
            resample.finish(&mut out);
            let frames = out.len() / 2;
            assert!(
                (frames as i64 - i64::from(to)).abs() <= 2,
                "{from} to {to}: {frames} frames"
            );
            assert!((pitch(&out, to, 2) - 440.).abs() < 2., "{from} to {to}");
            let middle = &out[out.len() / 4..out.len() * 3 / 4];
            let loud = loudness(middle) / loudness(&sound);
            assert!(
                (0.98..1.02).contains(&loud),
                "{from} to {to}: {loud} as loud"
            );
        }
    }

    #[test]
    fn a_tone_above_what_the_lower_rate_holds_is_not_folded_into_it() {
        // 15 kHz at 48 kHz has no place at 22.05 kHz: it must be all but gone.
        let sound = tone(15_000., 48_000, 1, 0.5);
        let mut resample = Resample::new(48_000, 22_050, 1);
        let mut out = Vec::new();
        resample.process(&sound, &mut out);
        assert!(
            loudness(&out) < 0.1 * loudness(&sound),
            "{}",
            loudness(&out)
        );
    }

    #[test]
    fn channels_are_made_of_others() {
        let mut out = Vec::new();
        remix(&[0.25, -0.5], 1, 2, &mut out);
        assert_eq!(out, [0.25, 0.25, -0.5, -0.5]);
        out.clear();
        remix(&[0.25, 0.75, -1., 0.], 2, 1, &mut out);
        assert_eq!(out, [0.5, -0.5]);
        out.clear();
        // 5.1: front left and right, centre, low frequencies, the surrounds.
        remix(
            &[1., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0.],
            6,
            2,
            &mut out,
        );
        let part = 1. / (1. + 2. * std::f32::consts::FRAC_1_SQRT_2);
        assert!((out[0] - part).abs() < 1e-6 && out[1] == 0.);
        assert!(
            (out[2] - out[3]).abs() < 1e-6
                && (out[2] - part * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-6
        );
        out.clear();
        remix(&[0.5, 0.5, 0.5, 0.5], 2, 2, &mut out);
        assert_eq!(out.len(), 4);
    }
}
