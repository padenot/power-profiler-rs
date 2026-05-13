//! RuiDeng TC66C (serial, vendor 0x28e9). AES-256-ECB encrypted packets.
//! Ported from JS reference; not hardware-verified.

use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;
use crate::{DeviceInfo, checksum};

pub const VENDOR_ID: u16 = 0x28e9;

/// AES-256-ECB key (JS signed bytes converted to u8).
const KEY: [u8; 32] = [
    88, 33, 250, 86, 1, 178, 240, 38,
    135, 255, 18, 4, 98, 42, 79, 176,
    134, 244, 2, 96, 129, 111, 154, 11,
    167, 241, 6, 97, 154, 184, 114, 136,
];

pub struct RuiDengDevice {
    pub info: DeviceInfo,
    pub serial_path: String,
}

#[async_trait::async_trait]
impl crate::DeviceRunner for RuiDengDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn run(self: Box<Self>, tx: UnboundedSender<(String, f64, f32, f32, f32)>, start: Instant) {
        let serial = self.info.serial.clone();
        let path = self.serial_path.clone();

        let result = tokio::task::spawn_blocking(move || {
            run_blocking(serial, path, tx, start)
        })
        .await;
        if let Err(e) = result {
            eprintln!("RuiDeng task panic: {e}");
        }
    }
}

fn decrypt_ecb(data: &[u8]) -> Option<Vec<u8>> {
    use aes::Aes256;
    use ecb::Decryptor;
    use aes::cipher::{BlockModeDecrypt, KeyInit, block_padding::NoPadding};

    let mut buf = data.to_vec();
    Decryptor::<Aes256>::new_from_slice(&KEY)
        .ok()?
        .decrypt_padded::<NoPadding>(&mut buf)
        .ok()
        .map(|s| s.to_vec())
}

fn run_blocking(
    serial: String,
    path: String,
    tx: UnboundedSender<(String, f64, f32, f32, f32)>,
    start: Instant,
) {
    use std::io::{Read, Write};

    let port = match serialport::new(&path, 115200)
        .timeout(std::time::Duration::from_millis(500))
        .open()
    {
        Ok(p) => p,
        Err(e) => { eprintln!("RuiDeng serial open {path}: {e}"); return; }
    };

    let mut reader = std::io::BufReader::new(port);
    let mut buf = [0u8; 64];
    let mut last_request = std::time::Instant::now();
    let mut need_request = true;

    loop {
        if need_request || last_request.elapsed().as_millis() > 200 {
            if let Ok(mut w) = serialport::new(&path, 115200)
                .timeout(std::time::Duration::from_millis(100))
                .open()
            {
                let _ = w.write_all(b"getva");
            }
            last_request = std::time::Instant::now();
            need_request = false;
        }

        match reader.read_exact(&mut buf) {
            Ok(()) => {}
            Err(_) => {
                std::thread::sleep(std::time::Duration::from_millis(10));
                continue;
            }
        }

        let decrypted = match decrypt_ecb(&buf) {
            Some(d) if d.len() >= 64 => d,
            _ => continue,
        };

        let expected_crc = checksum::crc16_modbus(&decrypted[..60]) as u32;
        let got_crc = u32::from_le_bytes(decrypted[60..64].try_into().unwrap());
        if expected_crc != got_crc {
            eprintln!("RuiDeng CRC mismatch");
            continue;
        }

        let prefix = std::str::from_utf8(&decrypted[0..4]).unwrap_or("");
        match prefix {
            "pac1" => {
                let power = u32::from_le_bytes(decrypted[56..60].try_into().unwrap()) as f32 * 1e-4;
                let time_ms = start.elapsed().as_secs_f64() * 1000.0;
                if tx.send((serial.clone(), time_ms, 0.0, 0.0, power)).is_err() {
                    return;
                }
            }
            "pac3" => {
                need_request = true;
            }
            _ => {} // pac2 has temperature/resistance; ignored
        }
    }
}
