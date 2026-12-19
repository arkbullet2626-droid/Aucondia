//! Aucondia DSP: parametric EQ (RBJ biquads), presets and the built-in preset set.
//!
//! Everything here is pure Rust with no platform code, so it is unit-tested on any OS.

use serde::{Deserialize, Serialize};
use std::f64::consts::PI;

/// Maximum number of EQ bands in one preset.
pub const MAX_BANDS: usize = 10;

/// The shape of one EQ band.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterKind {
    /// Bell boost/cut around a centre frequency.
    Peak,
    /// Boost/cut everything below the frequency.
    LowShelf,
    /// Boost/cut everything above the frequency.
    HighShelf,
    /// Remove everything above the frequency (gain is ignored).
    LowPass,
    /// Remove everything below the frequency (gain is ignored).
    HighPass,
}

fn default_q() -> f32 {
    0.707
}
fn default_true() -> bool {
    true
}

/// One EQ band.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Band {
    pub kind: FilterKind,
    pub freq_hz: f32,
    #[serde(default)]
    pub gain_db: f32,
    #[serde(default = "default_q")]
    pub q: f32,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Band {
    pub fn new(kind: FilterKind, freq_hz: f32, gain_db: f32, q: f32) -> Self {
        Self {
            kind,
            freq_hz,
            gain_db,
            q,
            enabled: true,
        }
    }
}

/// A named EQ preset: a preamp plus up to [`MAX_BANDS`] bands.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    /// Gain applied before the EQ, in dB. Use a negative value to leave headroom for boosts.
    #[serde(default)]
    pub preamp_db: f32,
    #[serde(default)]
    pub bands: Vec<Band>,
}

impl Preset {
    /// Checks that every value is in a safe range. Returns a readable reason on failure.
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return Err("preset has no name".into());
        }
        if self.bands.len() > MAX_BANDS {
            return Err(format!("{} bands (max {MAX_BANDS})", self.bands.len()));
        }
        if !(-30.0..=12.0).contains(&self.preamp_db) || !self.preamp_db.is_finite() {
            return Err(format!("preamp {} dB is outside -30..12", self.preamp_db));
        }
        for (i, b) in self.bands.iter().enumerate() {
            let n = i + 1;
            if !(10.0..=22_000.0).contains(&b.freq_hz) {
                return Err(format!(
                    "band {n}: frequency {} Hz is outside 10..22000",
                    b.freq_hz
                ));
            }
            if !(-24.0..=24.0).contains(&b.gain_db) || !b.gain_db.is_finite() {
                return Err(format!(
                    "band {n}: gain {} dB is outside -24..24",
                    b.gain_db
                ));
            }
            if !(0.1..=20.0).contains(&b.q) {
                return Err(format!("band {n}: Q {} is outside 0.1..20", b.q));
            }
        }
        Ok(())
    }

    /// Highest boost the curve reaches (dB, including preamp), sampled across the audible range.
    /// Above 0 dB means loud material can clip.
    pub fn peak_gain_db(&self, sample_rate: f32) -> f32 {
        let eq = Equalizer::new(self, sample_rate);
        let mut max = f32::MIN;
        let mut f = 20.0f32;
        while f <= 20_000.0 {
            max = max.max(eq.response_db(f));
            f *= 1.02;
        }
        max
    }
}

