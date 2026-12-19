//! Audio pipeline: input device -> lock-free ring buffer -> EQ -> output device.
//!
//! The EQ runs inside the output callback. Preset changes are handed to the audio thread through
//! a lock-free queue, and the replaced EQ is sent back so it is freed on the main thread
//! (the audio thread never allocates or frees in normal operation).

use anyhow::{bail, Context, Result};
use aucondia_dsp::{Equalizer, Preset};
use cpal::traits::{DeviceTrait, StreamTrait};
use cpal::{
    Device, ErrorKind, FromSample, InputCallbackInfo, OutputCallbackInfo, SampleFormat,
    SizedSample, Stream, StreamConfig, SupportedStreamConfig,
};
use ringbuf::traits::{Consumer, Observer, Producer, Split};
use ringbuf::{HeapCons, HeapProd, HeapRb};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::Arc;

/// Largest buffer target the auto-adjuster will grow to.
const MAX_TARGET_MS: f32 = 60.0;
/// How much the target grows after an underrun.
const TARGET_STEP_MS: f32 = 2.0;

/// Live numbers shared between the audio callbacks and the main thread.
#[derive(Default)]
pub struct Stats {
    pub bypass: AtomicBool,
    pub input_delay_us: AtomicU32,
    pub output_delay_us: AtomicU32,
    pub ring_frames: AtomicU32,
    pub target_frames: AtomicU32,
    pub underruns: AtomicU32,
    pub drift_drops: AtomicU32,
    pub clipped: AtomicU32,
    pub input_cb_frames: AtomicU32,
    pub output_cb_frames: AtomicU32,
    pub stream_errors: AtomicU32,
    pub device_lost: AtomicBool,
}

pub struct Engine {
    _input: Stream,
    _output: Stream,
    pub stats: Arc<Stats>,
    eq_tx: HeapProd<Box<Equalizer>>,
    old_rx: HeapCons<Box<Equalizer>>,
    pub sample_rate: u32,
    pub in_channels: u16,
    pub out_channels: u16,
    last_underruns: u32,
}

/// Picks one sample rate both devices can run at (shared-mode WASAPI usually needs the device's
/// own "Default Format" rate, so mismatches are reported with a fix).
fn pick_configs(
    input: &Device,
    output: &Device,
) -> Result<(SupportedStreamConfig, SupportedStreamConfig)> {
    let in_cfg = input
        .default_input_config()
        .context("could not read the input device's format")?;
    let out_cfg = output
        .default_output_config()
        .context("could not read the output device's format")?;
    if in_cfg.sample_rate() == out_cfg.sample_rate() {
        return Ok((in_cfg, out_cfg));
    }
    // Try running the output at the input's rate, then the input at the output's rate.
    if let Ok(ranges) = output.supported_output_configs() {
        for r in ranges {
            if r.sample_format() == out_cfg.sample_format() && r.channels() == out_cfg.channels() {
                if let Some(c) = r.try_with_sample_rate(in_cfg.sample_rate()) {
                    return Ok((in_cfg, c));
                }
            }
        }
    }
    if let Ok(ranges) = input.supported_input_configs() {
        for r in ranges {
            if r.sample_format() == in_cfg.sample_format() && r.channels() == in_cfg.channels() {
                if let Some(c) = r.try_with_sample_rate(out_cfg.sample_rate()) {
                    return Ok((c, out_cfg));
                }
            }
        }
    }
    bail!(
        "the two devices run at different sample rates (input {} Hz, output {} Hz).\n\
         Fix: Windows Sound settings > More sound settings > open each device > Properties > \
         Advanced > set both to the same rate (48000 Hz recommended), then run again.",
        in_cfg.sample_rate(),
        out_cfg.sample_rate()
    )
}

