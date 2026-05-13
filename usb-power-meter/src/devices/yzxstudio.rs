//! YZXStudio 1280E (serial, vendor 0x1a86). 0xAB-prefixed packets with byte-sum checksum.
//! Ported from JS reference; not hardware-verified.

use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;
use crate::DeviceInfo;

pub const VENDOR_ID: u16 = 0x1a86;

pub struct YzxStudioDevice {
    pub info: DeviceInfo,
    pub serial_path: String,
}

#[async_trait::async_trait]
impl crate::DeviceRunner for YzxStudioDevice {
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
            eprintln!("YZXStudio task panic: {e}");
        }
    }
}

fn run_blocking(
    serial: String,
    path: String,
    tx: UnboundedSender<(String, f64, f32, f32, f32)>,
    start: Instant,
) {
    use std::io::Read;

    let port = match serialport::new(&path, 115200)
        .timeout(std::time::Duration::from_millis(500))
        .open()
    {
        Ok(p) => p,
        Err(e) => { eprintln!("YZXStudio serial open {path}: {e}"); return; }
    };

    let mut reader = std::io::BufReader::new(port);
    let mut buf = [0u8; 28];

    loop {
        match reader.read_exact(&mut buf) {
            Ok(()) => {}
            Err(_) => {
                std::thread::sleep(std::time::Duration::from_millis(50));
                continue;
            }
        }

        if buf[0] != 0xAB {
            continue;
        }

        let expected_sum: u8 = buf[..27].iter().fold(0u8, |a, &b| a.wrapping_add(b));
        if expected_sum != buf[27] {
            eprintln!("YZXStudio checksum mismatch");
            continue;
        }

        let v = i32::from_le_bytes(buf[3..7].try_into().unwrap()) as f32 * 1e-4;
        let i = u32::from_le_bytes(buf[7..11].try_into().unwrap()) as f32 * 1e-4;
        let power = v * i;
        let time_ms = start.elapsed().as_secs_f64() * 1000.0;
        if tx.send((serial.clone(), time_ms, v, i, power)).is_err() {
            return;
        }
    }
}
