use std::time::Instant;
use tokio::sync::mpsc::UnboundedSender;
use nusb::{
    transfer::{Buffer, Bulk, In, Out},
    descriptors::TransferType,
    Device,
};
use crate::{DeviceInfo, checksum};

pub const VENDOR_ID: u16 = 0x483;
pub const PRODUCT_IDS: [u16; 3] = [0xFFFF, 0xFFFE, 0x374B];

const BEGIN_DATA: u8 = 0xA5;
const END_DATA: u8 = 0x5A;
const CMD_STOP: u8 = 0x07;
const CMD_START_SAMPLING: u8 = 0x09;
const SAMPLING_INTERVAL_MS: u32 = 1;

pub struct ShizukuDevice {
    pub info: DeviceInfo,
    pub device: Device,
}

#[async_trait::async_trait]
impl crate::DeviceRunner for ShizukuDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn run(self: Box<Self>, tx: UnboundedSender<(String, f64, f32, f32, f32)>, start: Instant) {
        if let Err(e) = run_inner(*self, tx, start).await {
            eprintln!("Shizuku device error: {e}");
        }
    }
}

fn build_frame(cmd: u8, req_id: u8, args: &[u8]) -> Vec<u8> {
    let payload: Vec<u8> = [0x01, cmd, req_id, 0x00]
        .iter()
        .chain(args.iter())
        .cloned()
        .collect();
    let cksum = checksum::xor(&payload);
    let len = payload.len() as u32;
    let mut frame = vec![BEGIN_DATA];
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(&payload);
    frame.push(cksum);
    frame.push(END_DATA);
    frame
}

async fn run_inner(
    dev: ShizukuDevice,
    tx: UnboundedSender<(String, f64, f32, f32, f32)>,
    start: Instant,
) -> anyhow::Result<()> {
    use anyhow::Context as _;

    let device = dev.device;
    let serial = dev.info.serial.clone();

    // Find bulk IN/OUT endpoints by scanning the active configuration.
    let config = device.active_configuration().context("active_configuration")?;
    let mut in_ep: Option<u8> = None;
    let mut out_ep: Option<u8> = None;
    let mut iface_num: u8 = 0;

    'outer: for iface in config.interface_alt_settings() {
        for ep in iface.endpoints() {
            if ep.transfer_type() != TransferType::Bulk {
                continue;
            }
            let addr = ep.address();
            if addr & 0x80 != 0 && in_ep.is_none() {
                in_ep = Some(addr);
                iface_num = iface.interface_number();
            } else if addr & 0x80 == 0 && out_ep.is_none() {
                out_ep = Some(addr);
                iface_num = iface.interface_number();
            }
            if in_ep.is_some() && out_ep.is_some() {
                break 'outer;
            }
        }
    }

    let (in_ep, out_ep) = match (in_ep, out_ep) {
        (Some(i), Some(o)) => (i, o),
        _ => anyhow::bail!("Could not find bulk IN/OUT endpoints for Shizuku device"),
    };

    let iface = device.claim_interface(iface_num).await
        .context("claim_interface")?;

    let mut ep_out = iface.endpoint::<Bulk, Out>(out_ep)
        .context("open OUT endpoint")?;
    let mut ep_in = iface.endpoint::<Bulk, In>(in_ep)
        .context("open IN endpoint")?;

    let mut req_id: u8 = 0;

    // Send CMD_STOP first.
    let stop_frame = build_frame(CMD_STOP, req_id, &[]);
    req_id = req_id.wrapping_add(1);
    ep_out.submit(Buffer::from(stop_frame));
    ep_out.next_complete().await.into_result().context("CMD_STOP")?;

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Send CMD_START_SAMPLING with interval.
    let sampling_req_id = req_id;
    let interval_bytes = SAMPLING_INTERVAL_MS.to_le_bytes();
    let start_frame = build_frame(CMD_START_SAMPLING, req_id, &interval_bytes);
    req_id = req_id.wrapping_add(1);
    let _ = req_id; // no more OUT commands
    ep_out.submit(Buffer::from(start_frame));
    ep_out.next_complete().await.into_result().context("CMD_START_SAMPLING")?;

    eprintln!("Shizuku: sampling started (serial={})", serial);

    // Pre-submit 1024 IN buffers to keep the pipeline full.
    for _ in 0..1024 {
        ep_in.submit(Buffer::new(512));
    }

    let mut pending: Vec<u8> = Vec::new();
    let mut initial_timestamp: Option<u64> = None;
    let mut initial_perf_ms: f64 = 0.0;

    loop {
        let completion = ep_in.next_complete().await;
        ep_in.submit(Buffer::new(512)); // re-arm immediately

        if let Err(e) = &completion.status {
            eprintln!("Shizuku bulk IN error: {e}");
            break;
        }

        let chunk = &completion.buffer[..completion.actual_len];
        if chunk.is_empty() {
            continue;
        }
        pending.extend_from_slice(chunk);

        // Parse all complete frames from the buffer.
        loop {
            if pending.is_empty() {
                break;
            }
            if pending[0] != BEGIN_DATA {
                eprintln!("Shizuku: bogus data, discarding");
                pending.clear();
                break;
            }

            const MIN_FRAME: usize = 1 + 4 + 1 + 1; // BEGIN + len(4) + cksum + END
            if pending.len() < MIN_FRAME {
                break;
            }

            let length = u32::from_le_bytes([
                pending[1], pending[2], pending[3], pending[4],
            ]) as usize;
            let frame_len = MIN_FRAME + length;
            if pending.len() < frame_len {
                break;
            }

            let payload_bytes = pending[5..5 + length].to_vec(); // own it
            let expected_cksum = checksum::xor(&payload_bytes);
            let got_cksum = pending[5 + length];
            if expected_cksum != got_cksum {
                eprintln!("Shizuku: checksum mismatch, discarding frame");
                pending.drain(..frame_len);
                continue;
            }

            // Reply packet: payload[3] == 0x80
            if payload_bytes.len() == 4 && payload_bytes[3] == 0x80 {
                pending.drain(..frame_len);
                continue;
            }

            // Sample packet: [0x04, 0x00, sampling_req_id, 0x00, f32_v, f32_i, ..., u64_ts_us]
            if payload_bytes.len() >= 4 + 4 + 4 + 8
                && payload_bytes[0] == 0x04
                && payload_bytes[1] == 0x00
                && payload_bytes[2] == sampling_req_id
                && payload_bytes[3] == 0x00
            {
                let voltage = f32::from_le_bytes(
                    payload_bytes[4..8].try_into().unwrap(),
                );
                let current = f32::from_le_bytes(
                    payload_bytes[8..12].try_into().unwrap(),
                ).abs();
                let ts_off = payload_bytes.len() - 8;
                let timestamp_us = u64::from_le_bytes(
                    payload_bytes[ts_off..ts_off + 8].try_into().unwrap(),
                );

                let time_ms = match initial_timestamp {
                    None => {
                        initial_timestamp = Some(timestamp_us);
                        initial_perf_ms = start.elapsed().as_secs_f64() * 1000.0;
                        initial_perf_ms
                    }
                    Some(init_ts) => {
                        initial_perf_ms
                            + timestamp_us.saturating_sub(init_ts) as f64 / 1000.0
                    }
                };

                let power = (voltage * current * 1e4).round() / 1e4;
                if tx.send((serial.clone(), time_ms, voltage, current, power)).is_err() {
                    return Ok(());
                }
            }

            pending.drain(..frame_len);
        }
    }

    Ok(())
}