impl Engine {
    pub fn start(
        input: &Device,
        output: &Device,
        preset: &Preset,
        buffer_ms: f32,
    ) -> Result<Engine> {
        let (in_sup, out_sup) = pick_configs(input, output)?;
        let sample_rate = in_sup.sample_rate();
        let in_fmt = in_sup.sample_format();
        let out_fmt = out_sup.sample_format();
        let in_cfg: StreamConfig = in_sup.config();
        let out_cfg: StreamConfig = out_sup.config();

        let stats = Arc::new(Stats::default());
        let target = ms_to_frames(buffer_ms, sample_rate);
        stats.target_frames.store(target, Relaxed);

        // One second of stereo audio is far more than we ever hold; the drift guard keeps it small.
        let (prod, cons) = HeapRb::<f32>::new(sample_rate as usize * 2).split();
        let (eq_tx, eq_rx) = HeapRb::<Box<Equalizer>>::new(4).split();
        let (old_tx, old_rx) = HeapRb::<Box<Equalizer>>::new(8).split();
        let eq = Box::new(Equalizer::new(preset, sample_rate as f32));

        let in_ch = in_cfg.channels as usize;
        let out_ch = out_cfg.channels as usize;

        let input_stream = match in_fmt {
            SampleFormat::F32 => build_input::<f32>(input, &in_cfg, in_ch, prod, stats.clone()),
            SampleFormat::I16 => build_input::<i16>(input, &in_cfg, in_ch, prod, stats.clone()),
            SampleFormat::I32 => build_input::<i32>(input, &in_cfg, in_ch, prod, stats.clone()),
            SampleFormat::U16 => build_input::<u16>(input, &in_cfg, in_ch, prod, stats.clone()),
            other => bail!("input sample format {other} is not supported yet"),
        }
        .context("could not open the input device")?;

        let state = OutputState {
            cons,
            eq,
            eq_rx,
            old_tx,
            scratch: vec![0.0; sample_rate as usize],
            refilling: true,
        };
        let output_stream = match out_fmt {
            SampleFormat::F32 => {
                build_output::<f32>(output, &out_cfg, out_ch, state, stats.clone())
            }
            SampleFormat::I16 => {
                build_output::<i16>(output, &out_cfg, out_ch, state, stats.clone())
            }
            SampleFormat::I32 => {
                build_output::<i32>(output, &out_cfg, out_ch, state, stats.clone())
            }
            SampleFormat::U16 => {
                build_output::<u16>(output, &out_cfg, out_ch, state, stats.clone())
            }
            other => bail!("output sample format {other} is not supported yet"),
        }
        .context("could not open the output device")?;

        input_stream
            .play()
            .context("could not start the input stream")?;
        output_stream
            .play()
            .context("could not start the output stream")?;

        Ok(Engine {
            _input: input_stream,
            _output: output_stream,
            stats,
            eq_tx,
            old_rx,
            sample_rate,
            in_channels: in_cfg.channels,
            out_channels: out_cfg.channels,
            last_underruns: 0,
        })
    }

    /// Swaps in a new preset without stopping audio. Returns false if the audio thread is busy.
    pub fn set_preset(&mut self, preset: &Preset) -> bool {
        self.collect_garbage();
        self.eq_tx
            .try_push(Box::new(Equalizer::new(preset, self.sample_rate as f32)))
            .is_ok()
    }

    /// Frees EQs the audio thread has finished with.
    fn collect_garbage(&mut self) {
        while self.old_rx.try_pop().is_some() {}
    }

    /// Call about once a second: grows the buffer after underruns (crackles) so playback settles.
    /// Returns Some(new_ms) when the buffer was grown.
    pub fn tick(&mut self) -> Option<f32> {
        self.collect_garbage();
        let u = self.stats.underruns.load(Relaxed);
        let grew = if u > self.last_underruns {
            let cur = self.stats.target_frames.load(Relaxed);
            let max = ms_to_frames(MAX_TARGET_MS, self.sample_rate);
            let next = (cur + ms_to_frames(TARGET_STEP_MS, self.sample_rate)).min(max);
            if next > cur {
                self.stats.target_frames.store(next, Relaxed);
                Some(frames_to_ms(next, self.sample_rate))
            } else {
                None
            }
        } else {
            None
        };
        self.last_underruns = u;
        grew
    }

    pub fn buffer_ms(&self) -> f32 {
        frames_to_ms(self.stats.target_frames.load(Relaxed), self.sample_rate)
    }

    /// Estimated time from audio entering the input device to leaving the output device.
    pub fn latency_ms(&self) -> f32 {
        let s = &self.stats;
        s.input_delay_us.load(Relaxed) as f32 / 1000.0
            + frames_to_ms(s.ring_frames.load(Relaxed), self.sample_rate)
            + s.output_delay_us.load(Relaxed) as f32 / 1000.0
    }

    pub fn callback_ms(&self) -> (f32, f32) {
        (
            frames_to_ms(self.stats.input_cb_frames.load(Relaxed), self.sample_rate),
            frames_to_ms(self.stats.output_cb_frames.load(Relaxed), self.sample_rate),
        )
    }
}

fn ms_to_frames(ms: f32, sr: u32) -> u32 {
    (ms / 1000.0 * sr as f32).round() as u32
}
fn frames_to_ms(frames: u32, sr: u32) -> f32 {
    frames as f32 * 1000.0 / sr as f32
}

