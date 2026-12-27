//! Explicit, clearly-labelled demo content for B01.
//!
//! Nothing in this module opens a socket, starts a process or touches a real
//! server. Demo hosts, files and system metrics are deterministic fiction used
//! only when the application is launched with --demo (a separate profile).

use crate::workspace::{LineKind, TerminalLine};

pub const DEMO_HOST_A_ID: &str = "demo-host-api-01";
pub const DEMO_HOST_B_ID: &str = "demo-host-db-01";
pub const DEMO_GROUP_TEST_ID: &str = "demo-group-test";
pub const DEMO_GROUP_PROD_ID: &str = "demo-group-prod";

pub const DEMO_HOST_A_NAME: &str = "api-01";
pub const DEMO_HOST_B_NAME: &str = "db-01";
pub const DEMO_HOST_A_USER: &str = "dev";
pub const DEMO_HOST_B_USER: &str = "ops";
pub const DEMO_HOST_A_ADDRESS: &str = "10.0.0.21";
pub const DEMO_HOST_B_ADDRESS: &str = "10.0.0.32";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DemoHostInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub username: &'static str,
    pub address: &'static str,
    pub home: &'static str,
    pub os: &'static str,
    pub kernel: &'static str,
    pub arch: &'static str,
    pub uptime: &'static str,
    pub load: &'static str,
    pub cpu_percent: u8,
    pub mem_used_gib: f32,
    pub mem_total_gib: f32,
    pub disk_used_gib: u32,
    pub disk_total_gib: u32,
    pub net_rx: &'static str,
    pub net_tx: &'static str,
    pub sample_label: &'static str,
}

const HOST_A: DemoHostInfo = DemoHostInfo {
    id: DEMO_HOST_A_ID,
    name: DEMO_HOST_A_NAME,
    username: DEMO_HOST_A_USER,
    address: DEMO_HOST_A_ADDRESS,
    home: "/srv/orders",
    os: "Ubuntu 24.04 LTS",
    kernel: "6.8.0-45-generic",
    arch: "x86_64",
    uptime: "3 天 4 小时 12 分",
    load: "0.42 / 0.31 / 0.28",
    cpu_percent: 23,
    mem_used_gib: 3.1,
    mem_total_gib: 8.0,
    disk_used_gib: 42,
    disk_total_gib: 120,
    net_rx: "128 KiB/s",
    net_tx: "64 KiB/s",
    sample_label: "演示采样 · 10:24:05",
};

const HOST_B: DemoHostInfo = DemoHostInfo {
    id: DEMO_HOST_B_ID,
    name: DEMO_HOST_B_NAME,
    username: DEMO_HOST_B_USER,
    address: DEMO_HOST_B_ADDRESS,
    home: "/srv/billing",
    os: "Debian 12",
    kernel: "6.1.0-25-amd64",
    arch: "x86_64",
    uptime: "27 天 11 小时 05 分",
    load: "1.87 / 1.62 / 1.40",
    cpu_percent: 61,
    mem_used_gib: 9.2,
    mem_total_gib: 16.0,
    disk_used_gib: 212,
    disk_total_gib: 400,
    net_rx: "2.4 MiB/s",
    net_tx: "1.1 MiB/s",
    sample_label: "演示采样 · 10:24:09",
};

pub fn host_info(host_id: &str) -> Option<&'static DemoHostInfo> {
    match host_id {
        DEMO_HOST_A_ID => Some(&HOST_A),
        DEMO_HOST_B_ID => Some(&HOST_B),
        _ => None,
    }
}

pub fn demo_host_infos() -> [&'static DemoHostInfo; 2] {
    [&HOST_A, &HOST_B]
}

pub fn home_dir(host_id: &str) -> Option<&'static str> {
    host_info(host_id).map(|h| h.home)
}

pub fn banner(host_id: &str) -> Vec<TerminalLine> {
    let Some(info) = host_info(host_id) else {
        return Vec::new();
    };
    vec![
        TerminalLine::new(
            LineKind::Banner,
            "TermPier 演示终端 · 虚构主机，未联网，不执行真实命令",
        ),
        TerminalLine::new(
            LineKind::Banner,
            format!(
                "模拟登录：{}@{} · {}（演示数据）",
                info.username, info.name, info.os
            ),
        ),
        TerminalLine::new(
            LineKind::Output,
            "输入 help 查看本地模拟命令，例如 pwd、ls、cd、ping。".to_string(),
        ),
        TerminalLine::new(LineKind::Output, String::new()),
    ]
}

// name, is_dir, size in bytes, modified (MM-DD HH:MM)
type RawEntry = (&'static str, bool, u64, &'static str);

