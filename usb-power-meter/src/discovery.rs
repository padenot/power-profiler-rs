use anyhow::Result;
use nusb::{DeviceInfo, MaybeFuture as _};

use crate::{
    DeviceInfo as CrateDeviceInfo,
    devices::{
        shizuku, powerz, fnirsi, kingmeter, powerz_blue, witrn, ruideng, yzxstudio,
    },
    DeviceRunner,
};

/// Enumerate all connected, supported USB/HID/serial power meters and return
/// ready-to-run device objects.
pub fn find_devices(serial_filter: Option<&str>) -> Result<Vec<Box<dyn DeviceRunner>>> {
    let mut devices: Vec<Box<dyn DeviceRunner>> = Vec::new();

    // --- USB devices (Shizuku, PowerZ, and trigger for serial/HID devices) ---
    let usb_list = nusb::list_devices().wait()?;
    for info in usb_list {
        let vid = info.vendor_id();
        let pid = info.product_id();

        if let Some(dev) = try_usb_device(info, vid, pid)? {
            // Serial filter check.
            if let Some(filter) = serial_filter {
                if dev.info().serial != filter {
                    eprintln!(
                        "Skipping device {} (serial filter: {})",
                        dev.info().serial, filter
                    );
                    continue;
                }
            }
            eprintln!(
                "Found device: {} Serial Number: {} Vendor Id: 0x{:04x} Product Id: 0x{:04x}",
                dev.info().name, dev.info().serial, vid, pid
            );
            devices.push(dev);
        }
    }

    // --- Serial devices (RuiDeng by manufacturer name, YZXStudio by VID) ---
    // These are identified via the serial port list, not the USB device list.
    // We only create them if we haven't already added them from the USB list.
    let _ = [ruideng::VENDOR_ID, yzxstudio::VENDOR_ID]; // silence unused warning
    let have_ruideng = devices.iter().any(|d| d.info().vendor_id == ruideng::VENDOR_ID);
    let have_yzxstudio = devices.iter().any(|d| d.info().vendor_id == yzxstudio::VENDOR_ID);

    if !have_ruideng || !have_yzxstudio {
        if let Ok(ports) = serialport::available_ports() {
            for port in ports {
                if let serialport::SerialPortType::UsbPort(usb) = &port.port_type {
                    if usb.vid == ruideng::VENDOR_ID && !have_ruideng {
                        devices.push(Box::new(ruideng::RuiDengDevice {
                            info: CrateDeviceInfo {
                                name: usb.manufacturer.clone().unwrap_or_else(|| "RuiDeng".into()),
                                serial: usb.serial_number.clone().unwrap_or_default(),
                                vendor_id: usb.vid,
                                product_id: usb.pid,
                            },
                            serial_path: port.port_name.clone(),
                        }));
                    }
                    if usb.vid == yzxstudio::VENDOR_ID && !have_yzxstudio {
                        devices.push(Box::new(yzxstudio::YzxStudioDevice {
                            info: CrateDeviceInfo {
                                name: "YZXStudio".into(),
                                serial: usb.serial_number.clone().unwrap_or_default(),
                                vendor_id: usb.vid,
                                product_id: usb.pid,
                            },
                            serial_path: port.port_name.clone(),
                        }));
                    }
                }
            }
        }
    }

    Ok(devices)
}

/// Public re-export used by the hotplug loop in lib.rs.
pub fn try_device_pub(
    info: DeviceInfo,
    vid: u16,
    pid: u16,
) -> Result<Option<Box<dyn DeviceRunner>>> {
    try_usb_device(info, vid, pid)
}

fn try_usb_device(
    info: DeviceInfo,
    vid: u16,
    pid: u16,
) -> Result<Option<Box<dyn DeviceRunner>>> {
    // Extract name and serial before consuming `info`.
    let name = match (info.manufacturer_string(), info.product_string()) {
        (Some(mfg), Some(prod)) => format!("{mfg} — {prod}"),
        (Some(mfg), None) => mfg.to_string(),
        (None, Some(prod)) => prod.to_string(),
        (None, None) => format!("USB {:04x}:{:04x}", vid, pid),
    };
    let serial = info.serial_number().unwrap_or("").to_string();

    // Skip serial-transport devices here; handled in find_devices() via serialport list.
    if vid == ruideng::VENDOR_ID || vid == yzxstudio::VENDOR_ID {
        return Ok(None);
    }

    let name = name.replace(" in Application Mode", "");
    let device_info = CrateDeviceInfo { name: name.clone(), serial: serial.clone(), vendor_id: vid, product_id: pid };

    // Shizuku / YK-Lab / AVHzY (bulk USB, generic STM32 VID 0x483)
    if vid == shizuku::VENDOR_ID && shizuku::PRODUCT_IDS.contains(&pid) {
        let device = info.open().wait()?;
        return Ok(Some(Box::new(shizuku::ShizukuDevice { info: device_info, device })));
    }

    // FNIRSI (HID, shares VID 0x483)
    if vid == fnirsi::VENDOR_ID && fnirsi::PRODUCT_IDS.contains(&pid) {
        return Ok(Some(Box::new(fnirsi::FnirsiDevice { info: device_info })));
    }

    // KingMeter / Atorch (HID, shares VID 0x483)
    if vid == kingmeter::VENDOR_ID && kingmeter::PRODUCT_IDS.contains(&pid) {
        return Ok(Some(Box::new(kingmeter::KingMeterDevice { info: device_info })));
    }

    // ChargerLab Power-Z (bulk USB)
    if vid == powerz::VENDOR_ID {
        let device = info.open().wait()?;
        return Ok(Some(Box::new(powerz::PowerZDevice { info: device_info, device })));
    }

    // ChargerLab Power-Z Blue (HID)
    if vid == powerz_blue::VENDOR_ID && pid == powerz_blue::PRODUCT_ID {
        return Ok(Some(Box::new(powerz_blue::PowerZBlueDevice { info: device_info })));
    }

    // WITRN (HID)
    if vid == witrn::VENDOR_ID {
        return Ok(Some(Box::new(witrn::WitrnDevice { info: device_info })));
    }

    Ok(None)
}

/// Watch for newly attached USB devices and call `callback` for each recognized one.
/// On macOS this uses IOKit events via nusb; on Linux/Windows it uses udev/WinUSB events.
pub async fn watch_hotplug(
    serial_filter: Option<String>,
    callback: impl Fn(Box<dyn DeviceRunner>) + Send + 'static,
) -> Result<()> {
    use futures::StreamExt;
    let mut watch = nusb::watch_devices()?;
    while let Some(event) = watch.next().await {
        if let nusb::hotplug::HotplugEvent::Connected(info) = event {
            let vid = info.vendor_id();
            let pid = info.product_id();
            if let Ok(Some(dev)) = try_usb_device(info, vid, pid) {
                if let Some(ref filter) = serial_filter {
                    if &dev.info().serial != filter {
                        continue;
                    }
                }
                callback(dev);
            }
        }
    }
    Ok(())
}
