//! B05 monitoring: fixed read-only command constants, parsers, diffing and
//! scheduling helpers. All network execution lives in ssh.rs on independent
//! SSH exec channels; this module never sends commands to a terminal channel.

use crate::m1::errors::sanitize_text;
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const FAST_INTERVAL_MS: u64 = 3_000;
pub const DETAIL_INTERVAL_MS: u64 = 5_000;
pub const SLOW_INTERVAL_MS: u64 = 30_000;
pub const MONITOR_TIMEOUT_MS: u64 = 8_000;
pub const MONITOR_MAX_OUTPUT: usize = 256 * 1024;
pub const MONITOR_MAX_STDERR: usize = 64 * 1024;
pub const SIGNAL_TIMEOUT_MS: u64 = 8_000;
pub const STATS_TIMEOUT_MS: u64 = 10_000;
pub const LOG_MAX_LINES: usize = 400;
pub const LOG_MAX_BYTES: usize = 128 * 1024;
pub const MAX_ACTIVE_LOGS: usize = 2;
pub const BACKOFF_CAP_MS: u64 = 60_000;
pub const FIRST_SAMPLE_DELAY_MS: u64 = 1_200;

pub const CMD_FAST: &str = r##"LC_ALL=C; export LC_ALL
echo '#TP_STAT'; cat /proc/stat 2>/dev/null || echo '!MISS:/proc/stat'
echo '#TP_MEM'; cat /proc/meminfo 2>/dev/null || echo '!MISS:/proc/meminfo'
echo '#TP_NET'; cat /proc/net/dev 2>/dev/null || echo '!MISS:/proc/net/dev'
echo '#TP_UPTIME'; cat /proc/uptime 2>/dev/null || echo '!MISS:/proc/uptime'
echo '#TP_BOOT'; cat /proc/sys/kernel/random/boot_id 2>/dev/null || echo '!MISS:boot_id'
echo '#TP_LOAD'; cat /proc/loadavg 2>/dev/null || echo '!MISS:/proc/loadavg'
echo '#TP_CLK'; getconf CLK_TCK 2>/dev/null || echo 100
echo '#TP_END'"##;

pub const CMD_PROCESSES: &str = r##"LC_ALL=C; export LC_ALL
echo '#TP_PS_BEGIN'
for d in /proc/[0-9]*; do
  [ -r "$d/stat" ] || continue
  pid=${d#/proc/}
  printf 'S\t%s\t' "$pid"; tr '\n\r\t' '   ' < "$d/stat" 2>/dev/null; echo
  uid=$(awk '/^Uid:/ {print $2; exit}' "$d/status" 2>/dev/null)
  printf 'U\t%s\t%s\n' "$pid" "${uid:-}"
  cmd=$(tr '\000\r\n\t' '    ' < "$d/cmdline" 2>/dev/null | cut -c 1-300)
  [ -n "$cmd" ] || cmd=$(awk '/^Name:/ {print $2; exit}' "$d/status" 2>/dev/null)
  printf 'C\t%s\t%s\n' "$pid" "$cmd"
done
echo '#TP_PS_END'"##;

pub const CMD_SYSTEM: &str = r##"LC_ALL=C; export LC_ALL
echo '#TP_UNAME'; uname -srm 2>/dev/null || echo '!MISS:uname'
echo '#TP_HOST'; hostname 2>/dev/null || echo '!MISS:hostname'
echo '#TP_OS'; cat /etc/os-release 2>/dev/null || echo '!MISS:/etc/os-release'
echo '#TP_BOOT'; cat /proc/sys/kernel/random/boot_id 2>/dev/null || echo '!MISS:boot_id'
echo '#TP_UPTIME'; cat /proc/uptime 2>/dev/null || echo '!MISS:/proc/uptime'
echo '#TP_DF'; df -Pk 2>/dev/null || echo '!MISS:df'
echo '#TP_SYSTEMD'
if [ -d /run/systemd/system ]; then
  echo 'TP_SYSTEMD=yes'
  if command -v systemctl >/dev/null 2>&1; then
    systemctl list-units --type=service --all --plain --no-legend --no-pager 2>&1
    echo "#TP_SYSTEMD_RC=$?"
  else
    echo 'TP_MISSING_SYSTEMCTL'
  fi
else
  echo 'TP_SYSTEMD=no'
fi
echo '#TP_END'"##;

pub const CMD_CONTAINERS: &str = r##"LC_ALL=C; export LC_ALL
echo '#TP_DOCKER_BEGIN'
if ! command -v docker >/dev/null 2>&1; then echo 'TP_MISSING_DOCKER'; echo '#TP_END'; exit 0; fi
ctx_host=$(docker context inspect --format '{{.Endpoints.docker.Host}}' 2>/dev/null)
printf 'TP_CONTEXT_HOST=%s\n' "$ctx_host"
case "$ctx_host" in
  unix://*|npipe://*|tcp://127.0.0.1:*|tcp://localhost:*) ;;
  '') echo 'TP_DOCKER_CONTEXT_UNKNOWN'; echo '#TP_END'; exit 0 ;;
  *) echo 'TP_DOCKER_REMOTE_CONTEXT'; echo '#TP_END'; exit 0 ;;
esac
docker container ls --no-trunc --format '{{.ID}}\t{{.Names}}\t{{.Image}}\t{{.State}}\t{{.Status}}\t{{.Ports}}' 2>&1
echo "#TP_DOCKER_LS_RC=$?"
echo '#TP_END'"##;

pub const CMD_DOCKER_STATS: &str = r##"LC_ALL=C; export LC_ALL
if ! command -v docker >/dev/null 2>&1; then echo 'TP_MISSING_DOCKER'; exit 0; fi
ctx_host=$(docker context inspect --format '{{.Endpoints.docker.Host}}' 2>/dev/null)
case "$ctx_host" in
  unix://*|npipe://*|tcp://127.0.0.1:*|tcp://localhost:*) ;;
  '') echo 'TP_DOCKER_CONTEXT_UNKNOWN'; exit 0 ;;
  *) echo 'TP_DOCKER_REMOTE_CONTEXT'; exit 0 ;;
esac
docker stats --no-stream --no-trunc --format '{{.ID}}\t{{.Name}}\t{{.CPUPerc}}\t{{.MemUsage}}\t{{.MemPerc}}\t{{.NetIO}}\t{{.BlockIO}}' 2>&1
echo "#TP_DOCKER_STATS_RC=$?""##;

pub const PY_SIGNAL_SCRIPT: &str = r##"import os,signal,sys
pid=int(sys.argv[1]); uid=int(sys.argv[2]); start=int(sys.argv[3]); boot=sys.argv[4]; sig=int(sys.argv[5])
try:
    with open("/proc/sys/kernel/random/boot_id") as f:
        cur=f.read().strip()
except Exception:
    print("TP_SIGNAL_ERROR boot_id_unreadable"); sys.exit(0)
if cur != boot:
    print("TP_SIGNAL_BOOT_CHANGED"); sys.exit(0)
if not hasattr(os,"pidfd_open") or not hasattr(signal,"pidfd_send_signal"):
    print("TP_SIGNAL_UNSUPPORTED"); sys.exit(0)
try:
    fd=os.pidfd_open(pid,0)
