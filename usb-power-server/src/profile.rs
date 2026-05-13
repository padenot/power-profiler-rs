//! Generate Firefox Profiler / Gecko profile JSON from power sample data.
//! Mirrors the JS `profileFromData`, `getPowerData`, and `counterObject` functions.

use serde_json::{json, Value};
use usb_power_meter::DeviceSamples;

fn watt_second_to_pico_watt_hour(value: f32) -> f64 {
    value as f64 / 3600.0 * 1e12
}

/// Build a Gecko counter object (for /power and /profile endpoints).
/// `gecko_format=true` uses the Gecko Profiler wire format; `false` uses
/// the standalone profiler format (arrays with `time`, `count`, `length`).
pub fn counter_object(
    name: &str,
    description: &str,
    times: &[f64],
    samples: &[f32],
    gecko_format: bool,
) -> Value {
    // Filter consecutive zero samples (keep first, last, and any non-zero).
    let has_zeros = samples[1..samples.len().saturating_sub(2)]
        .iter()
        .any(|&s| s == 0.0);

    let (filtered_times, filtered_samples): (Vec<f64>, Vec<f32>) = if has_zeros {
        samples
            .iter()
            .enumerate()
            .filter(|&(i, &s)| {
                s != 0.0
                    || i == 0
                    || i == samples.len() - 1
                    || (i > 0 && samples[i - 1] != 0.0)
                    || (i + 1 < samples.len() && samples[i + 1] != 0.0)
            })
            .map(|(i, &s)| (times[i], s))
            .unzip()
    } else {
        (times.to_vec(), samples.to_vec())
    };

    let mut obj = json!({
        "name": name,
        "category": "power",
        "description": description,
    });

    if gecko_format {
        let data: Vec<Value> = filtered_times
            .iter()
            .zip(filtered_samples.iter())
            .map(|(&t, &c)| json!([t, c]))
            .collect();
        obj["samples"] = json!({
            "schema": { "time": 0, "count": 1 },
            "data": data,
        });
    } else {
        obj["pid"] = json!("0");
        obj["mainThreadIndex"] = json!(0);
        let len = filtered_times.len();
        obj["samples"] = json!({
            "time": filtered_times,
            "count": filtered_samples,
            "length": len,
        });
    }

    obj
}

/// Compute pWh samples from raw watts + timestamps (shared by /profile and /power).
fn to_pico_wh(times: &[f64], powers: &[f32]) -> Vec<f32> {
    times
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let interval = if i == 0 {
                1.0
            } else {
                (times[i] - times[i - 1]) / 1000.0
            };
            (watt_second_to_pico_watt_hour(powers[i]) * interval).round().max(0.0) as f32
        })
        .collect()
}

const BASE_PROFILE: &str = r#"{"meta":{"interval":1,"startTime":0,"abi":"","misc":"","oscpu":"","platform":"","processType":0,"extensions":{"id":[],"name":[],"baseURL":[],"length":0},"categories":[{"name":"Other","color":"grey","subcategories":["Other"]}],"product":"Home power profiling","stackwalk":0,"toolkit":"","version":27,"preprocessedProfileVersion":48,"appBuildID":"","sourceURL":"","physicalCPUs":0,"logicalCPUs":0,"CPUName":"","symbolicationNotSupported":true,"markerSchema":[]},"libs":[],"pages":[],"threads":[{"processType":"default","processStartupTime":0,"processShutdownTime":null,"registerTime":0,"unregisterTime":null,"pausedRanges":[],"name":"GeckoMain","isMainThread":true,"pid":"0","tid":0,"samples":{"weightType":"samples","weight":null,"eventDelay":[],"stack":[],"time":[],"length":0},"markers":{"data":[],"name":[],"startTime":[],"endTime":[],"phase":[],"category":[],"length":0},"stackTable":{"frame":[0],"prefix":[null],"category":[0],"subcategory":[0],"length":1},"frameTable":{"address":[-1],"inlineDepth":[0],"category":[null],"subcategory":[0],"func":[0],"nativeSymbol":[null],"innerWindowID":[0],"implementation":[null],"line":[null],"column":[null],"length":1},"funcTable":{"isJS":[false],"relevantForJS":[false],"name":[0],"resource":[-1],"fileName":[null],"lineNumber":[null],"columnNumber":[null],"length":1},"resourceTable":{"lib":[],"name":[],"host":[],"type":[],"length":0},"nativeSymbols":{"libIndex":[],"address":[],"name":[],"functionSize":[],"length":0}}],"counters":[]}"#;

/// Build a full Gecko profile JSON from all device data.
pub fn build_profile(start_wall_ms: f64, devices: &[DeviceSamples]) -> Value {
    let mut profile: Value = serde_json::from_str(BASE_PROFILE).unwrap();
    profile["meta"]["startTime"] = json!(start_wall_ms);
    profile["meta"]["physicalCPUs"] = json!(1);
    profile["meta"]["CPUName"] = json!(
        devices.iter()
            .map(|d| format!("{} ({})", d.info.name, d.info.serial))
            .collect::<Vec<_>>()
            .join(", ")
    );

    let mut all_times: Vec<f64> = devices.iter().flat_map(|d| d.times.iter().copied()).collect();
    all_times.sort_by(f64::total_cmp);
    all_times.dedup();

    let thread = &mut profile["threads"][0];
    let len = all_times.len();
    thread["samples"]["stack"] = json!(vec![0i32; len]);
    thread["samples"]["time"] = json!(all_times);
    thread["samples"]["length"] = json!(len);
    thread["stringArray"] = json!(["(root)"]);

    let mut counters: Vec<Value> = Vec::new();
    for d in devices {
        let pico_wh = to_pico_wh(&d.times, &d.powers);
        if !pico_wh.iter().any(|&s| s > 0.0) { continue; }
        counters.push(counter_object("USB power", &d.info.name, &d.times, &pico_wh, false));
    }
    profile["counters"] = json!(counters);

    profile
}

/// Build Gecko-format counter objects for the /power endpoint.
/// `start` and `end` are unix-epoch ms; `device_start_ms` is the epoch-ms when
/// sampling started (used to convert absolute → relative timestamps).
pub fn build_power_track(
    query_start_ms: f64,
    query_end_ms: f64,
    device_start_ms: f64,
    devices: &[DeviceSamples],
) -> Vec<Value> {
    let rel_start = query_start_ms - device_start_ms;
    let rel_end = query_end_ms - device_start_ms;

    devices.iter().map(|d| {
        let start_idx = d.times.partition_point(|&t| t < rel_start);
        let end_idx   = d.times.partition_point(|&t| t <= rel_end);

        let slice_times: Vec<f64> = d.times[start_idx..end_idx]
            .iter()
            .map(|&t| ((t - rel_start) * 1000.0).round() / 1000.0)
            .collect();
        let slice_powers = &d.powers[start_idx..end_idx];
        let pico_wh = to_pico_wh(&slice_times, slice_powers);
        counter_object("USB power", &d.info.name, &slice_times, &pico_wh, true)
    }).collect()
}
