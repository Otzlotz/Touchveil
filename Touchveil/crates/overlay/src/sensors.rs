//! Built-in sources of graph widgets: CPU, memory, temperatures, GPU, network and disk,
//! read from /proc and /sys (no commands, no extra dependencies).
//!
//! Sources that count up (CPU time, bytes) give a value only from their second sample:
//! the change since the one before, per second or as a share.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// What a built-in source measures, as written in the config (`source = "..."`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// `cpu`: busy share of all cores in %, `cpu:N`: of core N.
    Cpu(Option<u32>),
    /// `mem`: memory in use (without caches) in %.
    Mem,
    /// `swap`: swap in use in %.
    Swap,
    /// `temp`: hottest CPU sensor in °C; `temp:NAME`: hottest sensor of hwmon NAME
    /// (e.g. amdgpu, nvme, k10temp).
    Temp(Option<String>),
    /// `gpu`: busy share of the first GPU that reports it (amdgpu) in %.
    Gpu,
    /// `gpu-mem`: video memory in use in % (amdgpu).
    GpuMem,
    /// `net:rx[:IFACE]`, `net:tx[:IFACE]`: received / sent KB/s, of one interface or of
    /// all but loopback.
    Net { tx: bool, iface: Option<String> },
    /// `disk:read`, `disk:write`: MB/s of all disks.
    Disk { write: bool },
}

/// hwmon drivers of CPUs, for `temp` without a name.
const CPU_SENSORS: &[&str] = &["k10temp", "coretemp", "zenpower", "cpu_thermal", "acpitz"];

impl Source {
    pub fn parse(s: &str) -> Result<Self, String> {
        let s = s.trim();
        let (head, rest) = s.split_once(':').map_or((s, None), |(h, r)| (h, Some(r)));
        let name = |r: Option<&str>| r.filter(|r| !r.is_empty()).map(str::to_string);
        Ok(match (head, rest) {
            ("cpu", None) => Source::Cpu(None),
            ("cpu", Some(n)) => {
                Source::Cpu(Some(n.parse().map_err(|_| {
                    format!("source \"{s}\": cpu:N needs a core number")
                })?))
            }
            ("mem", None) => Source::Mem,
            ("swap", None) => Source::Swap,
            ("temp", r) => Source::Temp(name(r)),
            ("gpu", None) => Source::Gpu,
            ("gpu-mem", None) => Source::GpuMem,
            ("net", Some(r)) => {
                let (dir, iface) = r.split_once(':').map_or((r, None), |(d, i)| (d, Some(i)));
                let tx = match dir {
                    "rx" => false,
                    "tx" => true,
                    _ => return Err(format!("source \"{s}\": net:rx or net:tx")),
                };
                Source::Net {
                    tx,
                    iface: name(iface),
                }
            }
            ("disk", Some("read")) => Source::Disk { write: false },
            ("disk", Some("write")) => Source::Disk { write: true },
            _ => {
                return Err(format!(
                    "unknown source \"{s}\" (cpu, cpu:N, mem, swap, temp, temp:NAME, gpu, \
                     gpu-mem, net:rx, net:tx, disk:read, disk:write)"
                ))
            }
        })
    }

    /// Unit of the values.
    pub fn unit(&self) -> &'static str {
        match self {
            Source::Cpu(_) | Source::Mem | Source::Swap | Source::Gpu | Source::GpuMem => "%",
            Source::Temp(_) => "°C",
            Source::Net { .. } => "KB/s",
            Source::Disk { .. } => "MB/s",
        }
    }

    pub fn is_percent(&self) -> bool {
        self.unit() == "%"
    }
}

/// Reads one source again and again; keeps the counters of the last sample.
pub struct Probe {
    source: Source,
    root: PathBuf,
    /// Counters of the last sample and when it was taken.
    last: Option<(Instant, Vec<f64>)>,
}

impl Probe {
    pub fn new(source: Source) -> Self {
        Self::with_root(source, PathBuf::from("/"))
    }

    /// Reads /proc and /sys below `root` (tests).
    pub fn with_root(source: Source, root: PathBuf) -> Self {
        Self {
            source,
            root,
            last: None,
        }
    }