const ROOT: &[RawEntry] = &[
    ("etc", true, 0, "12-01 08:00"),
    ("home", true, 0, "12-01 08:00"),
    ("srv", true, 0, "12-01 08:00"),
];
const ETC: &[RawEntry] = &[
    ("hostname", false, 9, "12-01 08:00"),
    ("os-release", false, 284, "12-01 08:00"),
];

const A_HOME: &[RawEntry] = &[("dev", true, 0, "12-01 08:00")];
const A_DEV: &[RawEntry] = &[
    (".bashrc", false, 3102, "12-01 08:00"),
    ("notes.txt", false, 186, "12-10 09:12"),
];

const A_SRV: &[RawEntry] = &[
    ("orders", true, 0, "12-16 18:05"),
    ("shared", true, 0, "12-09 14:20"),
];
const A_ORDERS: &[RawEntry] = &[
    ("config", true, 0, "12-17 09:12"),
    ("deploy", true, 0, "12-14 16:40"),
    ("logs", true, 0, "12-17 10:21"),
    ("tmp", true, 0, "12-17 10:25"),
    ("app.toml", false, 2480, "12-16 18:05"),
    ("compose.yml", false, 1832, "12-15 11:22"),
    ("deploy.sh", false, 3174, "12-14 16:40"),
    ("README.md", false, 1228, "12-10 09:30"),
    (".env", false, 412, "12-16 18:05"),
    (".gitignore", false, 208, "12-10 09:30"),
];
const A_ORDERS_CONFIG: &[RawEntry] = &[
    ("app.toml", false, 1640, "12-17 09:12"),
    ("workers.toml", false, 612, "12-15 10:30"),
    (".editorconfig", false, 274, "12-10 09:30"),
];
const A_ORDERS_DEPLOY: &[RawEntry] = &[
    ("Dockerfile", false, 508, "12-14 16:40"),
    ("entrypoint.sh", false, 744, "12-14 16:40"),
];
const A_ORDERS_LOGS: &[RawEntry] = &[
    ("access.log", false, 8402, "12-17 10:21"),
    ("app.log", false, 6042, "12-17 10:21"),
    ("error.log", false, 1204, "12-17 10:18"),
];
const A_SHARED: &[RawEntry] = &[
    ("templates", true, 0, "12-09 14:20"),
    ("notes.md", false, 784, "12-09 14:20"),
];
const A_SHARED_TEMPLATES: &[RawEntry] = &[("nginx.conf.tpl", false, 1240, "12-09 14:20")];

const B_HOME: &[RawEntry] = &[("ops", true, 0, "12-01 08:00")];
const B_OPS: &[RawEntry] = &[
    (".bashrc", false, 3402, "12-01 08:00"),
    (".editorconfig", false, 274, "12-10 09:30"),
    ("runbook.md", false, 2170, "12-12 15:44"),
];

const B_SRV: &[RawEntry] = &[("billing", true, 0, "12-16 22:00")];
const B_BILLING: &[RawEntry] = &[
    ("backups", true, 0, "12-17 02:30"),
    ("config", true, 0, "12-16 22:00"),
    ("README.md", false, 1620, "12-12 15:44"),
    ("pg-maintenance.sh", false, 1910, "12-12 15:44"),
    ("billing.toml", false, 1320, "12-16 22:00"),
    (".env", false, 298, "12-16 22:00"),
    (".backupignore", false, 186, "12-12 15:44"),
];
const B_BILLING_CONFIG: &[RawEntry] = &[
    ("billing.toml", false, 980, "12-16 22:00"),
    ("pg_hba.conf", false, 4784, "12-14 11:05"),
    (".editorconfig", false, 274, "12-10 09:30"),
];
const B_BILLING_BACKUPS: &[RawEntry] = &[
    (
        "billing-2026-12-16.sql.gz",
        false,
        48_230_400,
        "12-17 02:30",
    ),
    (
        "billing-2026-12-15.sql.gz",
        false,
        47_185_920,
        "12-16 02:30",
    ),
];