fn error_handler(stats: Arc<Stats>) -> impl FnMut(cpal::Error) + Send + 'static {
    move |err: cpal::Error| {
        stats.stream_errors.fetch_add(1, Relaxed);
        if matches!(
            err.kind(),
            ErrorKind::DeviceNotAvailable | ErrorKind::DeviceChanged
        ) {
            stats.device_lost.store(true, Relaxed);
        }
    }
}

fn build_input<T>(
    device: &Device,
    cfg: &StreamConfig,
    channels: usize,
    mut prod: HeapProd<f32>,
    stats: Arc<Stats>,
) -> Result<Stream>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let mut scratch: Vec<f32> = Vec::with_capacity(cfg.sample_rate as usize * 2);
    let cb_stats = stats.clone();
    let stream = device.build_input_stream(
        *cfg,
        move |data: &[T], info: &InputCallbackInfo| {
            let ts = info.timestamp();
            let delay = ts.callback.duration_since(ts.capture);
            cb_stats
                .input_delay_us
                .store(delay.as_micros().min(u32::MAX as u128) as u32, Relaxed);
            cb_stats
                .input_cb_frames
                .store((data.len() / channels) as u32, Relaxed);

            scratch.clear();
            for frame in data.chunks_exact(channels) {
                let l: f32 = frame[0].to_sample();
                let r: f32 = if channels > 1 {
                    frame[1].to_sample()
                } else {
                    l
                };
                scratch.push(l);
                scratch.push(r);
            }
            // If the output side stalled and the ring is full, the newest audio is dropped.
            prod.push_slice(&scratch);
        },
        error_handler(stats),
        None,
    )?;
    Ok(stream)
}

struct OutputState {
    cons: HeapCons<f32>,
    eq: Box<Equalizer>,
    eq_rx: HeapCons<Box<Equalizer>>,
    old_tx: HeapProd<Box<Equalizer>>,
    scratch: Vec<f32>,
    refilling: bool,
}

fn build_output<T>(
    device: &Device,
    cfg: &StreamConfig,
    channels: usize,
    mut st: OutputState,
    stats: Arc<Stats>,
) -> Result<Stream>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let cb_stats = stats.clone();
    let stream = device.build_output_stream(
        *cfg,
        move |data: &mut [T], info: &OutputCallbackInfo| {
            let s = &cb_stats;

            // Pick up a new preset if one is waiting; hand the old one back for freeing.
            if let Some(new_eq) = st.eq_rx.try_pop() {
                let old = std::mem::replace(&mut st.eq, new_eq);
                let _ = st.old_tx.try_push(old);
            }

            let ts = info.timestamp();
            let delay = ts.playback.duration_since(ts.callback);
            s.output_delay_us
                .store(delay.as_micros().min(u32::MAX as u128) as u32, Relaxed);

            let frames = data.len() / channels;
            s.output_cb_frames.store(frames as u32, Relaxed);
            let target = s.target_frames.load(Relaxed) as usize;
            let mut avail = st.cons.occupied_len() / 2;

            // Clock drift guard: the two devices never run at exactly the same speed. If audio
            // piles up, drop the excess so latency can't creep up over a long session.
            let ceiling = target * 2 + frames;
            if avail > ceiling {
                let excess = avail - (target + frames);
                st.cons.skip(excess * 2);
                avail -= excess;
                s.drift_drops.fetch_add(1, Relaxed);
            }
            s.ring_frames.store(avail as u32, Relaxed);

            // After start or an underrun, wait for the buffer to refill instead of crackling.
            if st.refilling {
                if avail >= target + frames {
                    st.refilling = false;
                } else {
                    data.fill(T::EQUILIBRIUM);
                    return;
                }
            }

            if st.scratch.len() < frames * 2 {
                st.scratch.resize(frames * 2, 0.0); // only if the device asks for a huge buffer
            }
            let buf = &mut st.scratch[..frames * 2];
            let got = st.cons.pop_slice(buf);
            if got < buf.len() {
                buf[got..].fill(0.0);
                s.underruns.fetch_add(1, Relaxed);
                st.refilling = true;
            }

            if !s.bypass.load(Relaxed) {
                let clipped = st.eq.process_stereo(buf);
                if clipped > 0 {
                    s.clipped.fetch_add(clipped, Relaxed);
                }
            }

            for (frame, lr) in data.chunks_exact_mut(channels).zip(buf.as_chunks::<2>().0) {
                if channels == 1 {
                    frame[0] = T::from_sample((lr[0] + lr[1]) * 0.5);
                } else {
                    frame[0] = T::from_sample(lr[0]);
                    frame[1] = T::from_sample(lr[1]);
                    for extra in &mut frame[2..] {
                        *extra = T::EQUILIBRIUM;
                    }
                }
            }
        },
        error_handler(stats),
        None,
    )?;
    Ok(stream)
}
