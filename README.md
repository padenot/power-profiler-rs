# power-profiler-rs

![USB Power Monitor web UI](screenshot.png)

A Rust port and extension of
[usb-power-profiling](https://github.com/fqueze/usb-power-profiling). Read USB
power meter data, serve it over HTTP, and integrate it with the Firefox
performance profiler.

## Workspace

| Crate | Description |
|---|---|
| `usb-power-meter` | Library: device discovery, polling, in-memory sample ring |
| `usb-power-server` | Binary: HTTP/WebSocket server + web UI + Parquet persistence |

## Supported devices

| Family | Transport |
|---|---|
| Shizuku / YK-Lab / AVHzY | USB bulk (STM32, VID `0x0483`) |
| FNIRSI | HID (VID `0x0483`) |
| KingMeter / Atorch | HID (VID `0x0416`) |
| ChargerLab Power-Z | USB bulk (VID `0x5FC9`) |
| ChargerLab Power-Z Blue | HID (VID `0x0472`) |
| WITRN | HID (VID `0x0716`) |
| RuiDeng | Serial-over-USB (VID `0x28e9`) |
| YZXStudio | Serial-over-USB (VID `0x1a86`) |

Hotplug is supported: devices plugged in after startup are picked up automatically.

## Running

```sh
cargo build --release
./target/release/usb-power-server
```

Environment variables:

| Variable | Default | Description |
|---|---|---|
| `PORT` | `2121` | TCP port to listen on |
| `USB_POWER_METER_SERIAL_NUMBER` | — | Restrict to one device by serial |

## HTTP API

| Endpoint | Description |
|---|---|
| `GET /rawdata` | All samples (or `?last=<ms>` for incremental) |
| `GET /profile` | Firefox profiler power-track format |
| `GET /power?start=<ms>&end=<ms>` | Power summary for a time range |
| `GET /reset` | Discard buffered samples |
| `GET /stream` | WebSocket: live samples as JSON frames |
| `GET /sessions` | List persisted sessions |
| `GET /sessions/{id}` | Replay a stored session |
| `GET /` | Built-in live chart UI |

## Firefox integration

In `about:config`, set:

```
devtools.performance.recording.power.external-url = http://localhost:2121/power
```

The server prints this reminder on startup.

## Persistence

Sessions are saved every 30 s to `./data/` as Parquet files (ZSTD-3, delta-binary-packed
integers). Columns: `timestamp_ms` (i64), `voltage_mv` / `current_ma` / `power_mw` (i32).
Device name and session start time are stored in file-level metadata.

## License

[Mozilla Public License 2.0](https://www.mozilla.org/en-US/MPL/2.0/).

Portions of the device protocol implementations are derived from
[usb-power-profiling](https://github.com/fqueze/usb-power-profiling) © Florian Quèze,
also licensed under MPL 2.0.