    /// The value now; `None` if the source cannot be read (or for a counting source,
    /// on its first sample).
    pub fn sample(&mut self, now: Instant) -> Option<f64> {
        let r = &self.root;
        match &self.source {
            Source::Mem => {
                let m = meminfo(r)?;
                let total = m.total?;
                Some(100.0 * (1.0 - m.available? / total.max(1.0)))
            }
            Source::Swap => {
                let m = meminfo(r)?;
                let total = m.swap_total?;
                if total <= 0.0 {
                    return Some(0.0);
                }
                Some(100.0 * (1.0 - m.swap_free? / total))
            }
            Source::Temp(name) => temperature(r, name.as_deref()),
            Source::Gpu => gpu_file(r, "gpu_busy_percent"),
            Source::GpuMem => {
                let used = gpu_file(r, "mem_info_vram_used")?;
                let total = gpu_file(r, "mem_info_vram_total")?;
                (total > 0.0).then_some(100.0 * used / total)
            }
            Source::Cpu(core) => {
                let now_counts = cpu_times(r, *core)?;
                let last = self.last.replace((now, now_counts.clone()));
                let (_, before) = last?;
                // [busy, total]
                let busy = now_counts[0] - before[0];
                let total = now_counts[1] - before[1];
                (total > 0.0).then(|| (100.0 * busy / total).clamp(0.0, 100.0))
            }
            Source::Net { tx, iface } => {
                let bytes = net_bytes(r, *tx, iface.as_deref())?;
                self.rate(now, bytes, 1e3)
            }
            Source::Disk { write } => {
                let bytes = disk_bytes(r, *write)?;
                self.rate(now, bytes, 1e6)
            }
        }
    }

    /// Change of a counter per second since the last sample, divided by `per`.
    fn rate(&mut self, now: Instant, count: f64, per: f64) -> Option<f64> {
        let (t, before) = self.last.replace((now, vec![count]))?;
        let dt = now.duration_since(t).as_secs_f64();
        // A counter that went back (interface gone and back): no value this time.
        (dt > 0.0 && count >= before[0]).then(|| (count - before[0]) / dt / per)
    }
}

fn read(root: &Path, path: &str) -> Option<String> {
    fs::read_to_string(root.join(path.trim_start_matches('/'))).ok()
}

/// [busy, total] jiffies of all cores (`core` None) or of one.
fn cpu_times(root: &Path, core: Option<u32>) -> Option<Vec<f64>> {
    let stat = read(root, "proc/stat")?;
    let want = match core {
        None => "cpu".to_string(),
        Some(n) => format!("cpu{n}"),
    };
    let line = stat
        .lines()
        .find(|l| l.split_whitespace().next() == Some(want.as_str()))?;
    let v: Vec<f64> = line
        .split_whitespace()
        .skip(1)
        .take(8) // user nice system idle iowait irq softirq steal
        .filter_map(|x| x.parse().ok())
        .collect();
    if v.len() < 4 {
        return None;
    }
    let total: f64 = v.iter().sum();
    let idle = v[3] + v.get(4).copied().unwrap_or(0.0);
    Some(vec![total - idle, total])
}

struct MemInfo {
    total: Option<f64>,
    available: Option<f64>,
    swap_total: Option<f64>,
    swap_free: Option<f64>,
}

fn meminfo(root: &Path) -> Option<MemInfo> {
    let text = read(root, "proc/meminfo")?;
    let get = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next()?.parse::<f64>().ok())
    };
    Some(MemInfo {
        total: get("MemTotal"),
        available: get("MemAvailable"),
        swap_total: get("SwapTotal"),
        swap_free: get("SwapFree"),
    })
}

/// Directories of /sys/class/<class>, sorted by name.
fn class_dirs(root: &Path, class: &str) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = fs::read_dir(root.join("sys/class").join(class))
        .map(|d| d.flatten().map(|e| e.path()).collect())
        .unwrap_or_default();
    dirs.sort();
    dirs
}

/// Hottest `temp*_input` of the hwmon devices called `name`, or of the CPU sensors.
fn temperature(root: &Path, name: Option<&str>) -> Option<f64> {
    let mut best: Option<f64> = None;
    for dir in class_dirs(root, "hwmon") {
        let Ok(dev) = fs::read_to_string(dir.join("name")) else {
            continue;
        };
        let dev = dev.trim();
        let wanted = match name {
            Some(n) => dev == n,
            None => CPU_SENSORS.contains(&dev),
        };
        if !wanted {
            continue;
        }
        let Ok(files) = fs::read_dir(&dir) else {
            continue;
        };
        for f in files.flatten() {
            let file = f.file_name();
            let file = file.to_string_lossy();
            if file.starts_with("temp") && file.ends_with("_input") {
                if let Some(v) = fs::read_to_string(f.path())
                    .ok()
                    .and_then(|s| s.trim().parse::<f64>().ok())
                {
                    let c = v / 1000.0;
                    best = Some(best.map_or(c, |b| b.max(c)));
                }
            }
        }
    }
    best
}

