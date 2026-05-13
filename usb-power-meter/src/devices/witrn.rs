//! WITRN C5 (HID, vendor 0x716). Device provides timestamps in ms (mod 256s).
//! Ported from JS reference; not hardware-verified.

use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;
use crate::DeviceInfo;

pub const VENDOR_ID: u16 = 0x716;

pub struct WitrnDevice {
    pub info: DeviceInfo,
}

#[async_trait::async_trait]
impl crate::DeviceRunner for WitrnDevice {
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
            eprintln!("WITRN task panic: {e}");
        }
    }
}

fn byte_sum(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |acc, &b| acc.wrapping_add(b))
}

fn run_blocking(
    serial: String,
    vid: u16,
    pid: u16,
    tx: UnboundedSender<(String, f64, f32, f32, f32)>,
    _start: Instant,
) {
    let api = match hidapi::HidApi::new() {
        Ok(a) => a,
        Err(e) => { eprintln!("WITRN hidapi::new: {e}"); return; }
    };
    let dev = match api.open(vid, pid) {
        Ok(d) => d,
        Err(e) => { eprintln!("WITRN open: {e}"); return; }
    };

    let mut initial_timestamp: Option<f64> = None;
    let mut initial_perf_ms: f64 = 0.0;
    let mut timestamp_wraparounds: u64 = 0;
    let mut last_time_s: u8 = 0;

    loop {
        let mut buf = [0u8; 65];
        match dev.read_timeout(&mut buf, 200) {
            Ok(0) => continue,
            Err(_) => break,
            Ok(_) => {}
        }

        let data = if buf[0] == 0 { &buf[1..] } else { &buf[..64] };
        if data.len() < 64 {
            continue;
        }

        if data[0] != 0xff || data[1] != 0x55 {
            continue;
        }

        let payload_checksum = byte_sum(&data[8..62]);
        let packet_checksum = byte_sum(&data[0..8]).wrapping_add(payload_checksum);
        if data[62] != payload_checksum || data[63] != packet_checksum {
            eprintln!("WITRN checksum mismatch");
            continue;
        }

        let v = f32::from_le_bytes(data[46..50].try_into().unwrap());
        let i = f32::from_le_bytes(data[50..54].try_into().unwrap());

        let time_s = data[2];
        let time_ms_byte = data[3];
        let time_ms_mod100 = data[6];

        if time_s < 10 && last_time_s > 250 {
            timestamp_wraparounds += 1;
        }
        last_time_s = time_s;

        // Reconstruct millisecond timestamp from the device's partial time fields.
        let base_ms = (time_s as u64 + timestamp_wraparounds * 256) * 1000;
        let frac_ms = (0..4)
            .map(|k| (256 * k + time_ms_byte as u64) % 1000)
            .find(|&ms| ms % 100 == time_ms_mod100 as u64)
            .unwrap_or(0);
        let timestamp_ms = base_ms + frac_ms;

        let time_ms = match initial_timestamp {
            None => {
                initial_timestamp = Some(timestamp_ms as f64);
                initial_perf_ms = _start.elapsed().as_secs_f64() * 1000.0;
                initial_perf_ms
            }
            Some(init_ts) => {
                initial_perf_ms + (timestamp_ms as f64 - init_ts)
            }
        };

        let power = v * i;
        if tx.send((serial.clone(), time_ms, v, i, power)).is_err() {
            return;
        }
    }
}
