//! OS credential store access (B03). All operations are blocking and must be
//! called from a worker thread, never from the UI thread.
//!
//! keyring 4.2's v1 facade uses keyring-core with the native platform store:
//! Windows Credential Manager, macOS Keychain, Linux Secret Service (zbus).
//! There is deliberately NO plaintext fallback: any unavailable/failed store is
//! reported to the caller, which keeps the connection on the in-memory "only
//! this time" path.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use zeroize::Zeroizing;

pub const CREDENTIAL_SERVICE: &str = "termpier";

/// User-facing notice while the OS credential store is unavailable. It must
/// always state that only-this-time remains available and that no plaintext
/// credential file is written. Used by the real auth modal.
pub fn unavailable_notice(reason: &str) -> String {
    format!(
        "系统凭据库不可用：{reason}。当前仅可使用「仅本次」；不会写入任何明文凭据文件，其他入口照常可用。"
    )
}

/// User-facing notice when a saved credential reference cannot be read because
/// the OS store is unavailable: fall back to an in-memory prompt only.
pub fn unavailable_fallback_notice(reason: &str) -> String {
    format!(
        "系统凭据库不可用：{reason}。已退回「仅本次使用」；请输入凭据后登录，其他入口照常可用。"
    )
}

/// Local diagnostic/test switch: force the keyring unavailable and prove the
/// in-memory fallback. Never used as a plaintext storage switch.
pub fn forced_unavailable_reason() -> Option<String> {
    std::env::var("TERMPIER_DISABLE_KEYRING")
        .ok()
        .filter(|v| !v.is_empty())
        .map(|_| {
            "系统密钥服务不可用（TERMPIER_DISABLE_KEYRING 已启用，模拟平台凭据库不可用）"
                .to_string()
        })
}

fn describe(error: &keyring::Error) -> String {
    use keyring::Error::*;
    match error {
        NoEntry => "未找到已保存的凭据".to_string(),
        NoStorageAccess(e) => format!("无法访问系统凭据库：{e}"),
        PlatformFailure(e) => format!("系统凭据服务不可用：{e}"),
        NoDefaultStore => "系统凭据库未能初始化或当前平台不支持".to_string(),
        NotSupportedByStore(e) => format!("当前系统凭据库不支持该操作：{e}"),
        BadStoreFormat(e) => format!("系统凭据库格式异常：{e}"),
        TooLong(name, limit) => format!("凭据字段 {name} 超过平台长度限制 {limit}"),
        Invalid(part, why) => format!("凭据库参数无效（{part}）：{why}"),
        Ambiguous(_) => "系统凭据库中存在多个匹配项".to_string(),
        BadEncoding(_) | BadDataFormat(_, _) => "系统凭据库返回的数据无法解码".to_string(),
        other => format!("系统凭据库错误：{other}"),
    }
}

/// Read-only availability check. It initializes the platform store and creates
/// an entry handle without writing anything.
pub fn availability() -> Result<(), String> {
    if let Some(reason) = forced_unavailable_reason() {
        return Err(reason);
    }
    match keyring::Entry::store_status() {
        Ok(()) => keyring::Entry::new(CREDENTIAL_SERVICE, "__termpier_availability_probe__")
            .map(|_| ())
            .map_err(|e| describe(&e)),
        Err(e) => Err(describe(e)),
    }
}

fn entry(reference: &str) -> Result<keyring::Entry, String> {
    keyring::Entry::new(CREDENTIAL_SERVICE, reference).map_err(|e| describe(&e))
}

/// Explicitly save a secret to the OS store. Only called after successful
/// authentication when the user opted in.
pub fn save_secret(reference: &str, secret: &str) -> Result<(), String> {
    if let Some(reason) = forced_unavailable_reason() {
        return Err(reason);
    }
    if secret.is_empty() {
        return Err("没有非空凭据可保存".to_string());
    }
    entry(reference)?
        .set_password(secret)
        .map_err(|e| describe(&e))
}

/// Load a saved secret. Ok(None) means the entry does not exist (the caller
/// should fall back to an in-memory prompt); Err means the store is unavailable
/// or failed, and is always reported explicitly.
pub fn load_secret(reference: &str) -> Result<Option<Zeroizing<String>>, String> {
    if let Some(reason) = forced_unavailable_reason() {
        return Err(reason);
    }
    match entry(reference)?.get_password() {
        Ok(value) => Ok(Some(Zeroizing::new(value))),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(describe(&e)),
    }
}

/// Delete a saved credential. A missing entry is already deleted.
pub fn delete_secret(reference: &str) -> Result<(), String> {
    if let Some(reason) = forced_unavailable_reason() {
        return Err(reason);
    }
    match entry(reference)?.delete_credential() {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(e) => Err(describe(&e)),
    }
}

/// Build the non-secret reference stored in configuration. The secret itself
/// only ever lives in the OS credential store.
pub fn credential_ref(profile_dir: &str, host_id: &str, method_scope: &str) -> String {
    format!("keyring:termpier:{profile_dir}:{host_id}:{method_scope}")
}

pub enum CredentialCommand {
    Probe {
        /// App request id echoed on the result for ownership matching.
        request_id: u64,
    },
    Load {
        request_id: u64,
        host_id: String,
        reference: String,
    },
    Delete {
        request_id: u64,
        host_id: String,
        reference: String,
    },
}

pub enum CredentialResult {
    Probe {
        request_id: u64,
        result: Result<(), String>,
    },
    Loaded {
        request_id: u64,
        host_id: String,
        reference: String,
        result: Result<Option<Zeroizing<String>>, String>,
    },
    Deleted {
        request_id: u64,
        host_id: String,
        reference: String,
        result: Result<(), String>,
    },
}

/// Dedicated background thread for keyring probe/load/delete. Secrets move
/// only in memory through this channel and are never emitted in UI events.
pub struct CredentialWorker {
    tx: Option<Sender<CredentialCommand>>,
    rx: Receiver<CredentialResult>,
    join: Option<JoinHandle<()>>,
}

impl CredentialWorker {
    pub fn spawn() -> Self {
        let (tx, rx_cmd) = mpsc::channel::<CredentialCommand>();
        let (tx_res, rx_res) = mpsc::channel::<CredentialResult>();
        let join = thread::Builder::new()
            .name("termpier-credentials".into())
            .spawn(move || {
                while let Ok(cmd) = rx_cmd.recv() {
                    let result = match cmd {
                        CredentialCommand::Probe { request_id } => CredentialResult::Probe {
                            request_id,
                            result: availability(),
                        },
                        CredentialCommand::Load {
                            request_id,
                            host_id,
                            reference,
                        } => {
                            let r = load_secret(&reference);
                            CredentialResult::Loaded {
                                request_id,
                                host_id,
                                reference,
                                result: r,
                            }
                        }
                        CredentialCommand::Delete {
                            request_id,
                            host_id,
                            reference,
                        } => {
                            let r = delete_secret(&reference);
                            CredentialResult::Deleted {
                                request_id,
                                host_id,
                                reference,
                                result: r,
                            }
                        }
                    };
                    if tx_res.send(result).is_err() {
                        break;
                    }
                }
            })
            .ok();
        Self {
            tx: Some(tx),
            rx: rx_res,
            join,
        }
    }

    pub fn send(&self, command: CredentialCommand) -> bool {
        self.tx
            .as_ref()
            .map(|tx| tx.send(command).is_ok())
            .unwrap_or(false)
    }

    pub fn try_recv(&self) -> Option<CredentialResult> {
        self.rx.try_recv().ok()
    }
}

impl Drop for CredentialWorker {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
