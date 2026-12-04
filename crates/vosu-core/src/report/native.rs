#[cfg(target_os = "linux")]
use std::{fs, path::Path};

use super::{DeviceType, GraphicsAdapter, GraphicsDeviceType, MachineData};

pub(super) fn nonempty_or_unknown(value: String) -> String {
    if value.trim().is_empty() {
        "Unknown".into()
    } else {
        value
    }
}

#[cfg(not(windows))]
pub(super) fn enumerate_graphics_adapters() -> Vec<GraphicsAdapter> {
    #[cfg(target_os = "linux")]
    {
        linux_graphics_adapters()
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        vec![GraphicsAdapter {
            name: "Unavailable (native display adapter probe unsupported)".into(),
            device_type: GraphicsDeviceType::Other,
        }]
    }
}

#[cfg(target_os = "linux")]
fn linux_graphics_adapters() -> Vec<GraphicsAdapter> {
    let Ok(entries) = fs::read_dir("/sys/class/drm") else {
        return vec![unavailable_adapter("sysfs unavailable")];
    };
    let mut adapters = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.strip_prefix("card").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit())
            })
        })
        .map(|entry| {
            let card = entry.file_name().to_string_lossy().into_owned();
            let device = entry.path().join("device");
            let product = fs::read_to_string(device.join("product_name"))
                .ok()
                .map(|name| name.trim().to_owned())
                .filter(|name| !name.is_empty());
            let vendor = fs::read_to_string(device.join("vendor")).ok();
            let id = fs::read_to_string(device.join("device")).ok();
            let driver = fs::read_link(device.join("driver")).ok().and_then(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            });
            let mut details = Vec::new();
            if let Some(vendor) = vendor {
                details.push(format!("vendor {}", vendor.trim()));
            }
            if let Some(id) = id {
                details.push(format!("device {}", id.trim()));
            }
            if let Some(driver) = driver {
                details.push(format!("driver {driver}"));
            }
            let name = match product {
                Some(product) if details.is_empty() => product,
                Some(product) => format!("{product} ({})", details.join(", ")),
                None if details.is_empty() => {
                    format!("Linux display adapter {card} (metadata unavailable)")
                }
                None => format!("Linux display adapter {card} ({})", details.join(", ")),
            };
            GraphicsAdapter {
                name,
                device_type: GraphicsDeviceType::Other,
            }
        })
        .collect::<Vec<_>>();
    adapters.sort_by(|left, right| left.name.cmp(&right.name));
    if adapters.is_empty() {
        adapters.push(unavailable_adapter("no display adapters detected"));
    }
    adapters
}

#[cfg(target_os = "linux")]
fn unavailable_adapter(reason: &str) -> GraphicsAdapter {
    GraphicsAdapter {
        name: format!("Unavailable ({reason})"),
        device_type: GraphicsDeviceType::Other,
    }
}

#[cold]
#[inline(never)]
pub(super) fn native_machine_base() -> MachineData {
    #[cfg(target_os = "linux")]
    let os = linux_os_name();
    #[cfg(not(target_os = "linux"))]
    let os = sysinfo::System::long_os_version()
        .or_else(sysinfo::System::name)
        .unwrap_or_else(|| "Unknown".into());
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let cpu = linux_cpu_brand();
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    let cpu = {
        // In particular, ARM /proc/cpuinfo may list only numeric implementer
        // and part IDs. Keep sysinfo's CPU-name lookup on those targets.
        let mut system = sysinfo::System::new();
        system.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
        system
            .cpus()
            .first()
            .map(|cpu| cpu.brand().trim())
            .filter(|brand| !brand.is_empty())
            .unwrap_or("Unknown")
            .to_owned()
    };
    let data = MachineData {
        system_type: native_device_type(),
        os,
        arch: std::env::consts::ARCH.into(),
        cpu,
        adapters: Vec::new(),
        fallback_gpu_names: Vec::new(),
    };
    #[cfg(windows)]
    {
        let (system_type, fallback_gpu_names) = windows_wmi_hardware();
        let adapters = if fallback_gpu_names.is_empty() {
            vec![GraphicsAdapter {
                name: "Unavailable (WMI returned no display adapters)".into(),
                device_type: GraphicsDeviceType::Other,
            }]
        } else {
            fallback_gpu_names
                .iter()
                .cloned()
                .map(|name| GraphicsAdapter {
                    name,
                    device_type: GraphicsDeviceType::Other,
                })
                .collect()
        };
        MachineData {
            system_type,
            adapters,
            fallback_gpu_names,
            ..data
        }
    }
    #[cfg(not(windows))]
    data
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn linux_cpu_brand() -> String {
    fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|text| parse_cpuinfo_brand(&text))
        .unwrap_or_else(|| "Unknown".into())
}

