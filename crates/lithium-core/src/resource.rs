//! Host capability and resource inspection.
//!
//! Reads Linux kernel interfaces directly. On other platforms, or when a file
//! is unavailable, the corresponding field is `None` rather than a fake value.

use std::path::Path;

/// Detected cgroup hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CgroupVersion {
    V1,
    V2,
    Unknown,
}

impl CgroupVersion {
    pub fn label(self) -> &'static str {
        match self {
            Self::V1 => "cgroup v1",
            Self::V2 => "cgroup v2",
            Self::Unknown => "unavailable",
        }
    }
}

/// Snapshot of host capabilities and metrics.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostSnapshot {
    pub hostname: Option<String>,
    pub os: Option<String>,
    pub kernel: Option<String>,
    pub arch: String,
    pub cgroup: Option<CgroupVersion>,
    pub total_memory_kb: Option<u64>,
    pub available_memory_kb: Option<u64>,
    pub memory_used_kb: Option<u64>,
    pub cpu_count: usize,
    pub load_average: Option<[f64; 3]>,
    pub uptime_secs: Option<u64>,
}

/// Detect the cgroup hierarchy in use on this host.
pub fn cgroup_version() -> CgroupVersion {
    if cfg!(not(target_os = "linux")) {
        return CgroupVersion::Unknown;
    }
    if Path::new("/sys/fs/cgroup/cgroup.controllers").exists() {
        return CgroupVersion::V2;
    }
    if Path::new("/sys/fs/cgroup/memory").exists() {
        return CgroupVersion::V1;
    }
    for line in read_trimmed("/proc/self/cgroup")
        .unwrap_or_default()
        .lines()
    {
        if line.starts_with("0::") {
            return CgroupVersion::V2;
        }
    }
    CgroupVersion::Unknown
}

/// Read available memory in MiB from `/proc/meminfo`.
pub fn available_memory_mb() -> Option<u64> {
    let text = read_trimmed("/proc/meminfo")?;
    let line = text.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let kb = line.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    Some(kb / 1024)
}

/// Free disk space in MiB for the filesystem that contains `path`.
pub fn free_disk_mb(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
        let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `c_path` is a valid NUL-terminated string and `stat` is writable.
        let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
        if rc != 0 {
            return None;
        }
        let bytes = stat.f_bavail as u128 * stat.f_frsize as u128;
        Some((bytes / (1024 * 1024)) as u64)
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Total and available host memory in MiB.
pub fn memory_mb() -> (Option<u64>, Option<u64>) {
    let Some(text) = read_trimmed("/proc/meminfo") else {
        return (None, None);
    };
    let parse = |key: &str| -> Option<u64> {
        let line = text.lines().find(|l| l.starts_with(key))?;
        let kb = line.split_whitespace().nth(1)?.parse::<u64>().ok()?;
        Some(kb / 1024)
    };
    (parse("MemTotal:"), parse("MemAvailable:"))
}

/// Take a snapshot of host capabilities and metrics.
pub fn host_snapshot() -> HostSnapshot {
    let (total_memory_kb, available_memory_kb) = read_meminfo_kb();
    let memory_used_kb = match (total_memory_kb, available_memory_kb) {
        (Some(t), Some(a)) => Some(t.saturating_sub(a)),
        _ => None,
    };
    HostSnapshot {
        hostname: read_trimmed("/proc/sys/kernel/hostname")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        os: read_os_name(),
        kernel: read_trimmed("/proc/sys/kernel/osrelease")
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
        arch: std::env::consts::ARCH.to_string(),
        cgroup: Some(cgroup_version()),
        total_memory_kb,
        available_memory_kb,
        memory_used_kb,
        cpu_count: std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
        load_average: read_load_average(),
        uptime_secs: read_trimmed("/proc/uptime")
            .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
            .map(|v| v as u64),
    }
}

fn read_meminfo_kb() -> (Option<u64>, Option<u64>) {
    let Some(text) = read_trimmed("/proc/meminfo") else {
        return (None, None);
    };
    let parse = |key: &str| -> Option<u64> {
        let line = text.lines().find(|l| l.starts_with(key))?;
        line.split_whitespace().nth(1)?.parse::<u64>().ok()
    };
    (parse("MemTotal:"), parse("MemAvailable:"))
}

fn read_os_name() -> Option<String> {
    let text = std::fs::read_to_string("/etc/os-release").ok()?;
    let mut name = None;
    let mut version = None;
    for line in text.lines() {
        let mut parts = line.splitn(2, '=');
        let key = parts.next()?;
        let value = parts.next().unwrap_or_default().trim_matches('"');
        match key {
            "NAME" => name = Some(value.to_string()),
            "VERSION_ID" => version = Some(value.to_string()),
            _ => {}
        }
    }
    match (name, version) {
        (Some(n), Some(v)) => Some(format!("{n} {v}")),
        (Some(n), None) => Some(n),
        _ => None,
    }
}

fn read_load_average() -> Option<[f64; 3]> {
    let text = read_trimmed("/proc/loadavg")?;
    let mut fields = text.split_whitespace();
    let a = fields.next()?.parse::<f64>().ok()?;
    let b = fields.next()?.parse::<f64>().ok()?;
    let c = fields.next()?.parse::<f64>().ok()?;
    Some([a, b, c])
}

fn read_trimmed(path: &str) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Format a systemd `CPUQuota` value for a percentage of one core.
pub fn systemd_cpu_quota(percent: u32) -> String {
    format!("{percent}%")
}

/// Convert a MiB value to a systemd byte size string.
pub fn systemd_memory(megabytes: u64) -> String {
    format!("{megabytes}M")
}

/// Clamp a CPU weight into the systemd accepted range.
pub fn clamp_cpu_weight(weight: u32) -> u32 {
    weight.clamp(1, 10000)
}

/// Parse the size field of a cgroup memory file (bytes) to MiB.
pub fn bytes_to_mb(bytes: u64) -> u64 {
    bytes / 1024 / 1024
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_systemd_values() {
        assert_eq!(systemd_cpu_quota(150), "150%");
        assert_eq!(systemd_memory(512), "512M");
        assert_eq!(clamp_cpu_weight(0), 1);
        assert_eq!(clamp_cpu_weight(50000), 10000);
        assert_eq!(bytes_to_mb(3 * 1024 * 1024), 3);
    }

    #[test]
    fn snapshot_has_sane_fields() {
        let snap = host_snapshot();
        assert!(!snap.arch.is_empty());
        assert!(snap.cpu_count >= 1);
        if let (Some(total), Some(avail)) = (snap.total_memory_kb, snap.available_memory_kb) {
            assert!(avail <= total);
        }
    }

    #[test]
    fn cgroup_detection_does_not_panic() {
        let _ = cgroup_version();
    }
}