except ProcessLookupError:
    print("TP_SIGNAL_ALREADY_EXITED"); sys.exit(0)
except PermissionError:
    print("TP_SIGNAL_PERMISSION_DENIED"); sys.exit(0)
except Exception as e:
    print("TP_SIGNAL_ERROR pidfd_open:"+str(e)); sys.exit(0)
try:
    try:
        with open("/proc/%d/stat" % pid) as f:
            raw=f.read()
        end=raw.rfind(")")
        toks=raw[end+2:].split()
        cur_start=int(toks[19])
        with open("/proc/%d/status" % pid) as f:
            lines=f.readlines()
        cur_uid=-1
        for line in lines:
            if line.startswith("Uid:"):
                cur_uid=int(line.split()[1]); break
    except Exception:
        print("TP_SIGNAL_ALREADY_EXITED"); sys.exit(0)
    if cur_start != start or cur_uid != uid:
        print("TP_SIGNAL_IDENTITY_MISMATCH"); sys.exit(0)
    try:
        signal.pidfd_send_signal(fd,sig)
        print("TP_SIGNAL_SENT pidfd")
    except ProcessLookupError:
        print("TP_SIGNAL_ALREADY_EXITED")
    except PermissionError:
        print("TP_SIGNAL_PERMISSION_DENIED")
    except Exception as e:
        print("TP_SIGNAL_ERROR send:"+str(e))
finally:
    try:
        os.close(fd)
    except Exception:
        pass"##;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MonitorKind {
    Fast,
    Processes,
    System,
    Containers,
}

