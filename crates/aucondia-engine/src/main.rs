//! Aucondia engine, milestone 1: a command-line proof that routes audio from a virtual cable
//! through the parametric EQ to your headphones and reports the latency.
//!
//! Double-click the exe for guided setup, or run from a terminal:
//!   aucondia-engine list
//!   aucondia-engine run --input "CABLE Output" --output "Headphones" --preset "Bass Boost"

mod audio;
mod presets;

use anyhow::{anyhow, bail, Result};
use aucondia_dsp::Preset;
use cpal::traits::{DeviceTrait, HostTrait};
use cpal::Device;
use std::io::{BufRead, Write};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc;
use std::time::{Duration, Instant};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DISCORD: &str = "https://discord.gg/u6D34HzhQx";
const DEFAULT_BUFFER_MS: f32 = 10.0;

struct Args {
    command: Option<String>,
    input: Option<String>,
    output: Option<String>,
    preset: Option<String>,
    buffer_ms: f32,
}

fn parse_args() -> Result<Args> {
    let mut args = Args {
        command: None,
        input: None,
        output: None,
        preset: None,
        buffer_ms: DEFAULT_BUFFER_MS,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = |name: &str| it.next().ok_or_else(|| anyhow!("{name} needs a value"));
        match a.as_str() {
            "--input" | "-i" => args.input = Some(value("--input")?),
            "--output" | "-o" => args.output = Some(value("--output")?),
            "--preset" | "-p" => args.preset = Some(value("--preset")?),
            "--buffer-ms" | "-b" => {
                let v: f32 = value("--buffer-ms")?
                    .parse()
                    .map_err(|_| anyhow!("--buffer-ms must be a number"))?;
                if !(2.0..=60.0).contains(&v) {
                    bail!("--buffer-ms must be between 2 and 60");
                }
                args.buffer_ms = v;
            }
            "--help" | "-h" | "help" => args.command = Some("help".into()),
            "--version" | "-V" => args.command = Some("version".into()),
            "list" | "run" | "presets" if args.command.is_none() => args.command = Some(a),
            other => bail!("unknown argument \"{other}\" (try --help)"),
        }
    }
    Ok(args)
}

fn print_help() {
    println!(
        "Aucondia engine {VERSION} (milestone 1: EQ proof)\n\n\
         USAGE\n  aucondia-engine                  guided setup (same as double-clicking)\n  \
         aucondia-engine list             list audio devices\n  \
         aucondia-engine presets          list presets and where they are stored\n  \
         aucondia-engine run [options]    start routing audio through the EQ\n\n\
         OPTIONS for run\n  -i, --input NAME       capture device (part of the name is enough), e.g. \"CABLE Output\"\n  \
         -o, --output NAME      playback device, e.g. \"Headphones\" (default: Windows default)\n  \
         -p, --preset NAME      starting preset (default: Flat)\n  \
         -b, --buffer-ms N      starting buffer, 2-60 ms (default {DEFAULT_BUFFER_MS}); grows automatically on crackles\n"
    );
}

fn device_name(d: &Device) -> String {
    d.description()
        .map(|x| x.name().to_string())
        .unwrap_or_else(|_| "Unknown device".into())
}

fn is_cable_input(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("cable input") || (n.contains("vb-audio") && n.contains("input"))
}

fn find_device(list: &[Device], query: &str, kind: &str) -> Result<Device> {
    let q = query.to_lowercase();
    let matches: Vec<&Device> = list
        .iter()
        .filter(|d| device_name(d).to_lowercase().contains(&q))
        .collect();
    match matches.len() {
        0 => {
            bail!("no {kind} device matches \"{query}\" (run `aucondia-engine list` to see names)")
        }
        1 => Ok(matches[0].clone()),
        _ => {
            // Prefer an exact match when the query is ambiguous.
            if let Some(d) = matches
                .iter()
                .find(|d| device_name(d).eq_ignore_ascii_case(query))
            {
                return Ok((*d).clone());
            }
            let names: Vec<String> = matches
                .iter()
                .map(|d| format!("  - {}", device_name(d)))
                .collect();
            bail!(
                "\"{query}\" matches several {kind} devices, be more specific:\n{}",
                names.join("\n")
            )
        }
    }
}