#[cfg(all(target_os = "linux", any(target_arch = "x86_64", test)))]
fn parse_cpuinfo_brand(text: &str) -> Option<String> {
    let mut fallback = None;
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        match key.trim() {
            "model name" => return Some(value.to_owned()),
            "Hardware" | "Processor" | "cpu model" if fallback.is_none() => {
                fallback = Some(value.to_owned());
            }
            _ => {}
        }
    }
    fallback
}

#[cfg(target_os = "linux")]
fn linux_os_name() -> String {
    let release = fs::read_to_string("/etc/os-release").unwrap_or_default();
    linux_os_description(&release, || {
        fs::read_to_string("/etc/lsb-release").unwrap_or_default()
    })
}

#[cfg(target_os = "linux")]
fn linux_os_description(release: &str, lsb_release: impl FnOnce() -> String) -> String {
    let (mut name, mut version) = parse_release_fields(release, "NAME", "VERSION_ID");
    if name.is_none() || version.is_none() {
        let (lsb_name, lsb_version) =
            parse_release_fields(&lsb_release(), "DISTRIB_ID", "DISTRIB_RELEASE");
        name = name.or(lsb_name);
        version = version.or(lsb_version);
    }
    match (name, version) {
        (name, Some(version)) => {
            format!("Linux ({} {version})", name.as_deref().unwrap_or("unknown"))
        }
        (Some(name), None) => format!("Linux ({name})"),
        (None, None) => "Linux".into(),
    }
}

#[cfg(target_os = "linux")]
fn parse_release_fields(
    text: &str,
    name_key: &str,
    version_key: &str,
) -> (Option<String>, Option<String>) {
    let mut name = None;
    let mut version = None;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, raw_value)) = trimmed.split_once('=') else {
            continue;
        };
        let field = match key.trim() {
            key if key == name_key => &mut name,
            key if key == version_key => &mut version,
            _ => continue,
        };
        let value = unquote_os_release_value(raw_value.trim());
        if !value.is_empty() {
            *field = Some(value);
        }
    }
    (name, version)
}

