//! ChargerLab Power-Z Blue (HID, vendor 0x472, product 0x2).
//! 7 big-endian floats; power is at offset 11 (float BE). CRC16-MODBUS over bytes[0..62].
//! Ported from JS reference; not hardware-verified.

use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;
use crate::{DeviceInfo, checksum};

pub const VENDOR_ID: u16 = 0x472;
pub const PRODUCT_ID: u16 = 0x2;

pub struct PowerZBlueDevice {
    pub info: DeviceInfo,
}

#[async_trait::async_trait]
impl crate::DeviceRunner for PowerZBlueDevice {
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
            eprintln!("PowerZBlue task panic: {e}");
        }
    }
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
        Err(e) => { eprintln!("PowerZBlue hidapi::new: {e}"); return; }
    };
    let dev = match api.open(vid, pid) {
        Ok(d) => d,
        Err(e) => { eprintln!("PowerZBlue open: {e}"); return; }
    };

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

        let computed_crc = checksum::crc16_modbus(&data[..62]);
        let packet_crc = u16::from_le_bytes([data[62], data[63]]);
        if computed_crc != packet_crc {
            eprintln!("PowerZBlue CRC mismatch");
            continue;
        }

        // Power is at offset 11 as big-endian f32.
        let power = f32::from_be_bytes(data[11..15].try_into().unwrap());
        let time_ms = start.elapsed().as_secs_f64() * 1000.0;
        if tx.send((serial.clone(), time_ms, 0.0, 0.0, power)).is_err() {
            return;
        }
    }
}
