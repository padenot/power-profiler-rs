//! ChargerLab Power-Z devices (FL001, KM001Pro, KT002, KM003C).
//! Bulk USB, poll-based: request data → read 64-byte response.
//! Ported from JS reference; not hardware-verified except indirectly.

use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;
use nusb::{
    transfer::{Buffer, Bulk, In, Out},
    descriptors::TransferType,
    Device,
};
use crate::DeviceInfo;

pub const VENDOR_ID: u16 = 0x5FC9;

const CMD_GET_DATA: u8 = 0x0C;
const ATT_ADC: u16 = 0x001;

pub struct PowerZDevice {
    pub info: DeviceInfo,
    pub device: Device,
}

#[async_trait::async_trait]
impl crate::DeviceRunner for PowerZDevice {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    async fn run(self: Box<Self>, tx: UnboundedSender<(String, f64, f32, f32, f32)>, start: Instant) {
        if let Err(e) = run_inner(*self, tx, start).await {
            eprintln!("PowerZ device error: {e}");
        }
    }
}

async fn run_inner(
    dev: PowerZDevice,
    tx: UnboundedSender<(String, f64, f32, f32, f32)>,
    start: Instant,
) -> anyhow::Result<()> {
    use anyhow::Context as _;

    let device = dev.device;
    let serial = dev.info.serial.clone();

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
        _ => anyhow::bail!("Could not find bulk endpoints for PowerZ device"),
    };

    let iface = device.claim_interface(iface_num).await
        .context("claim_interface")?;
    let mut ep_out = iface.endpoint::<Bulk, Out>(out_ep).context("OUT endpoint")?;
    let mut ep_in = iface.endpoint::<Bulk, In>(in_ep).context("IN endpoint")?;

    let cmd: Vec<u8> = vec![CMD_GET_DATA, 0, (ATT_ADC << 1) as u8, 0];
    let mut prev_w: f32 = 0.0;

    loop {
        ep_out.submit(Buffer::from(cmd.clone()));
        ep_out.next_complete().await.into_result().context("CMD_GET_DATA")?;

        ep_in.submit(Buffer::new(64));
        let completion = ep_in.next_complete().await;
        match completion.into_result() {
            Err(e) => anyhow::bail!("PowerZ read error: {e}"),
            Ok(buf) => {
                if buf.len() < 16 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    continue;
                }
                let v = i32::from_le_bytes(buf[8..12].try_into().unwrap()) as f32 / 1e6;
                let i = i32::from_le_bytes(buf[12..16].try_into().unwrap()) as f32 / 1e6;
                let w = (v * i).abs();

                if (w - prev_w).abs() < f32::EPSILON {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    continue;
                }
                prev_w = w;

                let time_ms = start.elapsed().as_secs_f64() * 1000.0;
                if tx.send((serial.clone(), time_ms, v, i, w)).is_err() {
                    return Ok(());
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}