#[cfg(target_os = "linux")]
fn unquote_os_release_value(raw: &str) -> String {
    let inner = if (raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2)
        || (raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2)
    {
        &raw[1..raw.len() - 1]
    } else {
        return raw.to_owned();
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\'
            && let Some(escaped) = chars.next()
        {
            out.push(escaped);
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn native_device_type() -> DeviceType {
    classify_linux_device(
        Path::new("/sys/class/power_supply"),
        &[
            Path::new("/sys/class/dmi/id/chassis_type"),
            Path::new("/sys/devices/virtual/dmi/id/chassis_type"),
        ],
    )
}

#[cfg(not(target_os = "linux"))]
fn native_device_type() -> DeviceType {
    DeviceType::Unknown
}

#[cfg(target_os = "linux")]
pub(super) fn classify_linux_device(power_supply: &Path, chassis_paths: &[&Path]) -> DeviceType {
    if fs::read_dir(power_supply)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .any(|entry| entry.file_name().to_string_lossy().starts_with("BAT"))
    {
        return DeviceType::Laptop;
    }
    let chassis = chassis_paths
        .iter()
        .find_map(|path| fs::read_to_string(path).ok())
        .and_then(|value| value.trim().parse::<u8>().ok());
    match chassis {
        Some(8 | 9 | 10 | 11 | 14 | 30 | 31 | 32) => DeviceType::Laptop,
        Some(3 | 4 | 5 | 6 | 7 | 13 | 15 | 16 | 17 | 23 | 24 | 35 | 36) => DeviceType::Desktop,
        _ => DeviceType::Unknown,
    }
}

#[cfg(windows)]
fn windows_wmi_hardware() -> (DeviceType, Vec<String>) {
    use serde::Deserialize;
    use wmi::WMIConnection;

    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Enclosure {
        chassis_types: Option<Vec<i32>>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Battery {
        #[serde(rename = "Name")]
        _name: Option<String>,
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct VideoController {
        name: Option<String>,
    }

    let result = (|| -> Result<_, Box<dyn std::error::Error>> {
        let connection = WMIConnection::new()?;
        let enclosures: Vec<Enclosure> =
            connection.raw_query("SELECT ChassisTypes FROM Win32_SystemEnclosure")?;
        let batteries: Vec<Battery> = connection.raw_query("SELECT Name FROM Win32_Battery")?;
        let videos: Vec<VideoController> =
            connection.raw_query("SELECT Name FROM Win32_VideoController")?;
        let laptop_chassis = enclosures
            .iter()
            .flat_map(|item| item.chassis_types.iter().flatten())
            .any(|kind| matches!(kind, 8 | 9 | 10 | 11 | 14 | 30 | 31 | 32));
        let device = if !batteries.is_empty() || laptop_chassis {
            DeviceType::Laptop
        } else if enclosures.is_empty() {
            DeviceType::Unknown
        } else {
            DeviceType::Desktop
        };
        let gpu_names = videos.into_iter().filter_map(|video| video.name).collect();
        Ok((device, gpu_names))
    })();
    result.unwrap_or((DeviceType::Unknown, Vec::new()))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{linux_os_description, parse_cpuinfo_brand};

    #[test]
    fn parses_linux_cpuinfo_brand() {
        let cpuinfo = "processor\t: 0\nmodel name\t: AMD Ryzen 9 9950X3D 16-Core Processor\n";
        assert_eq!(
            parse_cpuinfo_brand(cpuinfo).as_deref(),
            Some("AMD Ryzen 9 9950X3D 16-Core Processor")
        );
        assert_eq!(
            parse_cpuinfo_brand("Hardware\t: BCM2835\n").as_deref(),
            Some("BCM2835")
        );
        assert_eq!(parse_cpuinfo_brand("processor\t: 0\n"), None);
    }

    #[test]
    fn linux_os_description_matches_report_format_with_lsb_fallback() {
        assert_eq!(
            linux_os_description(
                "NAME=\"CachyOS Linux\"\nPRETTY_NAME=\"CachyOS\"\n",
                String::new
            ),
            "Linux (CachyOS Linux)"
        );
        assert_eq!(
            linux_os_description("NAME=\"Ubuntu\"\nVERSION_ID=\"24.04\"\n", || {
                panic!("complete os-release must not read the fallback")
            }),
            "Linux (Ubuntu 24.04)"
        );
        assert_eq!(
            linux_os_description("NAME=\"Foo \\\"Bar\\\"\"\n", || {
                "DISTRIB_ID=Ignored\nDISTRIB_RELEASE=42\n".into()
            }),
            "Linux (Foo \"Bar\" 42)"
        );
        assert_eq!(
            linux_os_description("", || "DISTRIB_ID=Ubuntu\nDISTRIB_RELEASE=24.04".into()),
            "Linux (Ubuntu 24.04)"
        );
        assert_eq!(
            linux_os_description("VERSION_ID=42", String::new),
            "Linux (unknown 42)"
        );
        assert_eq!(linux_os_description("", String::new), "Linux");
    }
}