fn list_devices() -> Result<()> {
    let host = cpal::default_host();
    let def_in = host.default_input_device().map(|d| device_name(&d));
    let def_out = host.default_output_device().map(|d| device_name(&d));
    println!("Input (capture) devices:");
    for d in host.input_devices()? {
        let n = device_name(&d);
        let rate = d
            .default_input_config()
            .map(|c| format!("{} Hz, {} ch", c.sample_rate(), c.channels()))
            .unwrap_or_default();
        println!(
            "  {}{n}  [{rate}]",
            if Some(&n) == def_in.as_ref() {
                "* "
            } else {
                "  "
            }
        );
    }
    println!("\nOutput (playback) devices:");
    for d in host.output_devices()? {
        let n = device_name(&d);
        let rate = d
            .default_output_config()
            .map(|c| format!("{} Hz, {} ch", c.sample_rate(), c.channels()))
            .unwrap_or_default();
        println!(
            "  {}{n}  [{rate}]",
            if Some(&n) == def_out.as_ref() {
                "* "
            } else {
                "  "
            }
        );
    }
    println!("\n* = Windows default");
    Ok(())
}

fn list_presets(list: &[Preset], current: Option<usize>) {
    for (i, p) in list.iter().enumerate() {
        let mark = if Some(i) == current { ">" } else { " " };
        println!(
            "  {mark} {}. {}  ({} bands, preamp {:+.1} dB)",
            i + 1,
            p.name,
            p.bands.len(),
            p.preamp_db
        );
    }
}

fn load_presets() -> Result<Vec<Preset>> {
    let (list, warnings) = presets::load_all()?;
    for w in warnings {
        println!("  ! preset {w}");
    }
    Ok(list)
}

fn prompt(question: &str) -> Result<String> {
    print!("{question}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    if std::io::stdin().lock().read_line(&mut line)? == 0 {
        bail!("input closed");
    }
    Ok(line.trim().to_string())
}

/// Numbered picker. `default` is shown and chosen when the user just presses Enter.
fn pick(title: &str, devices: &[Device], default: Option<usize>) -> Result<Device> {
    println!("\n{title}");
    for (i, d) in devices.iter().enumerate() {
        let mark = if Some(i) == default {
            "  (default)"
        } else {
            ""
        };
        println!("  {}. {}{mark}", i + 1, device_name(d));
    }
    loop {
        let hint = default
            .map(|d| format!(" [Enter = {}]", d + 1))
            .unwrap_or_default();
        let ans = prompt(&format!("Number{hint}: "))?;
        if ans.is_empty() {
            if let Some(d) = default {
                return Ok(devices[d].clone());
            }
        } else if let Ok(n) = ans.parse::<usize>() {
            if (1..=devices.len()).contains(&n) {
                return Ok(devices[n - 1].clone());
            }
        }
        println!("  Please type a number from the list.");
    }
}

fn guided_devices() -> Result<(Device, Device)> {
    let host = cpal::default_host();
    let inputs: Vec<Device> = host.input_devices()?.collect();
    let outputs: Vec<Device> = host
        .output_devices()?
        .filter(|d| !is_cable_input(&device_name(d)))
        .collect();
    if inputs.is_empty() || outputs.is_empty() {
        bail!("no audio devices found");
    }
    let cable = inputs
        .iter()
        .position(|d| device_name(d).to_lowercase().contains("cable output"));
    if cable.is_none() {
        println!(
            "\nNo virtual cable found. Install VB-Audio Virtual Cable (free) from https://vb-audio.com/Cable/ ,\n\
             restart your PC, then run this again. (You can still test with a microphone as the input.)"
        );
    }
    let def_out_name = host.default_output_device().map(|d| device_name(&d));
    let def_out = outputs
        .iter()
        .position(|d| Some(device_name(d)) == def_out_name);
    let input = pick(
        "Where should Aucondia LISTEN? (pick CABLE Output)",
        &inputs,
        cable,
    )?;
    let output = pick(
        "Where should Aucondia PLAY? (pick your headphones/speakers)",
        &outputs,
        def_out,
    )?;
    Ok((input, output))
}

