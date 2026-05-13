use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use anyhow::Result;
use arrow::array::{Int32Array, Int64Array};
use arrow::datatypes::{DataType, Field, Schema};
use arrow::record_batch::RecordBatch;
use parquet::arrow::ArrowWriter;
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use parquet::basic::{Compression, Encoding, ZstdLevel};
use parquet::file::properties::WriterProperties;
use serde::Serialize;
use serde_json::{json, Value};
use usb_power_meter::{DeviceSamples, PowerMeter};

#[derive(Serialize)]
pub struct SessionMeta {
    pub id: String,
    pub start_ms: u64,
    pub device_name: String,
    pub sample_count: u64,
    pub duration_ms: Option<f64>,
}

fn make_schema(device_name: &str, start_ms: u64, duration_ms: Option<f64>) -> Arc<Schema> {
    let mut meta = HashMap::new();
    meta.insert("device_name".to_string(), device_name.to_string());
    meta.insert("start_ms".to_string(), start_ms.to_string());
    if let Some(d) = duration_ms {
        meta.insert("duration_ms".to_string(), d.to_string());
    }
    // Units chosen to match sensor resolution: mV (step ~0.6 mV), mA (step ~0.1 mA), mW.
    // Storing at sub-noise-floor precision (µV/µA/µW) inflates delta values ~1000× for no gain.
    Arc::new(Schema::new_with_metadata(
        vec![
            Field::new("timestamp_ms", DataType::Int64, false),
            Field::new("voltage_mv",   DataType::Int32, false),
            Field::new("current_ma",   DataType::Int32, false),
            Field::new("power_mw",     DataType::Int32, false),
        ],
        meta,
    ))
}

fn writer_props() -> WriterProperties {
    WriterProperties::builder()
        .set_compression(Compression::ZSTD(ZstdLevel::try_new(3).unwrap()))
        .set_dictionary_enabled(false)
        .set_encoding(Encoding::DELTA_BINARY_PACKED)
        .build()
}

pub fn write_session(dir: &Path, start_ms: u64, serial: &str, d: &DeviceSamples) -> Result<()> {
    let safe_serial: String = serial.chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    let filename = format!("{start_ms}_{safe_serial}.parquet");
    let tmp_path = dir.join(format!(".tmp_{filename}"));
    let final_path = dir.join(&filename);

    let duration_ms = d.times.last().copied();
    let schema = make_schema(&d.info.name, start_ms, duration_ms);

    // The Shizuku firmware streams at 1 kHz. Internally the ADC cycle appears to be ~8 ms
    // (lag-8 autocorrelation +0.27, values uniformly distributed between raw ADC grid points),
    // so steady-state noise is higher than a slow ADC would give. However, transients are
    // genuine: a cable disconnect shows a 6 ms voltage decay curve captured sample-by-sample
    // with no filtering. Storing at full 1 kHz preserves that sub-10 ms dynamics.
    // Noise floors (YK003C under real load): V ~6 mV, I ~44 mA, W ~874 mW.
    const WINDOW: usize = 1;

    if d.times.len() < WINDOW { return Ok(()); }
    let n = d.times.len() / WINDOW;
    let mut ts_v = Vec::with_capacity(n);
    let mut v_v  = Vec::with_capacity(n);
    let mut c_v  = Vec::with_capacity(n);
    let mut p_v  = Vec::with_capacity(n);
    for i in 0..n {
        let s = i * WINDOW;
        let e = s + WINDOW;
        ts_v.push(d.times[s..e].iter().sum::<f64>() / WINDOW as f64);
        v_v .push(d.voltages[s..e].iter().map(|&x| x as f64).sum::<f64>() / WINDOW as f64);
        c_v .push(d.currents[s..e].iter().map(|&x| x as f64).sum::<f64>() / WINDOW as f64);
        p_v .push(d.powers[s..e].iter().map(|&x| x as f64).sum::<f64>() / WINDOW as f64);
    }

    let timestamps = Int64Array::from_iter_values(ts_v.iter().map(|&t| t.round() as i64));
    let voltages   = Int32Array::from_iter_values(v_v.iter().map(|&v| (v * 1e3).round() as i32));
    let currents   = Int32Array::from_iter_values(c_v.iter().map(|&c| (c * 1e3).round() as i32));
    let powers     = Int32Array::from_iter_values(p_v.iter().map(|&p| (p * 1e3).round() as i32));

    let batch = RecordBatch::try_new(schema.clone(), vec![
        Arc::new(timestamps),
        Arc::new(voltages),
        Arc::new(currents),
        Arc::new(powers),
    ])?;

    let file = std::fs::File::create(&tmp_path)?;
    let mut writer = ArrowWriter::try_new(file, schema, Some(writer_props()))?;
    writer.write(&batch)?;
    writer.close()?;

    std::fs::rename(tmp_path, final_path)?;
    Ok(())
}

