//! Command line parsing and data-directory isolation.
//!
//! Usage:
//!   termpier                 normal profile (empty on first run, no demo data)
//!   termpier --demo          explicit demo profile (fictional hosts A/B)
//!   termpier --data-dir DIR  base directory for isolated acceptance profiles
//!
//! Both profiles always live below DIR (or the OS application data directory)
//! in separate subdirectories: DIR/normal and DIR/demo.

use crate::store::{profile_dir, Profile, DB_FILE_NAME};
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CliAction {
    Run,
    Help,
    Version,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliOptions {
    pub demo: bool,
    pub data_dir: Option<PathBuf>,
    pub action: CliAction,
}

impl Default for CliOptions {
    fn default() -> Self {
        Self {
            demo: false,
            data_dir: None,
            action: CliAction::Run,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliError {
    pub message: String,
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}\n\n{}", self.message, usage())
    }
}

impl std::error::Error for CliError {}

fn err(message: impl Into<String>) -> CliError {
    CliError {
        message: message.into(),
    }
}

/// Parses arguments excluding the executable name (argv[0]).
pub fn parse_args<I>(args: I) -> Result<CliOptions, CliError>
where
    I: IntoIterator<Item = OsString>,
{
    let mut options = CliOptions::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let text = arg.to_string_lossy().to_string();
        match text.as_str() {
            "--demo" => options.demo = true,
            "-h" | "--help" => options.action = CliAction::Help,
            "-V" | "--version" => options.action = CliAction::Version,
            "--data-dir" => {
                let Some(value) = iter.next() else {
                    return Err(err("--data-dir 缺少目录参数"));
                };
                if value.is_empty() {
                    return Err(err("--data-dir 不能为空"));
                }
                options.data_dir = Some(PathBuf::from(value));
            }
            other if other.starts_with("--data-dir=") => {
                let value = &other["--data-dir=".len()..];
                if value.is_empty() {
                    return Err(err("--data-dir 不能为空"));
                }
                options.data_dir = Some(PathBuf::from(value));
            }
            other => return Err(err(format!("未知参数：{other}"))),
        }
    }
    Ok(options)
}

/// Convenience wrapper using the real process arguments (skipping argv[0]).
pub fn parse_env_args() -> Result<CliOptions, CliError> {
    parse_args(std::env::args_os().skip(1))
}

/// Base application data directory when --data-dir is not supplied.
pub fn default_data_root() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) =
            std::env::var_os("APPDATA").or_else(|| std::env::var_os("LOCALAPPDATA"))
        {
            return PathBuf::from(appdata).join("TermPier");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("TermPier");
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg).join("termpier");
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("termpier");
        }
    }
    std::env::temp_dir().join("TermPier")
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunConfig {
    pub profile: Profile,
    pub demo: bool,
    /// Root that contains the isolated profile directories.
    pub data_root: PathBuf,
    /// This run's isolated directory: root/normal or root/demo.
    pub profile_dir: PathBuf,
    pub db_path: PathBuf,
}

impl RunConfig {
    pub fn from_options(options: &CliOptions) -> Self {
        let profile = if options.demo {
            Profile::Demo
        } else {
            Profile::Normal
        };
        let data_root = options.data_dir.clone().unwrap_or_else(default_data_root);
        let dir = profile_dir(&data_root, profile);
        let db_path = dir.join(DB_FILE_NAME);
        Self {
            profile,
            demo: options.demo,
            data_root,
            profile_dir: dir,
            db_path,
        }
    }
}

pub fn data_root_hint() -> &'static str {
    if cfg!(target_os = "windows") {
        "%APPDATA%\\TermPier"
    } else if cfg!(target_os = "macos") {
        "~/Library/Application Support/TermPier"
    } else {
        "~/.local/share/termpier"
    }
}

pub fn usage() -> String {
    format!(
        "TermPier（栈港）{version} — 按服务器组织终端、文件和数据库的桌面工作台\n\
         当前批次：B01 桌面与工作区（不包含真实 SSH 或数据库连接）\n\n\
         用法:\n  termpier [--demo] [--data-dir <目录>]\n\n\
         选项:\n  --demo               显式进入演示模式：虚构主机 A/B、模拟终端与系统信息，\n                       使用独立配置目录，全程不联网、不执行真实命令\n  --data-dir <目录>    指定配置根目录；程序按 normal/ 与 demo/ 两个子目录隔离保存\n                       默认根目录：{hint}\n  -h, --help           显示本帮助\n  -V, --version        显示版本\n\n\
         正常启动不包含任何预设主机、分组或数据库连接。\n\
         真实 SSH 将在 B02 批次接入；演示内容只存在于 --demo 配置目录。",
        version = env!("CARGO_PKG_VERSION"),
        hint = data_root_hint(),
    )
}

pub fn version_text() -> String {
    format!("termpier {}", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn default_is_normal_mode_without_demo_or_data_override() {
        let o = parse_args(args(&[])).unwrap();
        assert!(!o.demo);
        assert_eq!(o.action, CliAction::Run);
        assert_eq!(o.data_dir, None);
        let run = RunConfig::from_options(&o);
        assert_eq!(run.profile, Profile::Normal);
        assert!(!run.demo);
        assert_eq!(run.profile_dir, run.data_root.join("normal"));
    }

    #[test]
    fn demo_flag_selects_demo_profile() {
        let o = parse_args(args(&["--demo"])).unwrap();
        assert!(o.demo);
        let run = RunConfig::from_options(&o);
        assert_eq!(run.profile, Profile::Demo);
        assert_eq!(run.profile_dir, run.data_root.join("demo"));
    }

    #[test]
    fn data_dir_forms_are_equivalent_and_profiles_stay_separate() {
        let a = parse_args(args(&["--data-dir", "C:\\Temp\\tp-accept", "--demo"])).unwrap();
        let b = parse_args(args(&["--demo", "--data-dir=C:\\Temp\\tp-accept"])).unwrap();
        assert_eq!(a, b);
        let normal = RunConfig::from_options(
            &parse_args(args(&["--data-dir", "C:\\Temp\\tp-accept"])).unwrap(),
        );
        let demo = RunConfig::from_options(&a);
        assert_eq!(normal.data_root, demo.data_root);
        assert_ne!(normal.profile_dir, demo.profile_dir);
        assert_ne!(normal.db_path, demo.db_path);
        assert!(demo.profile_dir.ends_with("demo"));
        assert!(normal.profile_dir.ends_with("normal"));
        assert!(demo.db_path.ends_with(DB_FILE_NAME));
    }

    #[test]
    fn help_and_version_actions_are_recognized() {
        assert_eq!(
            parse_args(args(&["--help"])).unwrap().action,
            CliAction::Help
        );
        assert_eq!(parse_args(args(&["-h"])).unwrap().action, CliAction::Help);
        assert_eq!(
            parse_args(args(&["--version"])).unwrap().action,
            CliAction::Version
        );
        assert_eq!(
            parse_args(args(&["-V"])).unwrap().action,
            CliAction::Version
        );
        assert!(usage().contains("--demo"));
        assert!(usage().contains("--data-dir"));
        assert!(version_text().starts_with("termpier "));
    }

    #[test]
    fn unknown_or_incomplete_arguments_are_errors() {
        assert!(parse_args(args(&["--bogus"])).is_err());
        assert!(parse_args(args(&["--data-dir"])).is_err());
        assert!(parse_args(args(&["--data-dir="])).is_err());
        let err = parse_args(args(&["--unknown"])).unwrap_err();
        assert!(err.to_string().contains("未知参数"));
    }
}
