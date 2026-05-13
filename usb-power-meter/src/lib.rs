pub mod sample;
pub mod checksum;
pub mod discovery;
pub mod devices;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::{mpsc, RwLock};

pub use sample::SampleBuffer;

// ─── Public types ────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct DeviceInfo {
    pub name: String,
    pub serial: String,
    pub vendor_id: u16,
    pub product_id: u16,
}

/// Snapshot of all samples for one device, returned by PowerMeter queries.
pub struct DeviceSamples {
    pub info:     DeviceInfo,
    pub times:    Vec<f64>,
    pub voltages: Vec<f32>,
    pub currents: Vec<f32>,
    pub powers:   Vec<f32>,
}

/// Internal channel message: (serial, time_ms, voltage_v, current_a, power_w).
type RawSample = (String, f64, f32, f32, f32);

/// Trait every device implementation must fulfil.
#[async_trait::async_trait]
pub trait DeviceRunner: Send {
    fn info(&self) -> &DeviceInfo;
    async fn run(self: Box<Self>, tx: mpsc::UnboundedSender<RawSample>, start: Instant);
}

// ─── Shared state ────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct DeviceEntry {
    pub info: DeviceInfo,
}

struct State {
    start_wall_ms: f64,
    #[allow(dead_code)]
    start_instant: Instant,
    entries: Vec<DeviceEntry>,
    buffers: HashMap<String, SampleBuffer>,
}

// ─── PowerMeter ──────────────────────────────────────────────────────────────

pub struct PowerMeter {
    state: Arc<RwLock<State>>,
}

impl PowerMeter {
    pub async fn start(serial_filter: Option<&str>) -> anyhow::Result<Arc<Self>> {
        let start_instant = Instant::now();
        let start_wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as f64;

        let state = Arc::new(RwLock::new(State {
            start_wall_ms,
            start_instant,
            entries: Vec::new(),
            buffers: HashMap::new(),
        }));

        let devices = discovery::find_devices(serial_filter)?;
        if devices.is_empty() {
            eprintln!("No supported power meter found");
        }

        let (tx, rx) = mpsc::unbounded_channel::<RawSample>();

        for dev in devices {
            let info = dev.info().clone();
            let serial = info.serial.clone();
            {
                let mut s = state.write().await;
                s.entries.push(DeviceEntry { info });
                s.buffers.entry(serial).or_insert_with(SampleBuffer::new);
            }
            let tx = tx.clone();
            tokio::spawn(async move { dev.run(tx, start_instant).await; });
        }
        drop(tx);

        let state_clone = state.clone();
        tokio::spawn(async move { collect(rx, state_clone).await; });

        let state_clone2 = state.clone();
        let filter_owned = serial_filter.map(|s| s.to_string());
        tokio::spawn(async move { hotplug_loop(state_clone2, start_instant, filter_owned).await; });

        Ok(Arc::new(Self { state }))
    }

    pub async fn start_wall_ms(&self) -> f64 {
        self.state.read().await.start_wall_ms
    }

    pub async fn device_entries(&self) -> Vec<DeviceEntry> {
        self.state.read().await.entries.clone()
    }

    pub async fn all_samples(&self) -> Vec<DeviceSamples> {
        let s = self.state.read().await;
        s.entries.iter().filter_map(|e| {
            s.buffers.get(&e.info.serial).map(|buf| {
                let (times, voltages, currents, powers) = buf.ordered();
                DeviceSamples { info: e.info.clone(), times, voltages, currents, powers }
            })
        }).collect()
    }

    pub async fn samples_since(&self, last_ms: f64) -> Vec<DeviceSamples> {
        let s = self.state.read().await;
        s.entries.iter().filter_map(|e| {
            s.buffers.get(&e.info.serial).map(|buf| {
                let (times, voltages, currents, powers) = buf.ordered_since(last_ms);
                DeviceSamples { info: e.info.clone(), times, voltages, currents, powers }
            })
        }).collect()
    }

    pub async fn samples_range(&self, start_ms: f64, end_ms: f64) -> Vec<DeviceSamples> {
        let s = self.state.read().await;
        s.entries.iter().filter_map(|e| {
            s.buffers.get(&e.info.serial).map(|buf| {
                let (times, voltages, currents, powers) = buf.ordered_range(start_ms, end_ms);
                DeviceSamples { info: e.info.clone(), times, voltages, currents, powers }
            })
        }).collect()
    }

    pub async fn reset(&self) {
        let mut s = self.state.write().await;
        for buf in s.buffers.values_mut() { buf.reset(); }
    }
}

// ─── Internal tasks ───────────────────────────────────────────────────────────

async fn collect(mut rx: mpsc::UnboundedReceiver<RawSample>, state: Arc<RwLock<State>>) {
    while let Some((serial, time_ms, voltage, current, power)) = rx.recv().await {
        let mut s = state.write().await;
        if let Some(buf) = s.buffers.get_mut(&serial) {
            buf.push(time_ms, voltage, current, power);
        }
    }
}

async fn hotplug_loop(
    state: Arc<RwLock<State>>,
    start_instant: Instant,
    filter: Option<String>,
) {
    use futures::StreamExt;

    let mut watch = match nusb::watch_devices() {
        Ok(w) => w,
        Err(e) => { eprintln!("hotplug unavailable: {e}"); return; }
    };

    while let Some(event) = watch.next().await {
        let nusb::hotplug::HotplugEvent::Connected(info) = event else { continue; };
        let vid = info.vendor_id();
        let pid = info.product_id();
        let Ok(Some(dev)) = discovery::try_device_pub(info, vid, pid) else { continue; };

        if let Some(ref f) = filter {
            if &dev.info().serial != f { continue; }
        }

        let dev_info = dev.info().clone();
        let serial = dev_info.serial.clone();
        {
            let mut s = state.write().await;
            if !s.entries.iter().any(|e| e.info.serial == serial) {
                s.entries.push(DeviceEntry { info: dev_info });
                s.buffers.entry(serial.clone()).or_insert_with(SampleBuffer::new);
            }
        }

        let (tx, rx) = mpsc::unbounded_channel::<RawSample>();
        let state_clone = state.clone();
        tokio::spawn(async move { collect(rx, state_clone).await; });
        tokio::spawn(async move { dev.run(tx, start_instant).await; });
    }
}