pub fn read_session_meta(path: &Path) -> Result<SessionMeta> {
    let file = std::fs::File::open(path)?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let arrow_meta = builder.schema().metadata().clone();

    let device_name = arrow_meta.get("device_name").cloned().unwrap_or_default();
    let start_ms: u64 = arrow_meta.get("start_ms")
        .and_then(|s| s.parse().ok()).unwrap_or(0);
    let duration_ms: Option<f64> = arrow_meta.get("duration_ms")
        .and_then(|s| s.parse().ok());

    let sample_count: i64 = builder.metadata().row_groups()
        .iter().map(|rg| rg.num_rows()).sum();

    let id = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
    Ok(SessionMeta { id, start_ms, device_name, sample_count: sample_count as u64, duration_ms })
}

pub fn read_session(path: &Path) -> Result<Value> {
    let file = std::fs::File::open(path)?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file)?;
    let arrow_meta = builder.schema().metadata().clone();

    let device_name = arrow_meta.get("device_name").cloned().unwrap_or_default();
    let start_ms: u64 = arrow_meta.get("start_ms")
        .and_then(|s| s.parse().ok()).unwrap_or(0);

    let reader = builder.build()?;

    let mut times    = Vec::new();
    let mut voltages = Vec::new();
    let mut currents = Vec::new();
    let mut powers   = Vec::new();

    for batch in reader {
        let batch = batch?;
        let ts = batch.column(0).as_any().downcast_ref::<Int64Array>().unwrap();
        let vs = batch.column(1).as_any().downcast_ref::<Int32Array>().unwrap();
        let cs = batch.column(2).as_any().downcast_ref::<Int32Array>().unwrap();
        let ps = batch.column(3).as_any().downcast_ref::<Int32Array>().unwrap();
        for i in 0..batch.num_rows() {
            times.push(ts.value(i) as f64);
            voltages.push(vs.value(i) as f32 / 1e3);
            currents.push(cs.value(i) as f32 / 1e3);
            powers.push(ps.value(i) as f32 / 1e3);
        }
    }

    Ok(json!([{
        "deviceName": device_name,
        "startTime":  start_ms,
        "sampleTimes": times,
        "voltages":    voltages,
        "currents":    currents,
        "samples":     powers,
    }]))
}

pub fn list_sessions(dir: &Path) -> Result<Vec<SessionMeta>> {
    let mut sessions = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return Ok(sessions); };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("parquet") { continue; }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with(".tmp_") { continue; }
        if let Ok(meta) = read_session_meta(&path) { sessions.push(meta); }
    }
    sessions.sort_by_key(|s| std::cmp::Reverse(s.start_ms));
    Ok(sessions)
}

pub async fn persist_loop(meter: Arc<PowerMeter>, data_dir: PathBuf) {
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        let start_ms = meter.start_wall_ms().await as u64;
        let all = meter.all_samples().await;
        if all.is_empty() { continue; }
        let dir = data_dir.clone();
        tokio::task::spawn_blocking(move || {
            for d in &all {
                if d.times.is_empty() { continue; }
                if let Err(e) = write_session(&dir, start_ms, &d.info.serial, d) {
                    eprintln!("persist error for {}: {e}", d.info.serial);
                }
            }
        }).await.ok();
    }
}