/// A number from the first GPU (card0, card1, …) that has `file` in its device folder.
fn gpu_file(root: &Path, file: &str) -> Option<f64> {
    class_dirs(root, "drm")
        .into_iter()
        .filter(|d| {
            d.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("card") && !n.contains('-'))
        })
        .find_map(|d| {
            fs::read_to_string(d.join("device").join(file))
                .ok()?
                .trim()
                .parse()
                .ok()
        })
}

/// Bytes received or sent so far by `iface`, or by all interfaces but loopback.
fn net_bytes(root: &Path, tx: bool, iface: Option<&str>) -> Option<f64> {
    let file = if tx { "tx_bytes" } else { "rx_bytes" };
    let read_one = |dir: &Path| -> Option<f64> {
        fs::read_to_string(dir.join("statistics").join(file))
            .ok()?
            .trim()
            .parse()
            .ok()
    };
    match iface {
        Some(i) => read_one(&root.join("sys/class/net").join(i)),
        None => {
            let dirs = class_dirs(root, "net");
            let mut sum = None;
            for d in dirs.iter().filter(|d| !d.ends_with("lo")) {
                if let Some(v) = read_one(d) {
                    sum = Some(sum.unwrap_or(0.0) + v);
                }
            }
            sum
        }
    }
}

/// Bytes read or written so far by all whole disks (not partitions, loop or RAM disks).
fn disk_bytes(root: &Path, write: bool) -> Option<f64> {
    let stats = read(root, "proc/diskstats")?;
    let mut sum = 0.0;
    for l in stats.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 10 {
            continue;
        }
        let name = f[2];
        let skip = name.starts_with("loop") || name.starts_with("ram") || name.starts_with("zram");
        // Whole disks have a folder in /sys/block; partitions do not.
        if skip || !root.join("sys/block").join(name).exists() {
            continue;
        }
        let sectors: f64 = f[if write { 9 } else { 5 }].parse().unwrap_or(0.0);
        sum += sectors * 512.0;
    }
    Some(sum)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A fake root with /proc and /sys files.
    struct Root(PathBuf);

    impl Root {
        fn new(name: &str) -> Self {
            let p = std::env::temp_dir()
                .join(format!("touchveil-sensors-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Root(p)
        }
        fn write(&self, path: &str, text: &str) {
            let p = self.0.join(path);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, text).unwrap();
        }
        fn probe(&self, s: &str) -> Probe {
            Probe::with_root(Source::parse(s).unwrap(), self.0.clone())
        }
    }

    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parses_sources() {
        assert_eq!(Source::parse("cpu"), Ok(Source::Cpu(None)));
        assert_eq!(Source::parse(" cpu:3 "), Ok(Source::Cpu(Some(3))));
        assert_eq!(
            Source::parse("temp:amdgpu"),
            Ok(Source::Temp(Some("amdgpu".into())))
        );
        assert_eq!(Source::parse("temp"), Ok(Source::Temp(None)));
        assert_eq!(
            Source::parse("net:tx:eth0"),
            Ok(Source::Net {
                tx: true,
                iface: Some("eth0".into())
            })
        );
        assert_eq!(
            Source::parse("net:rx"),
            Ok(Source::Net {
                tx: false,
                iface: None
            })
        );
        assert_eq!(
            Source::parse("disk:write"),
            Ok(Source::Disk { write: true })
        );
        for bad in ["cpux", "cpu:a", "net", "net:up", "disk", "mem:1", ""] {
            assert!(Source::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(Source::parse("temp").unwrap().unit(), "°C");
        assert!(Source::parse("gpu-mem").unwrap().is_percent());
    }

    #[test]
    fn cpu_share_between_two_samples() {
        let r = Root::new("cpu");
        r.write(
            "proc/stat",
            "cpu  100 0 100 700 100 0 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0 0 0\n",
        );
        let mut all = r.probe("cpu");
        let mut core = r.probe("cpu:0");
        let t = Instant::now();
        assert_eq!(all.sample(t), None);
        assert_eq!(core.sample(t), None);
        // 200 busy of 1000 more jiffies (idle + iowait count as idle).
        r.write(
            "proc/stat",
            "cpu  250 0 150 1450 150 0 0 0 0 0\ncpu0 150 0 50 500 0 0 0 0 0 0\n",
        );
        let t = t + Duration::from_secs(1);
        assert_eq!(all.sample(t), Some(20.0));
        assert_eq!(core.sample(t), Some(50.0));
        assert_eq!(r.probe("cpu:7").sample(t), None);
    }

    #[test]
    fn memory_and_swap() {
        let r = Root::new("mem");
        r.write(
            "proc/meminfo",
            "MemTotal:       16000000 kB\nMemFree:  1000 kB\nMemAvailable:    4000000 kB\n\
             SwapTotal:       2000000 kB\nSwapFree:        1500000 kB\n",
        );
        let t = Instant::now();
        assert_eq!(r.probe("mem").sample(t), Some(75.0));
        assert_eq!(r.probe("swap").sample(t), Some(25.0));
        r.write(
            "proc/meminfo",
            "MemTotal: 100 kB\nMemAvailable: 100 kB\nSwapTotal: 0 kB\n",
        );
        assert_eq!(r.probe("swap").sample(t), Some(0.0));
    }

    #[test]
    fn temperatures_by_sensor() {
        let r = Root::new("temp");
        r.write("sys/class/hwmon/hwmon0/name", "nvme\n");
        r.write("sys/class/hwmon/hwmon0/temp1_input", "41850\n");
        r.write("sys/class/hwmon/hwmon1/name", "k10temp\n");
        r.write("sys/class/hwmon/hwmon1/temp1_input", "55250\n");
        r.write("sys/class/hwmon/hwmon1/temp3_input", "61000\n");
        r.write("sys/class/hwmon/hwmon1/temp1_label", "Tctl\n");
        let t = Instant::now();
        assert_eq!(r.probe("temp").sample(t), Some(61.0));
        assert_eq!(r.probe("temp:nvme").sample(t), Some(41.85));
        assert_eq!(r.probe("temp:amdgpu").sample(t), None);
    }

    #[test]
    fn gpu_from_sysfs() {
        let r = Root::new("gpu");
        r.write("sys/class/drm/card0-DP-1/status", "connected\n");
        r.write("sys/class/drm/card1/device/gpu_busy_percent", "37\n");
        r.write(
            "sys/class/drm/card1/device/mem_info_vram_used",
            "2147483648\n",
        );
        r.write(
            "sys/class/drm/card1/device/mem_info_vram_total",
            "8589934592\n",
        );
        let t = Instant::now();
        assert_eq!(r.probe("gpu").sample(t), Some(37.0));
        assert_eq!(r.probe("gpu-mem").sample(t), Some(25.0));
    }

    #[test]
    fn network_and_disk_rates() {
        let r = Root::new("rates");
        r.write("sys/class/net/lo/statistics/rx_bytes", "999999\n");
        r.write("sys/class/net/eth0/statistics/rx_bytes", "1000\n");
        r.write("sys/class/net/wlan0/statistics/rx_bytes", "500\n");
        r.write(
            "proc/diskstats",
            "   8       0 sda 10 0 2000 0 5 0 4000 0 0 0 0\n   8       1 sda1 10 0 2000 0 5 0 4000 0\n   7 0 loop0 1 0 100 0 1 0 100 0\n",
        );
        r.write("sys/block/sda/size", "1\n");
        let mut all = r.probe("net:rx");
        let mut eth = r.probe("net:rx:eth0");
        let mut read = r.probe("disk:read");
        let mut write = r.probe("disk:write");
        let t = Instant::now();
        for p in [&mut all, &mut eth, &mut read, &mut write] {
            assert_eq!(p.sample(t), None);
        }
        r.write("sys/class/net/eth0/statistics/rx_bytes", "5000\n");
        r.write("sys/class/net/wlan0/statistics/rx_bytes", "2500\n");
        r.write(
            "proc/diskstats",
            "   8       0 sda 10 0 6000 0 5 0 4000 0 0 0 0\n   8       1 sda1 10 0 6000 0 5 0 4000 0\n",
        );
        let t = t + Duration::from_secs(2);
        // (4000 + 2000) bytes in 2 s = 3 KB/s; lo is left out.
        assert_eq!(all.sample(t), Some(3.0));
        assert_eq!(eth.sample(t), Some(2.0));
        // 4000 more sectors of 512 bytes in 2 s; only sda, not its partition.
        assert_eq!(read.sample(t), Some(4000.0 * 512.0 / 2.0 / 1e6));
        assert_eq!(write.sample(t), Some(0.0));
    }
}
