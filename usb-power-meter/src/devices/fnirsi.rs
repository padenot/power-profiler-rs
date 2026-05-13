//! FNIRSI C1, FNB48S (HID, vendor 0x483, products 0x3A / 0x3B).
//! 4 samples per 40ms packet. Ported from JS reference; not hardware-verified.

use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;
use crate::{DeviceInfo, checksum};

pub const VENDOR_ID: u16 = 0x483;
pub const PRODUCT_IDS: [u16; 2] = [0x3A, 0x3B];

const COMMON_PREFIX: u8 = 0xAA;
const CMD_START_SAMPLING: u8 = 0x82;

pub struct FnirsiDevice {
    pub info: DeviceInfo,
}

#[async_trait::async_trait]
impl crate::DeviceRunner for FnirsiDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn run(self: Box<Self>, tx: UnboundedSender<(String, f64, f32, f32, f32)>, start: Instant) {
        let serial = self.info.serial.clone();
        let vid = self.info.vendor_id;
        let pid = self.info.product_id;

        let result = tokio::task::spawn_blocking(move || {
            run_blocking(serial, vid, pid, tx, start)
        })
        .await;

        if let Err(e) = result {
            eprintln!("FNIRSI task panic: {e}");
        }
    }
}

fn build_command(cmd: u8) -> [u8; 64] {
    let mut buf = [0u8; 64];
    buf[0] = COMMON_PREFIX;
    buf[1] = cmd;
    buf[63] = checksum::crc8_fnirsi(&buf[1..63]);
    buf
}

fn run_blocking(
    serial: String,
    vid: u16,
    pid: u16,
    tx: UnboundedSender<(String, f64, f32, f32, f32)>,
    start: Instant,
) {
    let api = match hidapi::HidApi::new() {
        Ok(a) => a,
        Err(e) => { eprintln!("FNIRSI hidapi::new error: {e}"); return; }
    };
    let dev = match api.open(vid, pid) {
        Ok(d) => d,
        Err(e) => { eprintln!("FNIRSI open error: {e}"); return; }
    };

    let start_cmd = build_command(CMD_START_SAMPLING);
    if dev.write(&start_cmd).is_err() {
        return;
    }

    let mut prev_sample_time = std::time::SystemTime::now();
    let mut timer_id: u32 = 0;

    loop {
        // Refresh sampling every 500ms to keep device streaming.
        timer_id += 1;
        if timer_id % 50 == 0 {
            if dev.write(&start_cmd).is_err() {
                break;
            }
        }

        let mut buf = [0u8; 65]; // hidapi prepends report ID byte
        match dev.read_timeout(&mut buf, 100) {
            Ok(0) => continue,
            Err(_) => break,
            Ok(_) => {}
        }

        // Strip hidapi report ID byte if present; detect by checking prefix.
        let data = if buf[0] == 0 { &buf[1..] } else { &buf[..64] };

        if data[0] != COMMON_PREFIX || data[1] != 0x04 {
            continue;
        }

        let expected_crc = checksum::crc8_fnirsi(&data[1..63]);
        if data[63] != expected_crc {
            eprintln!("FNIRSI CRC mismatch");
            continue;
        }

        // Adjust timestamp for consistent per-packet timing.
        let now = std::time::SystemTime::now();
        let elapsed_since_last = now
            .duration_since(prev_sample_time)
            .unwrap_or_default()
            .as_millis() as f64;
        let target_interval_ms = 40.0;
        let samples_per_packet = 4usize;
        let interval_between_ms = target_interval_ms / samples_per_packet as f64;

        let delta = elapsed_since_last - target_interval_ms;
        let adjusted_now_ms = start.elapsed().as_secs_f64() * 1000.0
            - if delta > interval_between_ms / 4.0 && delta < target_interval_ms {
                delta
            } else {
                0.0
            };
        prev_sample_time = now;

        for i in 0..samples_per_packet {
            let offset = 2 + 15 * i;
            if offset + 8 > data.len() {
                break;
            }
            let v = i32::from_le_bytes(data[offset..offset + 4].try_into().unwrap()) as f32 / 1e5;
            let current = i32::from_le_bytes(data[offset + 4..offset + 8].try_into().unwrap()) as f32 / 1e5;
            let time_offset_ms =
                interval_between_ms * (samples_per_packet - 1 - i) as f64;
            let time_ms = adjusted_now_ms - time_offset_ms;
            let power = v * current;
            if tx.send((serial.clone(), time_ms, v, current, power)).is_err() {
                return;
            }
        }
    }
}