fn raw_entries(host_id: &str, path: &str) -> Option<&'static [RawEntry]> {
    match host_id {
        DEMO_HOST_A_ID => match path {
            "/" => Some(ROOT),
            "/etc" => Some(ETC),
            "/home" => Some(A_HOME),
            "/home/dev" => Some(A_DEV),
            "/srv" => Some(A_SRV),
            "/srv/orders" => Some(A_ORDERS),
            "/srv/orders/config" => Some(A_ORDERS_CONFIG),
            "/srv/orders/deploy" => Some(A_ORDERS_DEPLOY),
            "/srv/orders/logs" => Some(A_ORDERS_LOGS),
            "/srv/orders/tmp" => Some(&[]),
            "/srv/shared" => Some(A_SHARED),
            "/srv/shared/templates" => Some(A_SHARED_TEMPLATES),
            _ => None,
        },
        DEMO_HOST_B_ID => match path {
            "/" => Some(ROOT),
            "/etc" => Some(ETC),
            "/home" => Some(B_HOME),
            "/home/ops" => Some(B_OPS),
            "/srv" => Some(B_SRV),
            "/srv/billing" => Some(B_BILLING),
            "/srv/billing/config" => Some(B_BILLING_CONFIG),
            "/srv/billing/backups" => Some(B_BILLING_BACKUPS),
            _ => None,
        },
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DemoFile {
    pub name: &'static str,
    pub is_dir: bool,
    pub size: u64,
    pub modified: &'static str,
}

impl DemoFile {
    pub fn is_hidden(&self) -> bool {
        self.name.starts_with('.')
    }
}

/// Lists a virtual directory. Returns None when the path is not a directory.
pub fn list_dir(host_id: &str, path: &str) -> Option<Vec<DemoFile>> {
    let raw = raw_entries(host_id, path)?;
    Some(
        raw.iter()
            .map(|(name, is_dir, size, modified)| DemoFile {
                name,
                is_dir: *is_dir,
                size: *size,
                modified,
            })
            .collect(),
    )
}

pub fn is_dir(host_id: &str, path: &str) -> bool {
    raw_entries(host_id, path).is_some()
}

/// Returns the absolute path of a directory entry (or None if missing).
pub fn entry_path(host_id: &str, dir: &str, name: &str) -> Option<String> {
    let entries = list_dir(host_id, dir)?;
    if entries.iter().any(|e| e.name == name) {
        Some(join_path(dir, name))
    } else {
        None
    }
}

pub fn join_path(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

pub fn parent_path(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.rfind('/') {
        Some(0) => Some("/".to_string()),
        Some(pos) => Some(trimmed[..pos].to_string()),
        None => None,
    }
}

/// Resolves a path typed in the demo shell or file bar, clamping .. at root.
pub fn normalize_path(current: &str, input: &str) -> String {
    let input = input.trim();
    let combined = if input.starts_with('/') {
        input.to_string()
    } else {
        join_path(current, input)
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in combined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        "/".to_string()
    } else {
        format!("/{}", parts.join("/"))
    }
}

pub fn file_content(host_id: &str, path: &str) -> Option<&'static str> {
    match (host_id, path) {
        (DEMO_HOST_A_ID, "/srv/orders/README.md") => Some(
            "# orders-api（演示文件）\n\n这是一个虚构的订单服务样例，仅用于演示文件面板与只读预览。\n\n- 目录：config/、logs/、deploy/\n- 配置：app.toml、compose.yml\n- 运行环境：测试环境（演示）\n\n本文件不是来自任何真实服务器。\n",
        ),
        (DEMO_HOST_A_ID, "/srv/orders/app.toml") => Some(
            "# 演示配置，不连接任何真实服务\n[app]\nname = \"orders-api\"\nenvironment = \"test\"\nlisten = \"0.0.0.0:8080\"\nworkers = 4\n\n[log]\nlevel = \"info\"\nformat = \"json\"\n\n[cache]\nmode = \"in-memory\"\n",
        ),
        (DEMO_HOST_A_ID, "/srv/orders/compose.yml") => Some(
            "# 演示文件：不会启动任何容器\nservices:\n  orders-api:\n    image: registry.demo.invalid/orders-api:sample\n    ports:\n      - \"8080:8080\"\n    environment:\n      APP_ENV: demo\n  orders-worker:\n    image: registry.demo.invalid/orders-worker:sample\n",
        ),
        (DEMO_HOST_A_ID, "/srv/orders/config/app.toml") => Some(
            "# 演示配置\n[server]\nport = 8080\nshutdown_grace_seconds = 15\n\n[features]\norders_v2 = false\n",
        ),
        (DEMO_HOST_A_ID, "/srv/orders/config/workers.toml") => Some(
            "# 演示配置\n[workers]\ncount = 4\nqueue = \"orders\"\n",
        ),
        (DEMO_HOST_A_ID, "/srv/orders/config/.editorconfig") => Some("root = true\n\n[*]\nindent_style = space\nindent_size = 2\nend_of_line = lf\n"),
        (DEMO_HOST_A_ID, "/srv/orders/.env") => Some("# 演示用非敏感开关，不含任何凭据\nAPP_ENV=demo\nLOG_LEVEL=debug\nFEATURE_ORDERS_V2=false\n"),
        (DEMO_HOST_A_ID, "/srv/orders/.gitignore") => Some("logs/*.tmp\ndeploy/.cache/\n"),
        (DEMO_HOST_A_ID, "/srv/orders/deploy/Dockerfile") => Some("FROM example.invalid/base:demo\nWORKDIR /srv/orders\nCOPY . .\n# 演示文件，不会构建镜像\n"),
        (DEMO_HOST_A_ID, "/srv/orders/deploy/entrypoint.sh") => Some("#!/bin/sh\n# 演示文件，不会执行\necho \"orders-api demo entrypoint\"\n"),
        (DEMO_HOST_A_ID, "/srv/orders/logs/app.log") => Some(
            "[10:24:01] INFO  demo orders-api started (stub log, not from a real server)\n[10:24:04] INFO  GET /healthz 200 2ms\n[10:24:11] INFO  GET /api/orders?page=1 200 18ms\n[10:24:18] WARN  sample slow request /api/orders/42 640ms\n[10:24:21] INFO  GET /api/orders?page=2 200 21ms\n",
        ),
        (DEMO_HOST_A_ID, "/srv/orders/logs/error.log") => Some("[10:18:42] WARN  demo timeout while contacting example.invalid (simulated)\n"),
        (DEMO_HOST_A_ID, "/srv/orders/logs/access.log") => Some("10.0.0.8 - demo [17/Dec/2026:10:24:04 +0800] \"GET /healthz HTTP/1.1\" 200 18\n"),
        (DEMO_HOST_A_ID, "/srv/shared/notes.md") => Some("# 共享笔记（演示）\n\n- 这里的文件只存在于演示数据中。\n- 真实主机连接后，可在 SFTP 文件面板中管理远端文件。\n"),
        (DEMO_HOST_A_ID, "/srv/shared/templates/nginx.conf.tpl") => Some("# 演示模板\nserver {\n    listen 80;\n    server_name orders.demo.invalid;\n}\n"),
        (DEMO_HOST_A_ID, "/home/dev/notes.txt") => Some("演示便签：检查订单服务日志。\n"),
        (DEMO_HOST_A_ID, "/home/dev/.bashrc") => Some("# 演示 dotfile\nexport PS1='demo$ '\n"),
        (DEMO_HOST_A_ID, "/etc/hostname") => Some("api-01\n"),
        (DEMO_HOST_A_ID, "/etc/os-release") => Some("PRETTY_NAME=\"Ubuntu 24.04 LTS (demo)\"\nID=ubuntu\nVERSION_ID=\"24.04\"\n"),
        (DEMO_HOST_B_ID, "/srv/billing/README.md") => Some(
            "# billing（演示文件）\n\n虚构的账单服务样例，仅用于演示文件面板与只读预览。\n\n- 目录：config/、backups/\n- 所有数据均为演示数据\n",
        ),
        (DEMO_HOST_B_ID, "/srv/billing/billing.toml") => Some("# 演示配置\n[service]\nname = \"billing\"\nenvironment = \"production-demo\"\nport = 9090\n"),
        (DEMO_HOST_B_ID, "/srv/billing/pg-maintenance.sh") => Some("#!/bin/sh\n# 演示文件，不会执行任何数据库维护命令\necho \"billing maintenance demo\"\n"),
        (DEMO_HOST_B_ID, "/srv/billing/.env") => Some("# 演示用非敏感开关，不含任何凭据\nAPP_ENV=demo\nQUEUE_WORKERS=4\n"),
        (DEMO_HOST_B_ID, "/srv/billing/.backupignore") => Some("*.tmp\ncache/\n"),
        (DEMO_HOST_B_ID, "/srv/billing/config/billing.toml") => Some("# 演示配置\n[service]\nname = \"billing\"\nworkers = 8\n"),
        (DEMO_HOST_B_ID, "/srv/billing/config/pg_hba.conf") => Some("# 演示文件，仅用于展示，不代表真实数据库配置\nlocal all all trust\nhost all all 127.0.0.1/32 trust\n"),
        (DEMO_HOST_B_ID, "/srv/billing/config/.editorconfig") => Some("root = true\n\n[*]\nindent_style = space\nindent_size = 2\n"),
        (DEMO_HOST_B_ID, "/home/ops/runbook.md") => Some("# 账单服务值班手册（演示）\n\n1. 先查看概览与日志。\n2. 本手册仅为演示文本，不构成任何真实操作指引。\n"),
        (DEMO_HOST_B_ID, "/home/ops/.bashrc") => Some("# 演示 dotfile\nexport PS1='demo$ '\n"),
        (DEMO_HOST_B_ID, "/home/ops/.editorconfig") => Some("root = true\n\n[*]\nindent_style = space\nindent_size = 2\n"),
        (DEMO_HOST_B_ID, "/etc/hostname") => Some("db-01\n"),
        (DEMO_HOST_B_ID, "/etc/os-release") => Some("PRETTY_NAME=\"Debian GNU/Linux 12 (demo)\"\nID=debian\nVERSION_ID=\"12\"\n"),
        _ => None,
    }
}

/// Returns a single line describing a demo file for the shell 'ls' command.
pub fn describe_for_terminal(host_id: &str, path: &str) -> String {
    if let Some(entries) = list_dir(host_id, path) {
        entries
            .iter()
            .filter(|e| !e.is_hidden())
            .map(|e| {
                if e.is_dir {
                    format!("{}/", e.name)
                } else {
                    e.name.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join("  ")
    } else {
        String::new()
    }
}

/// Placeholder description for tabs that belong to later batches.
pub fn pending_capability(name: &str, batch: &str) -> String {
    format!("{name} 将在 {batch} 批次接入；B01 不采集、不启动也不伪造该项数据。")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_hosts_are_fictional_and_distinct() {
        let a = host_info(DEMO_HOST_A_ID).unwrap();
        let b = host_info(DEMO_HOST_B_ID).unwrap();
        assert_ne!(a.username, b.username);
        assert_ne!(a.name, b.name);
        assert_ne!(a.home, b.home);
        assert!(a.address.starts_with("10.0.0."));
        assert!(b.address.starts_with("10.0.0."));
        assert!(host_info("demo-host-unknown").is_none());
    }

    #[test]
    fn demo_filesystems_are_separate_and_have_hidden_files() {
        let a = list_dir(DEMO_HOST_A_ID, "/srv/orders").unwrap();
        let names: Vec<&str> = a.iter().map(|f| f.name).collect();
        assert!(names.contains(&"app.toml"));
        assert!(names.contains(&"config"));
        assert!(names.contains(&".env"));
        assert!(a.iter().any(DemoFile::is_hidden));
        assert!(list_dir(DEMO_HOST_A_ID, "/srv/billing").is_none());
        assert!(list_dir(DEMO_HOST_B_ID, "/srv/billing").is_some());
        assert!(list_dir(DEMO_HOST_A_ID, "/srv/orders/app.toml").is_none());
        assert!(is_dir(DEMO_HOST_A_ID, "/srv/orders/config"));
        assert!(!is_dir(DEMO_HOST_A_ID, "/srv/orders/app.toml"));
    }

    #[test]
    fn file_preview_content_never_contains_credentials() {
        for host in [DEMO_HOST_A_ID, DEMO_HOST_B_ID] {
            let mut stack = vec![String::from("/")];
            while let Some(dir) = stack.pop() {
                for entry in list_dir(host, &dir).unwrap() {
                    let path = join_path(&dir, entry.name);
                    if entry.is_dir {
                        stack.push(path.clone());
                    } else if let Some(content) = file_content(host, &path) {
                        let lower = content.to_lowercase();
                        for forbidden in [
                            "password=",
                            "passwd=",
                            "secret=",
                            "api_key=",
                            "private key",
                            "begin openssh",
                            "begin rsa",
                        ] {
                            assert!(
                                !lower.contains(forbidden),
                                "demo file {path} contains {forbidden}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn path_helpers_work_at_root_and_nested_dirs() {
        assert_eq!(parent_path("/srv/orders"), Some("/srv".into()));
        assert_eq!(parent_path("/srv"), Some("/".into()));
        assert_eq!(parent_path("/"), None);
        assert_eq!(join_path("/", "srv"), "/srv");
        assert_eq!(join_path("/srv", "orders"), "/srv/orders");
        assert_eq!(
            normalize_path("/srv/orders", "config"),
            "/srv/orders/config"
        );
        assert_eq!(normalize_path("/srv/orders", ".."), "/srv");
        assert_eq!(normalize_path("/srv/orders", "../shared"), "/srv/shared");
        assert_eq!(normalize_path("/srv/orders", "/etc"), "/etc");
        assert_eq!(normalize_path("/", "../../etc"), "/etc");
        assert_eq!(normalize_path("/srv", "a/./b/../c"), "/srv/a/c");
    }

    #[test]
    fn banners_clearly_say_demo() {
        let lines = banner(DEMO_HOST_A_ID);
        let text: String = lines
            .iter()
            .map(|l| l.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("演示"));
        assert!(text.contains("未联网"));
        assert_eq!(lines[0].kind, LineKind::Banner);
    }
}