/// Normalised biquad coefficients (a0 = 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Coeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Coeffs {
    pub const IDENTITY: Coeffs = Coeffs {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// Designs a band using the RBJ Audio EQ Cookbook formulas.
    pub fn design(band: &Band, sample_rate: f32) -> Coeffs {
        if !band.enabled {
            return Coeffs::IDENTITY;
        }
        let sr = sample_rate as f64;
        // Keep the centre safely below Nyquist so high bands still work at 44.1 kHz.
        let f = (band.freq_hz as f64).clamp(10.0, sr * 0.45);
        let q = (band.q as f64).max(0.1);
        let a = 10f64.powf(band.gain_db as f64 / 40.0);
        let w0 = 2.0 * PI * f / sr;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let sa = 2.0 * a.sqrt() * alpha;

        let (b0, b1, b2, a0, a1, a2) = match band.kind {
            FilterKind::Peak => (
                1.0 + alpha * a,
                -2.0 * cos,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos,
                1.0 - alpha / a,
            ),
            FilterKind::LowShelf => (
                a * ((a + 1.0) - (a - 1.0) * cos + sa),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - sa),
                (a + 1.0) + (a - 1.0) * cos + sa,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - sa,
            ),
            FilterKind::HighShelf => (
                a * ((a + 1.0) + (a - 1.0) * cos + sa),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - sa),
                (a + 1.0) - (a - 1.0) * cos + sa,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - sa,
            ),
            FilterKind::LowPass => (
                (1.0 - cos) / 2.0,
                1.0 - cos,
                (1.0 - cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            FilterKind::HighPass => (
                (1.0 + cos) / 2.0,
                -(1.0 + cos),
                (1.0 + cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
        };
        Coeffs {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    /// Magnitude response of this filter at `freq_hz`, in dB.
    pub fn magnitude_db(&self, freq_hz: f32, sample_rate: f32) -> f32 {
        let w = 2.0 * PI * freq_hz as f64 / sample_rate as f64;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        // H(z) evaluated at z = e^{jw}: z^-1 = cos w - j sin w
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        let mag2 = (nr * nr + ni * ni) / (dr * dr + di * di);
        (10.0 * mag2.log10()) as f32
    }
}

/// A stereo parametric equaliser. Processing never allocates, so it is safe on the audio thread.
#[derive(Clone, Debug)]
pub struct Equalizer {
    name: String,
    sample_rate: f32,
    preamp: f64,
    coeffs: [Coeffs; MAX_BANDS],
    /// Transposed direct form II state: [band][channel][z1, z2]
    state: [[[f64; 2]; 2]; MAX_BANDS],
    active: usize,
}

impl Equalizer {
    pub fn new(preset: &Preset, sample_rate: f32) -> Self {
        let mut coeffs = [Coeffs::IDENTITY; MAX_BANDS];
        let mut active = 0;
        for band in preset.bands.iter().filter(|b| b.enabled).take(MAX_BANDS) {
            coeffs[active] = Coeffs::design(band, sample_rate);
            active += 1;
        }
        Self {
            name: preset.name.clone(),
            sample_rate,
            preamp: 10f64.powf(preset.preamp_db as f64 / 20.0),
            coeffs,
            state: [[[0.0; 2]; 2]; MAX_BANDS],
            active,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Total response (preamp + all bands) at `freq_hz`, in dB.
    pub fn response_db(&self, freq_hz: f32) -> f32 {
        let pre = (20.0 * self.preamp.log10()) as f32;
        pre + self.coeffs[..self.active]
            .iter()
            .map(|c| c.magnitude_db(freq_hz, self.sample_rate))
            .sum::<f32>()
    }

    /// Processes interleaved stereo samples (L, R, L, R...) in place.
    /// Output is clamped to [-1, 1]; returns how many samples had to be clamped (clipping).
    pub fn process_stereo(&mut self, buf: &mut [f32]) -> u32 {
        let mut clipped = 0u32;
        for frame in buf.as_chunks_mut::<2>().0 {
            for (ch, sample) in frame.iter_mut().enumerate() {
                let mut x = *sample as f64 * self.preamp;
                for i in 0..self.active {
                    let c = &self.coeffs[i];
                    let s = &mut self.state[i][ch];
                    let y = c.b0 * x + s[0];
                    s[0] = c.b1 * x - c.a1 * y + s[1];
                    s[1] = c.b2 * x - c.a2 * y;
                    x = y;
                }
                // Flush denormals / guard against a bad state ever producing NaN.
                if !x.is_finite() {
                    x = 0.0;
                    self.reset();
                }
                if x > 1.0 {
                    x = 1.0;
                    clipped += 1;
                } else if x < -1.0 {
                    x = -1.0;
                    clipped += 1;
                }
                *sample = x as f32;
            }
        }
        clipped
    }

    /// Clears filter memory (e.g. after a stream restart).
    pub fn reset(&mut self) {
        self.state = [[[0.0; 2]; 2]; MAX_BANDS];
    }
}

/// The presets written to the presets folder on first run.
pub fn builtin_presets() -> Vec<Preset> {
    use FilterKind::*;
    vec![
        Preset {
            name: "Flat".into(),
            preamp_db: 0.0,
            bands: vec![],
        },
        Preset {
            name: "Bass Boost".into(),
            preamp_db: -7.0,
            bands: vec![
                Band::new(LowShelf, 105.0, 6.0, 0.7),
                Band::new(Peak, 60.0, 2.0, 1.0),
            ],
        },
        Preset {
            name: "FPS Footsteps".into(),
            preamp_db: -5.0,
            bands: vec![
                Band::new(HighPass, 30.0, 0.0, 0.707),
                Band::new(LowShelf, 150.0, -4.0, 0.7),
                Band::new(Peak, 2000.0, 3.0, 1.0),
                Band::new(Peak, 4000.0, 4.0, 1.2),
                Band::new(Peak, 6500.0, 2.0, 1.5),
            ],
        },
        Preset {
            name: "Vocal Clarity".into(),
            preamp_db: -4.0,
            bands: vec![
                Band::new(Peak, 250.0, -2.0, 1.0),
                Band::new(Peak, 1500.0, 2.0, 1.0),
                Band::new(Peak, 3000.0, 3.0, 1.0),
                Band::new(HighShelf, 8000.0, 1.0, 0.7),
            ],
        },
        Preset {
            name: "Treble Cut".into(),
            preamp_db: 0.0,
            bands: vec![
                Band::new(HighShelf, 6000.0, -4.0, 0.7),
                Band::new(Peak, 3500.0, -2.0, 1.5),
            ],
        },
        Preset {
            name: "Telephone (test)".into(),
            preamp_db: 0.0,
            bands: vec![
                Band::new(HighPass, 500.0, 0.0, 0.707),
                Band::new(HighPass, 500.0, 0.0, 0.707),
                Band::new(LowPass, 3000.0, 0.0, 0.707),
                Band::new(LowPass, 3000.0, 0.0, 0.707),
            ],
        },
    ]
}

/// Parses a preset from JSON and validates it.
pub fn preset_from_json(json: &str) -> Result<Preset, String> {
    let p: Preset = serde_json::from_str(json).map_err(|e| e.to_string())?;
    p.validate()?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f32 = 48_000.0;

    fn sine_gain_db(eq: &mut Equalizer, freq: f32, amp: f32) -> f32 {
        let n = (SR as usize) / 2; // 0.5 s
        let mut buf: Vec<f32> = (0..n)
            .flat_map(|i| {
                let v = amp * (2.0 * std::f32::consts::PI * freq * i as f32 / SR).sin();
                [v, v]
            })
            .collect();
        eq.process_stereo(&mut buf);
        // measure the second half (after the filter settles)
        let tail = &buf[buf.len() / 2..];
        let rms_out = (tail.iter().map(|x| x * x).sum::<f32>() / tail.len() as f32).sqrt();
        let rms_in = amp / 2f32.sqrt();
        20.0 * (rms_out / rms_in).log10()
    }

    #[test]
    fn flat_is_transparent() {
        let mut eq = Equalizer::new(&builtin_presets()[0], SR);
        let mut buf = vec![0.25, -0.5, 0.75, -0.1];
        let orig = buf.clone();
        eq.process_stereo(&mut buf);
        assert_eq!(buf, orig);
    }

    #[test]
    fn peak_hits_target_gain_at_centre() {
        let p = Preset {
            name: "t".into(),
            preamp_db: 0.0,
            bands: vec![Band::new(FilterKind::Peak, 1000.0, 6.0, 1.0)],
        };
        let mut eq = Equalizer::new(&p, SR);
        let g = sine_gain_db(&mut eq, 1000.0, 0.2);
        assert!((g - 6.0).abs() < 0.3, "gain at centre was {g}");
        assert!((eq.response_db(1000.0) - 6.0).abs() < 0.05);
        assert!(eq.response_db(50.0).abs() < 0.5);
    }

    #[test]
    fn shelves_and_passes_behave() {
        use FilterKind::*;
        let ls = Coeffs::design(&Band::new(LowShelf, 100.0, 6.0, 0.7), SR);
        assert!((ls.magnitude_db(20.0, SR) - 6.0).abs() < 0.5);
        assert!(ls.magnitude_db(5000.0, SR).abs() < 0.2);
        let hs = Coeffs::design(&Band::new(HighShelf, 6000.0, -4.0, 0.7), SR);
        assert!((hs.magnitude_db(18_000.0, SR) + 4.0).abs() < 0.5);
        let hp = Coeffs::design(&Band::new(HighPass, 500.0, 0.0, 0.707), SR);
        assert!(hp.magnitude_db(50.0, SR) < -30.0);
        assert!(hp.magnitude_db(5000.0, SR).abs() < 0.3);
        let lp = Coeffs::design(&Band::new(LowPass, 3000.0, 0.0, 0.707), SR);
        assert!(lp.magnitude_db(15_000.0, SR) < -20.0);
    }

    #[test]
    fn preamp_is_applied() {
        let p = Preset {
            name: "t".into(),
            preamp_db: -6.0,
            bands: vec![],
        };
        let mut eq = Equalizer::new(&p, SR);
        let g = sine_gain_db(&mut eq, 440.0, 0.5);
        assert!((g + 6.0).abs() < 0.1, "{g}");
    }

    #[test]
    fn clipping_is_clamped_and_counted() {
        let p = Preset {
            name: "t".into(),
            preamp_db: 12.0,
            bands: vec![],
        };
        let mut eq = Equalizer::new(&p, SR);
        let mut buf = vec![0.9, -0.9];
        let clipped = eq.process_stereo(&mut buf);
        assert_eq!(clipped, 2);
        assert_eq!(buf, vec![1.0, -1.0]);
    }

    #[test]
    fn all_builtins_are_valid_and_stable() {
        for sr in [44_100.0, 48_000.0, 96_000.0] {
            for p in builtin_presets() {
                p.validate().unwrap();
                let mut eq = Equalizer::new(&p, sr);
                // white-ish noise for 1 s must stay finite and bounded
                let mut seed = 12345u32;
                let mut buf: Vec<f32> = (0..sr as usize * 2)
                    .map(|_| {
                        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        (seed as f32 / u32::MAX as f32 - 0.5) * 0.5
                    })
                    .collect();
                eq.process_stereo(&mut buf);
                assert!(
                    buf.iter().all(|x| x.is_finite() && x.abs() <= 1.0),
                    "{} @ {sr}",
                    p.name
                );
            }
        }
    }

    #[test]
    fn builtin_presets_leave_headroom() {
        for p in builtin_presets() {
            let peak = p.peak_gain_db(SR);
            assert!(peak <= 0.5, "{} peaks at {peak:.1} dB", p.name);
        }
    }

    #[test]
    fn json_round_trip_and_validation() {
        let p = &builtin_presets()[2];
        let json = serde_json::to_string_pretty(p).unwrap();
        assert_eq!(&preset_from_json(&json).unwrap(), p);
        let bad = r#"{"name":"x","bands":[{"kind":"peak","freq_hz":5,"gain_db":3}]}"#;
        assert!(preset_from_json(bad).is_err());
        let minimal = r#"{"name":"x","bands":[{"kind":"peak","freq_hz":1000,"gain_db":3}]}"#;
        let m = preset_from_json(minimal).unwrap();
        assert!(m.bands[0].enabled && (m.bands[0].q - 0.707).abs() < 1e-6);
    }
}
