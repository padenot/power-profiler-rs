//! KingMeter / Atorch devices (HID, vendor 0x416, products 0x5750 / 0x5f50).
//! Ported from JS reference; not hardware-verified.

use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;
use crate::{DeviceInfo, checksum};

pub const VENDOR_ID: u16 = 0x416;
pub const PRODUCT_IDS: [u16; 2] = [0x5750, 0x5f50];

const COMMON_PREFIX: u8 = 0x55;
const CMD_GET_SAMPLES: [u8; 4] = [0x22, 0x05, 0x0b, 0x00];
const CMD_1000SPS: [u8; 5] = [0x31, 0x1a, 0xb1, 0x01, 0x04]; // ~2ms interval

pub struct KingMeterDevice {
    pub info: DeviceInfo,
}

#[async_trait::async_trait]
impl crate::DeviceRunner for KingMeterDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn run(self: Box<Self>, tx: UnboundedSender<(String, f64, f32, f32, f32)>, start: Instant) {
        let serial = self.info.serial.clone();
        let vid = self.info.vendor_id;
        let pid = self.info.product_id;
        let name = self.info.name.clone();

        let result = tokio::task::spawn_blocking(move || {
            run_blocking(serial, vid, pid, name, tx, start)
        })
        .await;
        if let Err(e) = result {
            eprintln!("KingMeter task panic: {e}");
        }
    }
}

fn build_command(cmd: &[u8], is_atorch: bool) -> Vec<u8> {
    let mut buf = vec![0u8; 64];
    let mut i = 0;
    buf[i] = COMMON_PREFIX;
    i += 1;
    buf[i] = (cmd.len() + 1) as u8;
    i += 1;
    for &b in cmd {
        buf[i] = b;
        i += 1;
    }
    let sum = checksum::byte_sum(&buf[..i]);
    let crc = if !is_atorch { checksum::crc16_modbus(&buf[..i]) } else { 0 };
    buf[i] = sum;
    i += 1;
    if is_atorch {
        buf[i] = 0xee;
        i += 1;
        buf[i] = 0xff;
    } else {
        buf[i] = (crc & 0xff) as u8;
        i += 1;
        buf[i] = (crc >> 8) as u8;
    }
    buf
}

fn run_blocking(
    serial: String,
    vid: u16,
    pid: u16,
    name: String,
    tx: UnboundedSender<(String, f64, f32, f32, f32)>,
    start: Instant,
) {
    let is_atorch = name.contains("ACD15P") || name.contains("C13P");

    let api = match hidapi::HidApi::new() {
        Ok(a) => a,
        Err(e) => { eprintln!("KingMeter hidapi::new: {e}"); return; }
    };
    let dev = match api.open(vid, pid) {
        Ok(d) => d,
        Err(e) => { eprintln!("KingMeter open: {e}"); return; }
    };

    // Set sampling rate.
    let rate_cmd = build_command(&CMD_1000SPS, is_atorch);
    let _ = dev.write(&rate_cmd);

    let poll_interval_ms = if is_atorch { 1000 } else { 200 };
    let mut next_poll = Instant::now();

    loop {
        // Periodic poll for samples.
        if Instant::now() >= next_poll {
            let cmd = build_command(&CMD_GET_SAMPLES, is_atorch);
            if dev.write(&cmd).is_err() {
                break;
            }
            next_poll = Instant::now() + std::time::Duration::from_millis(poll_interval_ms);
        }

        let mut buf = [0u8; 65];
        match dev.read_timeout(&mut buf, 20) {
            Ok(0) => continue,
            Err(_) => break,
            Ok(_) => {}
        }

        let data = if buf[0] == 0 { &buf[1..] } else { &buf[..64] };

        let expected_prefix = if is_atorch { 0x40 } else { 0x25 };
        if data[0] != 0xAA || data[1] != expected_prefix {
            continue;
        }

        // Power is at offset 14 (KingMeter) or 16 (Atorch), little-endian i32, /1e6.
        let power_offset = if is_atorch { 16 } else { 14 };
        if data.len() < power_offset + 4 {
            continue;
        }
        let power = i32::from_le_bytes(data[power_offset..power_offset + 4].try_into().unwrap())
            as f32
            / 1e6;
        let time_ms = start.elapsed().as_secs_f64() * 1000.0;
        if tx.send((serial.clone(), time_ms, 0.0, 0.0, power)).is_err() {
            return;
        }
    }
}