impl MonitorKind {
    pub fn label(self) -> &'static str {
        match self {
            MonitorKind::Fast => "CPU/内存/网卡",
            MonitorKind::Processes => "进程",
            MonitorKind::System => "磁盘/服务/静态信息",
            MonitorKind::Containers => "容器",
        }
    }
    pub fn base_interval_ms(self) -> u64 {
        match self {
            MonitorKind::Fast => FAST_INTERVAL_MS,
            MonitorKind::Processes | MonitorKind::Containers => DETAIL_INTERVAL_MS,
            MonitorKind::System => SLOW_INTERVAL_MS,
        }
    }
    pub fn command(self) -> &'static str {
        match self {
            MonitorKind::Fast => CMD_FAST,
            MonitorKind::Processes => CMD_PROCESSES,
            MonitorKind::System => CMD_SYSTEM,
            MonitorKind::Containers => CMD_CONTAINERS,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MonitorUpdateState {
    pub captured_at_ms: i64,
    pub ok: bool,
    pub error: Option<String>,
    pub degradations: Vec<String>,
    pub retry_after_ms: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct NetInterfaceRate {
    pub name: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_bps: Option<f64>,
    pub tx_bps: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct MonitorFastData {
    pub cpu_percent: Option<f32>,
    pub cpu_count: u32,
    pub cpu_waiting: bool,
    pub memory_total_kb: u64,
    pub memory_used_kb: u64,
    pub memory_percent: f32,
    pub load1: f32,
    pub load5: f32,
    pub load15: f32,
    pub uptime_secs: f64,
    pub boot_id: Option<String>,
    pub net: Vec<NetInterfaceRate>,
    pub net_rx_bps: Option<f64>,
    pub net_tx_bps: Option<f64>,
    pub net_waiting: bool,
    pub clk_tck: u64,
}

#[derive(Clone, Debug, Default)]
pub struct FastCounters {
    pub boot_id: String,
    pub uptime_secs: f64,
    pub cpu_total: u64,
    pub cpu_idle: u64,
    pub cpu_count: u32,
    pub memory_total_kb: u64,
    pub memory_used_kb: u64,
    pub memory_percent: f32,
    pub load1: f32,
    pub load5: f32,
    pub load15: f32,
    pub net: Vec<(String, u64, u64)>,
    pub clk_tck: u64,
}

#[derive(Clone, Debug, Default)]
pub struct MonitorProcess {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub uid: u32,
    pub state: String,
    pub start_ticks: u64,
    pub utime_ticks: u64,
    pub stime_ticks: u64,
    pub rss_pages: u64,
    pub cpu_single_percent: Option<f32>,
    pub args: String,
}

impl MonitorProcess {
    pub fn total_ticks(&self) -> u64 {
        self.utime_ticks.saturating_add(self.stime_ticks)
    }
}

#[derive(Clone, Debug, Default)]
pub struct MonitorProcessesData {
    pub processes: Vec<MonitorProcess>,
    pub total: usize,
    pub truncated: bool,
    pub boot_id: Option<String>,
    pub clk_tck: u64,
    pub waiting_for_delta: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ServiceAvailability {
    #[default]
    Ok,
    Empty,
    MissingComponent,
    PermissionDenied,
    NotSystemd,
    Error,
}

#[derive(Clone, Debug, Default)]
pub struct ServiceUnit {
    pub name: String,
    pub load: String,
    pub active: String,
    pub sub: String,
    pub description: String,
}

#[derive(Clone, Debug, Default)]
pub struct MonitorServicesData {
    pub availability: ServiceAvailability,
    pub units: Vec<ServiceUnit>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct DiskUsage {
    pub filesystem: String,
    pub mount: String,
    pub total_kb: u64,
    pub used_kb: u64,
    pub available_kb: u64,
    pub use_percent: u64,
}

#[derive(Clone, Debug, Default)]
pub struct MonitorSystemData {
    pub hostname: String,
    pub kernel: String,
    pub os: String,
    pub boot_id: Option<String>,
    pub disks: Vec<DiskUsage>,
    pub services: MonitorServicesData,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum DockerAvailability {
    #[default]
    Ok,
    Empty,
    MissingComponent,
    PermissionDenied,
    RemoteContext,
    Error,
}

#[derive(Clone, Debug, Default)]
pub struct DockerContainer {
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
    pub ports: String,
}

#[derive(Clone, Debug, Default)]
pub struct MonitorContainersData {
    pub availability: DockerAvailability,
    pub context: Option<String>,
    pub containers: Vec<DockerContainer>,
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct DockerStat {
    pub id: String,
    pub name: String,
    pub cpu_percent: f32,
    pub mem_usage: String,
    pub mem_percent: f32,
    pub net_io: String,
    pub block_io: String,
}

#[derive(Clone, Debug, Default)]
pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_status: Option<u32>,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub boot_id: String,
    pub pid: u32,
    pub uid: u32,
    pub start_ticks: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessSignalAction {
    Term,
    Kill,
}

impl ProcessSignalAction {
    pub fn signal_number(self) -> u32 {
        match self {
            ProcessSignalAction::Term => 15,
            ProcessSignalAction::Kill => 9,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            ProcessSignalAction::Term => "TERM",
            ProcessSignalAction::Kill => "KILL",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProcessSignalOutcome {
    Accepted,
    AlreadyExited,
    PermissionDenied,
    IdentityMismatch,
    BootChanged,
    Unsupported,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MonitorLogSource {
    DockerContainer { id: String },
    SystemdUnit { unit: String },
}

impl MonitorLogSource {
    pub fn label(&self) -> String {
        match self {
            MonitorLogSource::DockerContainer { id } => format!("容器 {id}"),
            MonitorLogSource::SystemdUnit { unit } => format!("服务 {unit}"),
        }
    }
}

fn sections(stdout: &str) -> HashMap<String, String> {
    let mut out: HashMap<String, String> = HashMap::new();
    let mut current: Option<String> = None;
    for line in stdout.lines() {
        if let Some(name) = line.strip_prefix("#TP_") {
            // `echo "#TP_SYSTEMD_RC=$?"` in CMD_SYSTEM is a content marker, not
            // a new section header; keep it in the SYSTEMD section so the
            // service exit-code/error path is actually reachable.
            if name.starts_with("SYSTEMD_RC=") {
                if let Some(sec) = current.as_ref() {
                    let entry = out.entry(sec.clone()).or_default();
                    if !entry.is_empty() {
                        entry.push('\n');
                    }
                    entry.push_str(line);
                }
                continue;
            }
            current = Some(name.trim().to_string());
            if let Some(sec) = current.as_ref() {
                out.entry(sec.clone()).or_default();
            }
        } else if let Some(sec) = current.as_ref() {
            let entry = out.entry(sec.clone()).or_default();
            if !entry.is_empty() {
                entry.push('\n');
            }
            entry.push_str(line);
        }
    }
    out
}

pub(crate) const NO_UPTIME: &str = "无法读取 uptime";
pub(crate) const NO_LOAD: &str = "无法读取 /proc/loadavg（负载不可用）";

pub fn parse_fast(output: &ExecOutput) -> Result<(FastCounters, Vec<String>), String> {
    if output.exit_status.unwrap_or(0) != 0 {
        return Err(format!(
            "采集命令退出码 {:?}{}",
            output.exit_status,
            if output.stderr.trim().is_empty() {
                String::new()
            } else {
                format!("：{}", output.stderr.trim())
            }
        ));
    }
    let sec = sections(&output.stdout);
    let mut degradations = Vec::new();
    if output.truncated {
        degradations.push("采集输出超过长度上限，已截断".to_string());
    }
    let stat = sec.get("STAT").cloned().unwrap_or_default();
    if stat.contains("!MISS:") || stat.trim().is_empty() {
        return Err("无法读取 /proc/stat（权限或工具缺失）".to_string());
    }
    let mut cpu_total = None;
    let mut cpu_idle = 0u64;
    let mut cpu_count = 0u32;
    for line in stat.lines() {
        if let Some(rest) = line.strip_prefix("cpu ") {
            let vals: Vec<u64> = rest
                .split_whitespace()
                .filter_map(|v| v.parse::<u64>().ok())
                .collect();
            if vals.len() >= 4 {
                let total: u64 = vals.iter().sum();
                cpu_total = Some(total);
                cpu_idle = vals[3].saturating_add(vals.get(4).copied().unwrap_or(0));
            }
        } else if line.starts_with("cpu") {
            cpu_count += 1;
        }
    }
    let Some(cpu_total) = cpu_total else {
        return Err("无法解析 /proc/stat 的 cpu 聚合行".to_string());
    };
    let mem = sec.get("MEM").cloned().unwrap_or_default();
    if mem.contains("!MISS:") || mem.trim().is_empty() {
        return Err("无法读取 /proc/meminfo（权限或工具缺失）".to_string());
    }
    let mut mem_total = 0u64;
    let mut mem_avail = None;
    let mut mem_free = 0u64;
    let mut buffers = 0u64;
    let mut cached = 0u64;
    for line in mem.lines() {
        let mut parts = line.split_whitespace();
        let Some(key) = parts.next() else { continue };
        let Some(val) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
            continue;
        };
        match key.trim_end_matches(':') {
            "MemTotal" => mem_total = val,
            "MemAvailable" => mem_avail = Some(val),
            "MemFree" => mem_free = val,
            "Buffers" => buffers = val,
            "Cached" => cached = val,
            _ => {}
        }
    }
    if mem_total == 0 {
        return Err("无法解析 /proc/meminfo 的 MemTotal".to_string());
    }
    let avail =
        mem_avail.unwrap_or_else(|| mem_free.saturating_add(buffers).saturating_add(cached));
    let used = mem_total.saturating_sub(avail);
    let mem_percent = (used as f64 / mem_total as f64 * 100.0) as f32;
    let uptime = sec
        .get("UPTIME")
        .and_then(|s| s.split_whitespace().next())
        .and_then(|v| v.parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v >= 0.0);
    let uptime_secs = match uptime {
        Some(v) => v,
        None => {
            degradations.push(NO_UPTIME.to_string());
            0.0
        }
    };
    let load = sec.get("LOAD").cloned().unwrap_or_default();
    let lv: Vec<f32> = load
        .split_whitespace()
        .take(3)
        .filter_map(|v| v.parse::<f32>().ok().filter(|n| n.is_finite() && *n >= 0.0))
        .collect();
    if lv.len() < 3 {
        degradations.push(NO_LOAD.to_string());
    }
    let (load1, load5, load15) = (
        lv.first().copied().unwrap_or(0.0),
        lv.get(1).copied().unwrap_or(0.0),
        lv.get(2).copied().unwrap_or(0.0),
    );
    let boot_id = sec
        .get("BOOT")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.contains("!MISS:"));
    if boot_id.is_none() {
        degradations.push("无法读取内核启动标识（boot_id），将影响进程身份复核".to_string());
    }
    let net_sec = sec.get("NET").cloned().unwrap_or_default();
    let mut net = Vec::new();
    if net_sec.contains("!MISS:") || net_sec.trim().is_empty() {
        degradations.push("无法读取 /proc/net/dev（网卡速率不可用）".to_string());
    } else {
        for line in net_sec.lines().skip(2) {
            let Some((name, rest)) = line.split_once(':') else {
                continue;
            };
            let vals: Vec<u64> = rest
                .split_whitespace()
                .filter_map(|v| v.parse::<u64>().ok())
                .collect();
            if vals.len() >= 9 {
                net.push((name.trim().to_string(), vals[0], vals[8]));
            }
        }
    }
    let clk_tck = sec
        .get("CLK")
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(100);
    Ok((
        FastCounters {
            boot_id: boot_id.clone().unwrap_or_default(),
            uptime_secs,
            cpu_total,
            cpu_idle,
            cpu_count,
            memory_total_kb: mem_total,
            memory_used_kb: used,
            memory_percent: mem_percent,
            load1,
            load5,
            load15,
            net,
            clk_tck,
        },
        degradations,
    ))
}

pub fn build_fast_diff(
    prev: Option<&FastCounters>,
    cur: &FastCounters,
    elapsed_ms: i64,
) -> (MonitorFastData, bool) {
    let same_boot = prev.is_some_and(|p| !cur.boot_id.is_empty() && p.boot_id == cur.boot_id);
    let mut cpu_percent = None;
    let mut net = Vec::new();
    let mut aggregate_rx = None;
    let mut aggregate_tx = None;
    let mut waiting = false;
    if same_boot && elapsed_ms > 0 {
        let p = prev.unwrap();
        if cur.cpu_total > p.cpu_total {
            let dt = (cur.cpu_total - p.cpu_total) as f64;
            let di = cur.cpu_idle.saturating_sub(p.cpu_idle) as f64;
            cpu_percent = Some(((dt - di).max(0.0) / dt * 100.0) as f32);
        }
        let elapsed_s = elapsed_ms as f64 / 1000.0;
        let prev_map: HashMap<&str, (u64, u64)> = p
            .net
            .iter()
            .map(|(n, rx, tx)| (n.as_str(), (*rx, *tx)))
            .collect();
        let mut complete = true;
        let mut rx_sum = 0.0;
        let mut tx_sum = 0.0;
        for (name, rx, tx) in &cur.net {
            let prev_if = prev_map.get(name.as_str()).copied();
            let (rx_bps, tx_bps) = match prev_if {
                Some((prx, ptx)) if *rx >= prx && *tx >= ptx => {
                    let r = (*rx - prx) as f64 / elapsed_s;
                    let t = (*tx - ptx) as f64 / elapsed_s;
                    rx_sum += r;
                    tx_sum += t;
                    (Some(r), Some(t))
                }
                _ => {
                    complete = false;
                    (None, None)
                }
            };
            net.push(NetInterfaceRate {
                name: name.clone(),
                rx_bytes: *rx,
                tx_bytes: *tx,
                rx_bps,
                tx_bps,
            });
        }
        if complete && !net.is_empty() && net.len() == p.net.len() {
            aggregate_rx = Some(rx_sum);
            aggregate_tx = Some(tx_sum);
        }
    } else {
        waiting = true;
        for (name, rx, tx) in &cur.net {
            net.push(NetInterfaceRate {
                name: name.clone(),
                rx_bytes: *rx,
                tx_bytes: *tx,
                rx_bps: None,
                tx_bps: None,
            });
        }
    }
    (
        MonitorFastData {
            cpu_percent,
            cpu_count: cur.cpu_count,
            cpu_waiting: cpu_percent.is_none(),
            memory_total_kb: cur.memory_total_kb,
            memory_used_kb: cur.memory_used_kb,
            memory_percent: cur.memory_percent,
            load1: cur.load1,
            load5: cur.load5,
            load15: cur.load15,
            uptime_secs: cur.uptime_secs,
            boot_id: if cur.boot_id.is_empty() {
                None
            } else {
                Some(cur.boot_id.clone())
            },
            net,
            net_rx_bps: aggregate_rx,
            net_tx_bps: aggregate_tx,
            net_waiting: aggregate_rx.is_none(),
            clk_tck: cur.clk_tck,
        },
        waiting,
    )
}

#[derive(Clone, Debug, Default)]
pub struct RawProcSample {
    pub boot_id: String,
    pub processes: Vec<MonitorProcess>,
    pub truncated: bool,
}

impl RawProcSample {
    pub fn tick_map(&self) -> HashMap<(u32, u64), u64> {
        self.processes
            .iter()
            .map(|p| ((p.pid, p.start_ticks), p.total_ticks()))
            .collect()
    }
}

pub fn parse_processes(
    output: &ExecOutput,
    boot_id: Option<&str>,
) -> Result<RawProcSample, String> {
    if output.exit_status.unwrap_or(0) != 0 {
        return Err(format!(
            "进程采集退出码 {:?}{}",
            output.exit_status,
            if output.stderr.trim().is_empty() {
                String::new()
            } else {
                format!("：{}", output.stderr.trim())
            }
        ));
    }
    let stdout = &output.stdout;
    let begin = stdout
        .find("#TP_PS_BEGIN")
        .ok_or_else(|| "进程采集输出缺少起始标记".to_string())?;
    let body = &stdout[begin + "#TP_PS_BEGIN".len()..];
    let body = body.split("#TP_PS_END").next().unwrap_or(body);
    let mut stats: HashMap<u32, String> = HashMap::new();
    let mut uids: HashMap<u32, u32> = HashMap::new();
    let mut cmds: HashMap<u32, String> = HashMap::new();
    for line in body.lines() {
        let mut parts = line.splitn(3, '\t');
        let Some(kind) = parts.next() else { continue };
        let Some(pid) = parts.next().and_then(|v| v.parse::<u32>().ok()) else {
            continue;
        };
        let rest = parts.next().unwrap_or("");
        match kind {
            "S" => {
                stats.insert(pid, rest.to_string());
            }
            "U" => {
                if let Ok(uid) = rest.trim().parse::<u32>() {
                    uids.insert(pid, uid);
                }
            }
            "C" => {
                cmds.insert(pid, rest.to_string());
            }
            _ => {}
        }
    }
    let mut processes = Vec::with_capacity(stats.len());
    let mut truncated = output.truncated;
    for (pid, raw) in stats {
        if processes.len() >= 2048 {
            truncated = true;
            break;
        }
        let Some(open) = raw.find('(') else { continue };
        let Some(close) = raw.rfind(')') else {
            continue;
        };
        if close <= open {
            continue;
        }
        let comm = raw[open + 1..close].to_string();
        let rest: Vec<&str> = raw[close + 1..].split_whitespace().collect();
        if rest.len() < 22 {
            continue;
        }
        let parse_u =
            |idx: usize| -> u64 { rest.get(idx).and_then(|v| v.parse().ok()).unwrap_or(0) };
        let state = rest[0].to_string();
        let ppid = parse_u(1) as u32;
        let utime_ticks = parse_u(11);
        let stime_ticks = parse_u(12);
        let start_ticks = parse_u(19);
        let rss_pages = parse_u(21);
        let args = cmds.get(&pid).cloned().unwrap_or_else(|| comm.clone());
        processes.push(MonitorProcess {
            pid,
            ppid,
            name: comm,
            uid: uids.get(&pid).copied().unwrap_or(u32::MAX),
            state,
            start_ticks,
            utime_ticks,
            stime_ticks,
            rss_pages,
            cpu_single_percent: None,
            args,
        });
    }
    processes.sort_by_key(|p| p.pid);
    Ok(RawProcSample {
        boot_id: boot_id.unwrap_or("").to_string(),
        processes,
        truncated,
    })
}

pub fn diff_processes(
    prev: Option<&RawProcSample>,
    cur: &RawProcSample,
    elapsed_ms: i64,
    clk_tck: u64,
) -> (Vec<MonitorProcess>, bool) {
    let same_boot = prev.is_some_and(|p| !cur.boot_id.is_empty() && p.boot_id == cur.boot_id);
    let elapsed_s = elapsed_ms as f64 / 1000.0;
    let denom = elapsed_s * clk_tck.max(1) as f64;
    let prev_map = prev.map(|p| p.tick_map()).unwrap_or_default();
    let waiting = !same_boot || denom <= 0.0;
    let mut out = cur.processes.clone();
    if !waiting {
        for proc in out.iter_mut() {
            if let Some(old) = prev_map.get(&(proc.pid, proc.start_ticks)).copied() {
                let now = proc.total_ticks();
                if now >= old {
                    proc.cpu_single_percent = Some((((now - old) as f64) / denom * 100.0) as f32);
                }
            }
        }
    }
    (out, waiting)
}

pub fn parse_system(output: &ExecOutput) -> Result<(MonitorSystemData, Vec<String>), String> {
    if output.exit_status.unwrap_or(0) != 0 {
        return Err(format!(
            "系统信息采集退出码 {:?}{}",
            output.exit_status,
            if output.stderr.trim().is_empty() {
                String::new()
            } else {
                format!("：{}", output.stderr.trim())
            }
        ));
    }
    let sec = sections(&output.stdout);
    let mut degradations = Vec::new();
    if output.truncated {
        degradations.push("系统信息输出超过上限，已截断".to_string());
    }
    let uname = sec.get("UNAME").cloned().unwrap_or_default();
    let kernel = uname.trim().to_string();
    if kernel.is_empty() || kernel.contains("!MISS:") {
        degradations.push("uname 不可用".to_string());
    }
    let hostname_raw = sec.get("HOST").cloned().unwrap_or_default();
    let hostname = hostname_raw.trim().to_string();
    if hostname.is_empty() || hostname.contains("!MISS:") {
        degradations.push("hostname 不可用".to_string());
    }
    let os_sec = sec.get("OS").cloned().unwrap_or_default();
    let mut os = String::new();
    let mut os_name = String::new();
    let mut version_id = "";
    if os_sec.contains("!MISS:") || os_sec.trim().is_empty() {
        degradations.push("/etc/os-release 不可用".to_string());
    } else {
        for line in os_sec.lines() {
            if let Some(v) = line.strip_prefix("PRETTY_NAME=") {
                os = v.trim_matches('"').to_string();
            } else if let Some(v) = line.strip_prefix("NAME=") {
                os_name = v.trim_matches('"').to_string();
            } else if let Some(v) = line.strip_prefix("VERSION_ID=") {
                version_id = v.trim_matches(['"', '\'']);
            }
        }
        if os.is_empty() {
            os = os_name;
        }
        if !os.is_empty()
            && !version_id.is_empty()
            && !os.split_whitespace().any(|word| {
                word.trim_start_matches('v')
                    .starts_with(|c: char| c.is_ascii_digit())
            })
        {
            os.push(' ');
            os.push_str(version_id);
        }
    }
    let boot_id = sec
        .get("BOOT")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.contains("!MISS:"));
    let mut disks = Vec::new();
    let df_sec = sec.get("DF").cloned().unwrap_or_default();
    if df_sec.contains("!MISS:") || df_sec.trim().is_empty() {
        degradations.push("df 不可用（磁盘信息缺失）".to_string());
    } else {
        for line in df_sec.lines() {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() < 6 || parts[0] == "Filesystem" {
                continue;
            }
            let mount = parts[5..].join(" ");
            if ["/proc", "/sys", "/dev", "/run", "/var/lib/docker"]
                .iter()
                .any(|p| mount == *p || mount.starts_with(&format!("{p}/")))
            {
                continue;
            }
            let total = parts[1].parse::<u64>().unwrap_or(0);
            let used = parts[2].parse::<u64>().unwrap_or(0);
            let avail = parts[3].parse::<u64>().unwrap_or(0);
            let pct = parts[4].trim_end_matches('%').parse::<u64>().unwrap_or(0);
            if total == 0 && mount.is_empty() {
                continue;
            }
            disks.push(DiskUsage {
                filesystem: parts[0].to_string(),
                mount,
                total_kb: total,
                used_kb: used,
                available_kb: avail,
                use_percent: pct,
            });
        }
    }
    let sd = sec.get("SYSTEMD").cloned().unwrap_or_default();
    let services = parse_systemd(&sd, output.truncated);
    let mut data = MonitorSystemData {
        hostname,
        kernel,
        os,
        boot_id,
        disks,
        services,
    };
    if data.hostname.is_empty() {
        data.hostname = "未知主机".to_string();
    }
    Ok((data, degradations))
}

fn parse_systemd(section: &str, output_truncated: bool) -> MonitorServicesData {
    let mut data = MonitorServicesData::default();
    let mut is_systemd = false;
    let mut saw_rc: Option<i32> = None;
    let mut units = Vec::new();
    let mut messages = Vec::new();
    for line in section.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "TP_SYSTEMD=no" {
            data.availability = ServiceAvailability::NotSystemd;
            data.message = Some("远端未以 systemd 运行（/run/systemd/system 不存在）".to_string());
            return data;
        }
        if line == "TP_SYSTEMD=yes" {
            is_systemd = true;
            continue;
        }
        if line == "TP_MISSING_SYSTEMCTL" {
            data.availability = ServiceAvailability::MissingComponent;
            data.message = Some("远端缺少 systemctl，无法读取服务状态".to_string());
            return data;
        }
        if let Some(rest) = line
            .strip_prefix("TP_SYSTEMD_RC=")
            .or_else(|| line.strip_prefix("#TP_SYSTEMD_RC="))
        {
            saw_rc = rest.trim().parse().ok();
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.contains("permission denied")
            || lower.contains("access denied")
            || lower.contains("not authorized")
        {
            data.availability = ServiceAvailability::PermissionDenied;
            data.message = Some("当前用户无权读取 systemd 服务状态（不会自动 sudo）".to_string());
            return data;
        }
        if line.starts_with("Failed to")
            || lower.contains("not been booted with systemd")
            || lower.contains("failed to connect to bus")
        {
            messages.push(sanitize_text(line));
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 4
            && parts[0] != "UNIT"
            && parts[0] != "LOAD"
            && parts[0].contains('.')
            && matches!(
                parts[1],
                "loaded" | "not-found" | "masked" | "error" | "bad-setting"
            )
        {
            let description = parts[4.min(parts.len())..].join(" ");
            units.push(ServiceUnit {
                name: parts[0].to_string(),
                load: parts[1].to_string(),
                active: parts[2].to_string(),
                sub: parts[3].to_string(),
                description,
            });
        }
    }
    if !is_systemd {
        data.availability = ServiceAvailability::NotSystemd;
        data.message = Some("远端未提供 systemd 状态".to_string());
        return data;
    }
    if let Some(rc) = saw_rc {
        if rc != 0 {
            data.availability = ServiceAvailability::Error;
            data.message = Some(sanitize_text(&if messages.is_empty() {
                format!("systemctl 退出码 {rc}")
            } else {
                messages.join("；")
            }));
            return data;
        }
    }
    if output_truncated {
        data.message = Some("服务列表输出达到上限，列表可能不完整".to_string());
    }
    if units.is_empty() {
        data.availability = ServiceAvailability::Empty;
    } else {
        units.sort_by(|a, b| a.name.cmp(&b.name));
        data.availability = ServiceAvailability::Ok;
        data.units = units;
    }
    data
}

pub fn parse_containers(
    output: &ExecOutput,
) -> Result<(MonitorContainersData, Vec<String>), String> {
    if output.exit_status.unwrap_or(0) != 0 {
        return Err(format!(
            "容器采集退出码 {:?}{}",
            output.exit_status,
            if output.stderr.trim().is_empty() {
                String::new()
            } else {
                format!("：{}", output.stderr.trim())
            }
        ));
    }
    let mut data = MonitorContainersData::default();
    let mut degradations = Vec::new();
    let mut rc: Option<i32> = None;
    let mut lines = Vec::new();
    let mut saw_end = false;
    for line in output.stdout.lines() {
        let l = line.trim_end_matches('\r');
        if l == "#TP_DOCKER_BEGIN" {
            continue;
        }
        if l == "#TP_END" {
            saw_end = true;
            continue;
        }
        if l == "TP_MISSING_DOCKER" {
            data.availability = DockerAvailability::MissingComponent;
            data.message = Some("远端缺少 docker CLI/组件，无法列出容器".to_string());
            return Ok((data, degradations));
        }
        if l == "TP_DOCKER_REMOTE_CONTEXT" {
            data.availability = DockerAvailability::RemoteContext;
            data.message =
                Some("Docker 上下文指向其他服务器，已停止自动采集，不会误标本机".to_string());
            return Ok((data, degradations));
        }
        if l == "TP_DOCKER_CONTEXT_UNKNOWN" {
            data.availability = DockerAvailability::Error;
            data.message =
                Some("无法确认 Docker 上下文端点，已停止自动采集（不会假定为本机）".to_string());
            return Ok((data, degradations));
        }
        if let Some(rest) = l.strip_prefix("TP_CONTEXT_HOST=") {
            data.context = Some(rest.trim().to_string());
            continue;
        }
        if let Some(rest) = l
            .strip_prefix("TP_DOCKER_LS_RC=")
            .or_else(|| l.strip_prefix("#TP_DOCKER_LS_RC="))
        {
            rc = rest.trim().parse().ok();
            continue;
        }
        lines.push(l.to_string());
    }
    if !saw_end && output.truncated {
        degradations.push("容器列表输出超过上限，已截断".to_string());
    }
    let lower_all = output.stdout.to_ascii_lowercase();
    if lower_all.contains("permission denied")
        || lower_all.contains("access denied")
        || lower_all.contains("got permission denied")
    {
        data.availability = DockerAvailability::PermissionDenied;
        data.message =
            Some("当前用户无权访问 Docker daemon（不会自动 sudo 或修改用户组）".to_string());
        return Ok((data, degradations));
    }
    if let Some(ctx) = &data.context {
        if !(ctx.is_empty()
            || ctx.starts_with("unix://")
            || ctx.starts_with("npipe://")
            || ctx.starts_with("tcp://127.0.0.1:")
            || ctx.starts_with("tcp://localhost:")
            || ctx.starts_with("tcp://[::1]:"))
        {
            data.availability = DockerAvailability::RemoteContext;
            data.message = Some(format!(
                "Docker 上下文指向其他服务器（{}），已停止自动采集",
                sanitize_text(ctx)
            ));
            return Ok((data, degradations));
        }
    }
    if rc.unwrap_or(0) != 0 {
        data.availability = DockerAvailability::Error;
        let msg = lines
            .iter()
            .filter(|l| !l.trim().is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("；");
        data.message = Some(sanitize_text(&if msg.is_empty() {
            format!("docker 退出码 {:?}", rc)
        } else {
            msg
        }));
        return Ok((data, degradations));
    }
    if output.truncated {
        degradations.push("容器输出截断，列表可能不完整".to_string());
    }
    for line in lines {
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 6 {
            degradations.push("忽略无法解析的容器输出行".to_string());
            continue;
        }
        if data.containers.len() >= 500 {
            degradations.push("容器列表超过 500 项，已截断".to_string());
            break;
        }
        data.containers.push(DockerContainer {
            id: parts[0].to_string(),
            name: parts[1].trim_start_matches('/').to_string(),
            image: parts[2].to_string(),
            state: parts[3].to_string(),
            status: parts[4].to_string(),
            ports: parts[5..].join("\t"),
        });
    }
    data.containers.sort_by(|a, b| a.name.cmp(&b.name));
    data.availability = if data.containers.is_empty() {
        DockerAvailability::Empty
    } else {
        DockerAvailability::Ok
    };
    Ok((data, degradations))
}

pub fn parse_docker_stats(output: &ExecOutput) -> Result<Vec<DockerStat>, String> {
    if output.exit_status.unwrap_or(0) != 0 {
        return Err(format!(
            "Docker 统计退出码 {:?}{}",
            output.exit_status,
            if output.stderr.trim().is_empty() {
                String::new()
            } else {
                format!("：{}", output.stderr.trim())
            }
        ));
    }
    let mut lines: Vec<&str> = output.stdout.lines().collect();
    if output.stdout.contains("TP_MISSING_DOCKER") {
        return Err("远端缺少 docker CLI/组件".to_string());
    }
    if output.stdout.contains("TP_DOCKER_REMOTE_CONTEXT") {
        return Err("Docker 上下文指向其他服务器，已停止统计采集".to_string());
    }
    if output.stdout.contains("TP_DOCKER_CONTEXT_UNKNOWN") {
        return Err("无法确认 Docker 上下文端点，已停止统计采集".to_string());
    }
    if output
        .stdout
        .to_ascii_lowercase()
        .contains("permission denied")
    {
        return Err("当前用户无权访问 Docker daemon（不会自动 sudo）".to_string());
    }
    let rc = lines
        .iter()
        .rev()
        .find_map(|l| l.strip_prefix("TP_DOCKER_STATS_RC="));
    if let Some(rc) = rc {
        if rc.trim() != "0" {
            let msg = lines
                .iter()
                .filter(|l| !l.trim().is_empty() && !l.starts_with("TP_DOCKER_STATS_RC="))
                .cloned()
                .collect::<Vec<_>>()
                .join("；");
            return Err(format!("docker stats 退出码 {rc}：{msg}"));
        }
    }
    lines.retain(|l| !l.trim().is_empty() && !l.starts_with("TP_DOCKER_STATS_RC="));
    let mut out = Vec::new();
    for line in lines {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 7 {
            continue;
        }
        let pct = |s: &str| s.trim().trim_end_matches('%').parse::<f32>().unwrap_or(0.0);
        out.push(DockerStat {
            id: parts[0].to_string(),
            name: parts[1].trim_start_matches('/').to_string(),
            cpu_percent: pct(parts[2]),
            mem_usage: parts[3].to_string(),
            mem_percent: pct(parts[4]),
            net_io: parts[5].to_string(),
            block_io: parts[6].to_string(),
        });
    }
    Ok(out)
}

pub fn validate_process_identity(identity: &ProcessIdentity) -> Result<(), String> {
    if identity.pid == 0 || identity.pid > 4_194_304 {
        return Err("只接受明确的正整数 PID".to_string());
    }
    if identity.start_ticks == 0 {
        return Err("缺少可核对的进程启动时间".to_string());
    }
    if identity.uid == u32::MAX {
        return Err("缺少可核对的进程 UID".to_string());
    }
    if identity.boot_id.is_empty()
        || identity.boot_id.len() > 128
        || !identity
            .boot_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("缺少可核对的主机启动标识".to_string());
    }
    Ok(())
}

pub fn build_signal_command(
    identity: &ProcessIdentity,
    action: ProcessSignalAction,
) -> Result<String, String> {
    validate_process_identity(identity)?;
    Ok(format!(
        "command -v python3 >/dev/null 2>&1 || {{ echo TP_SIGNAL_UNSUPPORTED; exit 0; }}; python3 -c '{}' {} {} {} {} {}",
        PY_SIGNAL_SCRIPT,
        identity.pid,
        identity.uid,
        identity.start_ticks,
        identity.boot_id,
        action.signal_number()
    ))
}

pub fn parse_signal_output(output: &ExecOutput) -> (ProcessSignalOutcome, String) {
    let text = format!("{}\n{}", output.stdout, output.stderr);
    if text.contains("TP_SIGNAL_SENT pidfd") {
        return (
            ProcessSignalOutcome::Accepted,
            "信号已通过 pidfd_send_signal 交给远端内核；仍需复查原进程是否退出".to_string(),
        );
    }
    if text.contains("TP_SIGNAL_ALREADY_EXITED") {
        return (
            ProcessSignalOutcome::AlreadyExited,
            "原进程已退出（PID 已不存在或句柄指向已结束进程）".to_string(),
        );
    }
    if text.contains("TP_SIGNAL_IDENTITY_MISMATCH") {
        return (
            ProcessSignalOutcome::IdentityMismatch,
            "进程身份复核不一致（PID/UID/启动时间已变化），未发送信号".to_string(),
        );
    }
    if text.contains("TP_SIGNAL_BOOT_CHANGED") {
        return (
            ProcessSignalOutcome::BootChanged,
            "主机启动标识已变化（可能已重启），未发送信号".to_string(),
        );
    }
    if text.contains("TP_SIGNAL_UNSUPPORTED") {
        return (
            ProcessSignalOutcome::Unsupported,
            "远端无 pidfd_send_signal 可用运行环境，降级路径默认禁用，未发送信号".to_string(),
        );
    }
    if text.contains("TP_SIGNAL_PERMISSION_DENIED")
        || text.to_ascii_lowercase().contains("permission denied")
    {
        return (
            ProcessSignalOutcome::PermissionDenied,
            "远端拒绝发送信号（无权限），未改动进程".to_string(),
        );
    }
    if text.contains("TP_SIGNAL_ERROR") {
        let detail = text
            .lines()
            .find(|l| l.contains("TP_SIGNAL_ERROR"))
            .unwrap_or("TP_SIGNAL_ERROR")
            .trim()
            .to_string();
        return (
            ProcessSignalOutcome::Error,
            format!("远端信号复核/发送失败：{detail}"),
        );
    }
    (
        ProcessSignalOutcome::Error,
        format!(
            "无法确认信号结果（退出码 {:?}）：{}",
            output.exit_status,
            text.trim()
        ),
    )
}

pub fn validate_container_ref(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 128
        || id.starts_with('-')
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Err("Docker 容器引用不是安全的 ID/名称".to_string());
    }
    Ok(())
}

pub fn validate_unit_ref(unit: &str) -> Result<(), String> {
    if unit.is_empty()
        || unit.len() > 200
        || unit.starts_with('-')
        || unit.contains("..")
        || !unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '_' | '.' | ':' | '-'))
    {
        return Err("systemd 服务名包含不允许的字符".to_string());
    }
    Ok(())
}

pub fn build_log_command(source: &MonitorLogSource) -> Result<String, String> {
    match source {
        MonitorLogSource::DockerContainer { id } => {
            validate_container_ref(id)?;
            Ok(format!(
                "LC_ALL=C; export LC_ALL; if ! command -v docker >/dev/null 2>&1; then echo 'TP_MISSING_DOCKER'; exit 0; fi; ctx=$(docker context inspect --format '{{{{.Endpoints.docker.Host}}}}' 2>/dev/null); case \"$ctx\" in unix://*|npipe://*|tcp://127.0.0.1:*|tcp://localhost:*) ;; '') echo 'TP_DOCKER_CONTEXT_UNKNOWN'; exit 0;; *) echo \"TP_DOCKER_REMOTE_CONTEXT=$ctx\"; exit 0;; esac; exec docker logs --follow --tail 100 --timestamps -- {id} 2>&1"
            ))
        }
        MonitorLogSource::SystemdUnit { unit } => {
            validate_unit_ref(unit)?;
            Ok(format!(
                "LC_ALL=C; export LC_ALL; if [ ! -d /run/systemd/system ]; then echo 'TP_SYSTEMD=no'; exit 0; fi; if ! command -v journalctl >/dev/null 2>&1; then echo 'TP_MISSING_JOURNALCTL'; exit 0; fi; exec journalctl --follow --no-pager -n 100 --unit={unit} --output=short-iso 2>&1"
            ))
        }
    }
}

/// Scheduler and diff state for one authenticated connection/workspace.
pub(crate) struct MonitorRuntime {
    pub visible: bool,
    pub processes_expanded: bool,
    pub containers_expanded: bool,
    pub in_flight: Option<MonitorKind>,
    failures: HashMap<MonitorKind, u32>,
    next_due: HashMap<MonitorKind, Instant>,
    prev_fast: Option<FastCounters>,
    prev_fast_ms: Option<i64>,
    prev_procs: Option<RawProcSample>,
    prev_procs_ms: Option<i64>,
    boot_id: Option<String>,
    clk_tck: u64,
}

impl MonitorRuntime {
    pub fn new() -> Self {
        Self {
            visible: false,
            processes_expanded: false,
            containers_expanded: false,
            in_flight: None,
            failures: HashMap::new(),
            next_due: HashMap::new(),
            prev_fast: None,
            prev_fast_ms: None,
            prev_procs: None,
            prev_procs_ms: None,
            boot_id: None,
            clk_tck: 100,
        }
    }

    pub fn configure(
        &mut self,
        visible: bool,
        processes_expanded: bool,
        containers_expanded: bool,
        now: Instant,
    ) {
        let was_visible = self.visible;
        let proc_was = self.processes_expanded;
        let cont_was = self.containers_expanded;
        self.visible = visible;
        self.processes_expanded = visible && processes_expanded;
        self.containers_expanded = visible && containers_expanded;
        if visible {
            if !was_visible {
                let first = now + Duration::from_millis(FIRST_SAMPLE_DELAY_MS);
                self.next_due.insert(MonitorKind::Fast, first);
                self.next_due.insert(MonitorKind::System, first);
                self.failures.clear();
            }
            if self.processes_expanded && !proc_was {
                self.next_due.insert(MonitorKind::Processes, now);
                self.failures.remove(&MonitorKind::Processes);
            }
            if self.containers_expanded && !cont_was {
                self.next_due.insert(MonitorKind::Containers, now);
                self.failures.remove(&MonitorKind::Containers);
            }
            if !self.processes_expanded {
                self.next_due.remove(&MonitorKind::Processes);
            }
            if !self.containers_expanded {
                self.next_due.remove(&MonitorKind::Containers);
            }
        } else {
            self.next_due.clear();
        }
    }

    pub fn refresh_now(&mut self, now: Instant) {
        if !self.visible {
            return;
        }
        self.next_due.insert(MonitorKind::Fast, now);
        self.next_due.insert(MonitorKind::System, now);
        if self.processes_expanded {
            self.next_due.insert(MonitorKind::Processes, now);
        }
        if self.containers_expanded {
            self.next_due.insert(MonitorKind::Containers, now);
        }
    }

    pub fn next_job(&mut self, now: Instant) -> Option<MonitorKind> {
        if !self.visible || self.in_flight.is_some() {
            return None;
        }
        for kind in [
            MonitorKind::Fast,
            MonitorKind::Processes,
            MonitorKind::Containers,
            MonitorKind::System,
        ] {
            let enabled = match kind {
                MonitorKind::Processes => self.processes_expanded,
                MonitorKind::Containers => self.containers_expanded,
                MonitorKind::Fast | MonitorKind::System => true,
            };
            if !enabled {
                continue;
            }
            if self.next_due.get(&kind).is_some_and(|due| *due <= now) {
                self.next_due.remove(&kind);
                self.in_flight = Some(kind);
                return Some(kind);
            }
        }
        None
    }

    fn complete(
        &mut self,
        kind: MonitorKind,
        now: Instant,
        now_ms: i64,
        success: bool,
    ) -> (MonitorUpdateState, Option<u64>) {
        if self.in_flight == Some(kind) {
            self.in_flight = None;
        }
        let (delay, retry) = if success {
            self.failures.remove(&kind);
            (kind.base_interval_ms(), None)
        } else {
            let c = self.failures.entry(kind).or_insert(0);
            *c = c.saturating_add(1);
            let base = kind.base_interval_ms();
            let exp = (*c - 1).min(6);
            let delay = base.saturating_mul(1u64 << exp).min(BACKOFF_CAP_MS);
            (delay, Some(delay))
        };
        let enabled = self.visible
            && match kind {
                MonitorKind::Processes => self.processes_expanded,
                MonitorKind::Containers => self.containers_expanded,
                MonitorKind::Fast | MonitorKind::System => true,
            };
        if enabled {
            self.next_due
                .insert(kind, now + Duration::from_millis(delay));
        }
        (
            MonitorUpdateState {
                captured_at_ms: now_ms,
                ok: success,
                error: None,
                degradations: Vec::new(),
                retry_after_ms: retry,
            },
            retry,
        )
    }

    pub fn finish_fast(
        &mut self,
        now: Instant,
        now_ms: i64,
        result: Result<ExecOutput, String>,
    ) -> (MonitorUpdateState, Option<MonitorFastData>) {
        let parsed = result.and_then(|out| parse_fast(&out));
        let success = parsed.is_ok();
        let (mut state, _) = self.complete(MonitorKind::Fast, now, now_ms, success);
        match parsed {
            Ok((counters, degradations)) => {
                let elapsed = self
                    .prev_fast_ms
                    .map(|prev| (now_ms - prev).max(0))
                    .unwrap_or(0);
                let (data, _waiting) = build_fast_diff(self.prev_fast.as_ref(), &counters, elapsed);
                self.prev_fast = Some(counters.clone());
                self.prev_fast_ms = Some(now_ms);
                self.clk_tck = counters.clk_tck;
                if data.boot_id.is_some() {
                    self.boot_id = data.boot_id.clone();
                }
                state.degradations = degradations;
                (state, Some(data))
            }
            Err(err) => {
                self.recent_failure(MonitorKind::Fast, now, now_ms, &mut state, err);
                (state, None)
            }
        }
    }

    pub fn finish_processes(
        &mut self,
        now: Instant,
        now_ms: i64,
        result: Result<ExecOutput, String>,
    ) -> (MonitorUpdateState, Option<MonitorProcessesData>) {
        let parsed = result.and_then(|out| parse_processes(&out, self.boot_id.as_deref()));
        let success = parsed.is_ok();
        let (mut state, _) = self.complete(MonitorKind::Processes, now, now_ms, success);
        match parsed {
            Ok(raw) => {
                let elapsed = self
                    .prev_procs_ms
                    .map(|prev| (now_ms - prev).max(0))
                    .unwrap_or(0);
                let (procs, waiting) =
                    diff_processes(self.prev_procs.as_ref(), &raw, elapsed, self.clk_tck);
                let total = procs.len();
                let data = MonitorProcessesData {
                    processes: procs,
                    total,
                    truncated: raw.truncated,
                    boot_id: if raw.boot_id.is_empty() {
                        None
                    } else {
                        Some(raw.boot_id.clone())
                    },
                    clk_tck: self.clk_tck,
                    waiting_for_delta: waiting,
                };
                self.prev_procs = Some(raw);
                self.prev_procs_ms = Some(now_ms);
                (state, Some(data))
            }
            Err(err) => {
                self.recent_failure(MonitorKind::Processes, now, now_ms, &mut state, err);
                (state, None)
            }
        }
    }

    pub fn finish_system(
        &mut self,
        now: Instant,
        now_ms: i64,
        result: Result<ExecOutput, String>,
    ) -> (MonitorUpdateState, Option<MonitorSystemData>) {
        let parsed = result.and_then(|out| parse_system(&out));
        let success = parsed.is_ok();
        let (mut state, _) = self.complete(MonitorKind::System, now, now_ms, success);
        match parsed {
            Ok((data, degradations)) => {
                if let Some(boot) = data.boot_id.clone() {
                    self.boot_id = Some(boot);
                }
                state.degradations = degradations;
                (state, Some(data))
            }
            Err(err) => {
                self.recent_failure(MonitorKind::System, now, now_ms, &mut state, err);
                (state, None)
            }
        }
    }

    pub fn finish_containers(
        &mut self,
        now: Instant,
        now_ms: i64,
        result: Result<ExecOutput, String>,
    ) -> (MonitorUpdateState, Option<MonitorContainersData>) {
        let parsed = result.and_then(|out| parse_containers(&out));
        let success = parsed.is_ok();
        let (mut state, _) = self.complete(MonitorKind::Containers, now, now_ms, success);
        match parsed {
            Ok((data, degradations)) => {
                state.degradations = degradations;
                (state, Some(data))
            }
            Err(err) => {
                self.recent_failure(MonitorKind::Containers, now, now_ms, &mut state, err);
                (state, None)
            }
        }
    }

    fn recent_failure(
        &mut self,
        kind: MonitorKind,
        now: Instant,
        now_ms: i64,
        state: &mut MonitorUpdateState,
        error: String,
    ) {
        state.ok = false;
        state.error = Some(error);
        state.captured_at_ms = now_ms;
        let retry = self
            .next_due
            .get(&kind)
            .map(|due| due.saturating_duration_since(now).as_millis() as u64)
            .unwrap_or(0);
        state.retry_after_ms = Some(retry);
    }
}

#[cfg(test)]
mod scheduler_tests {
    use super::*;

    fn drain_ready(scheduler: &mut MonitorRuntime, now: Instant) -> Vec<MonitorKind> {
        let mut jobs = Vec::new();
        while let Some(kind) = scheduler.next_job(now) {
            jobs.push(kind);
            scheduler.in_flight = None;
        }
        jobs
    }

    #[test]
    fn process_sampling_stops_on_overview_and_resumes_only_when_expanded() {
        let now = Instant::now();
        let mut scheduler = MonitorRuntime::new();
        // Processes tab: the process channel is scheduled with Fast/System.
        scheduler.configure(true, true, false, now);
        let processes_tab = drain_ready(&mut scheduler, now);
        assert!(processes_tab.contains(&MonitorKind::Processes));

        // Switching back to Overview stops process scheduling. A manual
        // overview refresh still schedules only Fast and System.
        scheduler.configure(true, false, false, now);
        scheduler.refresh_now(now);
        let overview = drain_ready(&mut scheduler, now);
        assert!(!overview.contains(&MonitorKind::Processes));
        assert!(overview.contains(&MonitorKind::Fast));
        assert!(overview.contains(&MonitorKind::System));

        // Reopening Processes schedules the process channel again.
        scheduler.configure(true, true, false, now);
        let resumed = drain_ready(&mut scheduler, now);
        assert!(resumed.contains(&MonitorKind::Processes));

        // Pausing the whole panel clears scheduled work; no process backfill.
        scheduler.configure(false, false, false, now);
        scheduler.refresh_now(now);
        assert!(scheduler.next_job(now).is_none());
    }
}