fn run(args: &Args, guided: bool) -> Result<()> {
    let host = cpal::default_host();
    let (input, output) = if guided {
        guided_devices()?
    } else {
        let inputs: Vec<Device> = host.input_devices()?.collect();
        let outputs: Vec<Device> = host.output_devices()?.collect();
        let input = match &args.input {
            Some(q) => find_device(&inputs, q, "input")?,
            None => inputs
                .iter()
                .find(|d| device_name(d).to_lowercase().contains("cable output"))
                .cloned()
                .ok_or_else(|| anyhow!("no virtual cable found; pass --input NAME"))?,
        };
        let output = match &args.output {
            Some(q) => find_device(&outputs, q, "output")?,
            None => host
                .default_output_device()
                .ok_or_else(|| anyhow!("no default output device"))?,
        };
        (input, output)
    };

    let in_name = device_name(&input);
    let out_name = device_name(&output);
    if is_cable_input(&out_name) {
        bail!(
            "the output is the virtual cable itself (\"{out_name}\"). That would loop audio back into Aucondia.\n\
             Pick your real headphones/speakers with --output."
        );
    }

    let mut list = load_presets()?;
    let mut current = match &args.preset {
        Some(q) => list
            .iter()
            .position(|p| p.name.eq_ignore_ascii_case(q))
            .or_else(|| {
                list.iter()
                    .position(|p| p.name.to_lowercase().contains(&q.to_lowercase()))
            })
            .ok_or_else(|| anyhow!("no preset named \"{q}\" (run `aucondia-engine presets`)"))?,
        None => 0,
    };

    let mut engine = audio::Engine::start(&input, &output, &list[current], args.buffer_ms)?;
    let (ic, oc) = (engine.in_channels, engine.out_channels);
    println!(
        "\n  Listening: {in_name}  ({} Hz, {ic} ch)",
        engine.sample_rate
    );
    println!("  Playing:   {out_name}  ({oc} ch)");
    println!("  Preset:    {}", list[current].name);

    if let Some(def) = host.default_output_device() {
        let dn = device_name(&def);
        if in_name.to_lowercase().contains("cable") && !is_cable_input(&dn) {
            println!(
                "\n  Heads up: Windows is still playing to \"{dn}\", so nothing is going into the cable yet.\n  \
                 Set \"CABLE Input\" as your default playback device (Sound settings) to hear audio through Aucondia."
            );
        }
    }
    print_commands();

    // Read commands on a separate thread so the status keeps updating.
    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            match line {
                Ok(l) => {
                    if tx.send(l).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let mut last_status = Instant::now();
    let mut last_clipped = 0u32;
    let mut last_drops = 0u32;
    let started = Instant::now();
    let mut warmed_up = false;
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(line) => {
                let cmd = line.trim().to_lowercase();
                match cmd.as_str() {
                    "" => {}
                    "q" | "quit" | "exit" => break,
                    "b" => {
                        let now = !engine.stats.bypass.load(Relaxed);
                        engine.stats.bypass.store(now, Relaxed);
                        println!(
                            "  EQ {}",
                            if now {
                                "OFF (bypassed, you hear the original)"
                            } else {
                                "ON"
                            }
                        );
                    }
                    "p" => list_presets(&list, Some(current)),
                    "s" => print_status(&engine, &list[current]),
                    "h" | "help" | "?" => print_commands(),
                    "o" => open_presets_folder(),
                    "r" => {
                        let name = list[current].name.clone();
                        match load_presets() {
                            Ok(new) => {
                                list = new;
                                current = list.iter().position(|p| p.name == name).unwrap_or(0);
                                engine.set_preset(&list[current]);
                                println!(
                                    "  Reloaded {} presets. Active: {}",
                                    list.len(),
                                    list[current].name
                                );
                            }
                            Err(e) => println!("  ! could not reload presets: {e}"),
                        }
                    }
                    other => match other.parse::<usize>() {
                        Ok(n) if (1..=list.len()).contains(&n) => {
                            if engine.set_preset(&list[n - 1]) {
                                current = n - 1;
                                let peak = list[current].peak_gain_db(engine.sample_rate as f32);
                                println!("  Preset: {}", list[current].name);
                                if peak > 0.5 {
                                    println!("  ! this preset boosts up to {peak:+.1} dB; loud audio may clip. Lower its preamp_db.");
                                }
                            } else {
                                println!("  ! busy, try again");
                            }
                        }
                        _ => println!("  Unknown command \"{other}\". Type h for help."),
                    },
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                // stdin closed (e.g. piped run): keep playing until the device goes away.
                std::thread::sleep(Duration::from_millis(500));
            }
        }

        if engine.stats.device_lost.load(Relaxed) {
            bail!("an audio device was disconnected or changed. Run Aucondia again to reconnect.");
        }
        // Ignore start-up hiccups for the first 2 s, then let the buffer adapt.
        if !warmed_up && started.elapsed() > Duration::from_secs(2) {
            warmed_up = true;
            engine.tick();
        } else if warmed_up {
            if let Some(ms) = engine.tick() {
                println!("  (crackle detected, buffer raised to {ms:.0} ms)");
            }
        }
        if last_status.elapsed() >= Duration::from_secs(5) {
            last_status = Instant::now();
            print_status(&engine, &list[current]);
            let c = engine.stats.clipped.load(Relaxed);
            if c > last_clipped {
                println!(
                    "  ! clipping detected: lower preamp_db in \"{}\" (or turn the source down)",
                    list[current].name
                );
            }
            last_clipped = c;
            let d = engine.stats.drift_drops.load(Relaxed);
            if d > last_drops + 5 {
                println!("  (devices drifting apart; small skips keep latency low. Same sample rate on both helps.)");
            }
            last_drops = d;
        }
    }
    println!("Stopped. Thanks for testing Aucondia!");
    Ok(())
}

fn print_commands() {
    println!(
        "\n  Commands (type, then Enter):\n    \
         1-9  switch preset      b  EQ on/off (A/B test)     p  list presets\n    \
         s    status now         r  reload preset files      o  open presets folder\n    \
         q    quit\n"
    );
}

fn print_status(engine: &audio::Engine, preset: &Preset) {
    let s = &engine.stats;
    let (in_cb, out_cb) = engine.callback_ms();
    let eq = if s.bypass.load(Relaxed) {
        "OFF".to_string()
    } else {
        format!("ON  {}", preset.name)
    };
    println!(
        "  [status] latency ~{:.1} ms | buffer {:.0} ms | device blocks {:.1}/{:.1} ms | EQ {eq} | crackles {} | errors {}",
        engine.latency_ms(),
        engine.buffer_ms(),
        in_cb,
        out_cb,
        s.underruns.load(Relaxed),
        s.stream_errors.load(Relaxed)
    );
}

fn open_presets_folder() {
    let dir = presets::presets_dir();
    println!("  Presets folder: {}", dir.display());
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(&dir).spawn();
    }
}

fn pause_if_double_clicked(guided: bool) {
    if guided {
        let _ = prompt("\nPress Enter to close...");
    }
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::exit(2);
        }
    };
    let guided = args.command.is_none();
    if guided {
        println!("Aucondia {VERSION} by Opifex Studios  |  milestone 1: EQ engine test");
        println!("Community & help: {DISCORD}");
    }

    let result = match args.command.as_deref() {
        Some("help") => {
            print_help();
            Ok(())
        }
        Some("version") => {
            println!("aucondia-engine {VERSION}");
            Ok(())
        }
        Some("list") => list_devices(),
        Some("presets") => load_presets().map(|l| {
            list_presets(&l, None);
            println!(
                "\nStored in: {}  (edit the .json files, then press r while running)",
                presets::presets_dir().display()
            );
        }),
        Some("run") => run(&args, false),
        None => run(&args, true),
        Some(_) => unreachable!(),
    };

    if let Err(e) = result {
        eprintln!("\nError: {e:#}");
        pause_if_double_clicked(guided);
        std::process::exit(1);
    }
}
