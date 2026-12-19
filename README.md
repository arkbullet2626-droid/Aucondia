# Aucondia

**Universal, lightweight and open-source audio and peripheral app for Windows.**
Separate Game / Chat / Media / Mic mixes with EQ presets, virtual surround, and mouse/keyboard settings for any brand,
without Synapse, G Hub or SteelSeries GG. By Opifex Studios.

> **Early development.** Milestone 1 is a command-line test of the audio engine. The full app comes in later milestones.

## Roadmap

| Milestone | What | Status |
|---|---|---|
| 1 | Rust engine: virtual cable → 10-band parametric EQ → headphones, latency readout | ✅ this build |
| 2 | Game / Chat / Media / Mic mixes, each with its own EQ and volume | next |
| 3 | Per-app routing (send Discord to Chat, your game to Game) | |
| 4 | Slint app: Opifex window, EQ curve editor, presets, tray icon | |
| 5 | Mic chain: EQ, noise gate, compressor | |
| 6 | Virtual surround (HRTF 7.1 → headphones) | |
| Phase 2 | Peripherals: RGB via OpenRGB, Logitech HID++ (DPI, polling, buttons), Stream Deck plugin, SteelSeries Apex Pro actuation research | |

## Supported devices

- **Audio:** any headset, speakers or USB DAC that Windows can play to.
- **Mice / keyboards:** not yet (phase 2). This list will grow one model at a time.

## Try milestone 1

1. Install [VB-Audio Virtual Cable](https://vb-audio.com/Cable/) (free) and restart.
2. Download `Aucondia-Engine-vX.Y.Z.exe` from [Releases](../../releases).
3. Windows Sound settings → set **CABLE Input** as the default output.
4. Double-click the exe, pick **CABLE Output** as the input and your headphones as the output.
5. Type `1`–`6` + Enter to switch presets, `b` to toggle the EQ, `q` to quit.

Presets live in `%APPDATA%\Opifex\Aucondia\presets` as JSON. Edit one, then type `r` to reload.

```json
{
  "name": "My Preset",
  "preamp_db": -4.0,
  "bands": [
    { "kind": "low_shelf", "freq_hz": 105, "gain_db": 4.0, "q": 0.7 },
    { "kind": "peak", "freq_hz": 3000, "gain_db": 2.5, "q": 1.0 }
  ]
}
```

`kind` is one of `peak`, `low_shelf`, `high_shelf`, `low_pass`, `high_pass`. Up to 10 bands. Keep `preamp_db` at or below
minus your biggest boost so loud audio doesn't clip.

## Build from source

```
cargo test --workspace
cargo build --release -p aucondia-engine
```

Rust stable, Windows 10/11. Pushing a new `version` in the root `Cargo.toml` to `main` publishes a release automatically.

## Community

Help, feedback and device requests: [Opifex Discord](https://discord.gg/u6D34HzhQx)

## License

MIT © Opifex Studios
