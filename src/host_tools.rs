//! B03 host discovery helpers: local search/filter/tags plus safe SSH config
//! import preview and non-sensitive export. Pure functions; no network and no
//! external commands are executed.

use crate::config::ConfigState;
use crate::m1::errors::{sanitize_json_text, sanitize_text, RedactionTarget};
use crate::model::*;
use serde_json::{json, Value};

pub const SAFE_EXPORT_FORMAT: &str = "termpier-safe-export";
pub const SAFE_EXPORT_VERSION: u32 = 1;

/// Case-insensitive local view filter over name, address, user, tag names and
/// env. `tag` matches the current display name of a stable-ID tag reference
/// (resolved through `config`), never the opaque tag identifier.
pub fn host_matches_filter(
    config: &ConfigState,
    host: &SshHostConfig,
    query: &str,
    favorites_only: bool,
    tag: Option<&str>,
) -> bool {
    if favorites_only && !host.favorite {
        return false;
    }
    let tag_names = config.host_tag_names(host);
    if let Some(tag) = tag.map(str::trim).filter(|t| !t.is_empty()) {
        if !tag_names.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
            return false;
        }
    }
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    let haystack = format!(
        "{} {} {} {} {}",
        host.name,
        host.address,
        host.username,
        host.env.label(),
        tag_names.join(" ")
    )
    .to_lowercase();
    query
        .split_whitespace()
        .all(|token| haystack.contains(token))
}

/// Favorites first, then optionally most recently used, then alphabetical.
pub fn sort_hosts(hosts: &mut [SshHostConfig], recent_first: bool) {
    hosts.sort_by(|a, b| {
        b.favorite
            .cmp(&a.favorite)
            .then_with(|| {
                if recent_first {
                    b.last_used_at.cmp(&a.last_used_at)
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

pub fn normalize_tags(input: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in input.split(['，', ',', ';', '；', '\n', '\r']) {
        let tag = part.trim();
        if tag.is_empty() {
            continue;
        }
        let tag: String = tag.chars().take(32).collect();
        if !out.iter().any(|t| t.eq_ignore_ascii_case(&tag)) {
            out.push(tag);
        }
        if out.len() >= 20 {
            break;
        }
    }
    out
}

pub fn unix_now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Mark a host as recently used (local non-sensitive metadata only).
pub fn mark_host_used(config: &mut ConfigState, host_id: &str, now_secs: u64) -> bool {
    if let Some(host) = config.ssh_hosts.iter_mut().find(|h| h.id == host_id) {
        host.last_used_at = Some(now_secs);
        true
    } else {
        false
    }
}

/// Export only non-sensitive local configuration. Credential references and
/// every secret are omitted. Addresses/usernames/key paths can still be
/// sensitive; the UI must warn before writing this document.
pub fn export_safe_config(config: &ConfigState) -> Result<String, String> {
    let hosts: Vec<Value> = config
        .ssh_hosts
        .iter()
        .map(|h| {
            json!({
                "id": h.id,
                "name": h.name,
                "address": h.address,
                "port": h.port,
                "username": h.username,
                "env": h.env.as_db_str(),
                "group_id": h.group_id,
                "auth_method": h.auth_method.db_str(),
                "identity_file": h.identity_file,
                "favorite": h.favorite,
                "last_used_at": h.last_used_at,
                // Stable IDs are internal references; the human-readable export
                // keeps the accepted tag names resolved from the tag table.
                "tags": config.host_tag_names(h),
                "notes": h.notes,
                "proxy_jump": h.proxy_jump,
                "initial_directory": h.initial_directory,
                "connection_overrides": h.connection_overrides,
            })
        })
        .collect();
    // M1-01: database is out of the 1.0 product scope. Old database rows
    // stay untouched on disk, but the product export no longer publishes them
    // or their groups.
    let ssh_groups: Vec<&Group> = config
        .groups
        .iter()
        .filter(|group| group.kind == GroupKind::Ssh)
        .collect();
    let groups = serde_json::to_value(ssh_groups).map_err(|e| e.to_string())?;
    let doc = json!({
        "format": SAFE_EXPORT_FORMAT,
        "version": SAFE_EXPORT_VERSION,
        "warning": "非敏感配置导出；不包含密码、私钥正文、验证码、系统凭据库内容或凭据引用。地址、用户名、主机名、备注与私钥文件路径也可能敏感。",
        "groups": groups,
        "ssh_hosts": hosts,
    });
    let text = serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())?;
    // M1-08: every exported string passes through the shared redaction layer,
    // including notes, ProxyJump and any future user-controllable field.
    let sanitized = sanitize_json_text(RedactionTarget::Export, &text);
    let value: Value = serde_json::from_str(&sanitized).map_err(|e| e.to_string())?;
    serde_json::to_string_pretty(&value).map_err(|e| e.to_string())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportItem {
    pub name: String,
    pub address: String,
    pub port: u16,
    pub username: String,
    pub identity_file: Option<String>,
    pub line: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportSkipped {
    pub line: Option<usize>,
    pub label: String,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportPreview {
    pub items: Vec<ImportItem>,
    pub skipped: Vec<ImportSkipped>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub imported: usize,
    pub skipped: Vec<ImportSkipped>,
}

#[derive(Default)]
struct RawBlock {
    start_line: usize,
    aliases: Vec<String>,
    hostname: Option<String>,
    port: Option<String>,
    user: Option<String>,
    identity_files: Vec<(usize, String)>,
    extra_skipped: Vec<ImportSkipped>,
    skip_reason: Option<String>,
}

fn strip_quotes(value: &str) -> &str {
    let value = value.trim();
    if value.len() >= 2
        && ((value.starts_with('"') && value.ends_with('"'))
            || (value.starts_with('\'') && value.ends_with('\'')))
    {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn value_is_plain(value: &str) -> bool {
    !value.is_empty()
        && !value.contains('%')
        && !value.contains('$')
        && !value.contains('~')
        && !value.contains(char::from(96))
        && !value.contains('<')
        && !value.contains('>')
}

fn split_directive(line: &str) -> Option<(&str, &str)> {
    let mut parts = line.splitn(2, char::is_whitespace);
    let keyword = parts.next()?.trim();
    let rest = parts.next().unwrap_or("").trim();
    Some((keyword, rest))
}

/// Parse (never execute) a minimal ssh_config. Supports only explicit
/// Host/HostName/Port/User/IdentityFile. Unsupported connection-relevant
/// directives skip the whole Host block; other unknown lines are reported as
/// skipped directives. No wildcard/negated Host pattern is imported.
pub fn parse_ssh_config(input: &str, existing: &ConfigState) -> ImportPreview {
    let mut preview = ImportPreview::default();
    let mut current: Option<RawBlock> = None;

    fn finish(block: Option<RawBlock>, existing: &ConfigState, preview: &mut ImportPreview) {
        let Some(block) = block else {
            return;
        };
        preview.skipped.extend(block.extra_skipped.clone());
        let label = if block.aliases.is_empty() {
            "<Host 块>".to_string()
        } else {
            block.aliases.join(" ")
        };
        if let Some(reason) = block.skip_reason {
            preview.skipped.push(ImportSkipped {
                line: Some(block.start_line),
                label,
                reason,
            });
            return;
        }
        let plain_alias = block.aliases.len() == 1
            && !block.aliases[0].is_empty()
            && !block.aliases[0]
                .chars()
                .any(|c| matches!(c, '*' | '?' | '!' | '[' | ']'));
        if !plain_alias {
            preview.skipped.push(ImportSkipped {
                line: Some(block.start_line),
                label,
                reason: "通配符、否定、多别名或缺失的 Host 模式不导入".to_string(),
            });
            return;
        }
        let name = block.aliases[0].clone();
        let Some(hostname_raw) = block.hostname else {
            preview.skipped.push(ImportSkipped {
                line: Some(block.start_line),
                label: name,
                reason: "缺少明确的 HostName；不猜测地址".to_string(),
            });
            return;
        };
        let hostname = strip_quotes(&hostname_raw).to_string();
        if !value_is_plain(&hostname) || hostname.chars().any(char::is_whitespace) {
            preview.skipped.push(ImportSkipped {
                line: Some(block.start_line),
                label: name,
                reason: "HostName 含变量/命令展开或空白，暂不支持".to_string(),
            });
            return;
        }
        let Some(user_raw) = block.user else {
            preview.skipped.push(ImportSkipped {
                line: Some(block.start_line),
                label: name,
                reason: "缺少明确的 User；不导入".to_string(),
            });
            return;
        };
        let username = strip_quotes(&user_raw).to_string();
        if !value_is_plain(&username) || username.chars().any(char::is_whitespace) {
            preview.skipped.push(ImportSkipped {
                line: Some(block.start_line),
                label: name,
                reason: "User 含变量/命令展开或空白，暂不支持".to_string(),
            });
            return;
        }
        let port = match block.port.as_deref() {
            None => 22,
            Some(raw) => match strip_quotes(raw).parse::<u16>() {
                Ok(port) if port > 0 => port,
                _ => {
                    preview.skipped.push(ImportSkipped {
                        line: Some(block.start_line),
                        label: name,
                        // Do not echo the raw invalid Port value: it may contain
                        // arbitrary (password-like) input. Keep the actionable reason.
                        reason: "端口无效：需为 1–65535 的整数".to_string(),
                    });
                    return;
                }
            },
        };
        let mut identity_file = None;
        for (line, raw) in &block.identity_files {
            let path = strip_quotes(raw).to_string();
            if !value_is_plain(&path) {
                preview.skipped.push(ImportSkipped {
                    line: Some(*line),
                    label: name.clone(),
                    reason: "IdentityFile 含变量/命令展开，暂不支持".to_string(),
                });
                continue;
            }
            if identity_file.is_none() {
                identity_file = Some(path);
            } else {
                preview.skipped.push(ImportSkipped {
                    line: Some(*line),
                    label: name.clone(),
                    reason: "首批仅支持一个 IdentityFile，其余已跳过".to_string(),
                });
            }
        }
        let duplicate_existing_name = existing
            .ssh_hosts
            .iter()
            .any(|h| h.name.eq_ignore_ascii_case(&name));
        let duplicate_preview = preview
            .items
            .iter()
            .any(|item| item.name.eq_ignore_ascii_case(&name));
        let same_endpoint = existing.ssh_hosts.iter().any(|h| {
            h.address.eq_ignore_ascii_case(&hostname)
                && h.port == port
                && h.username.eq_ignore_ascii_case(&username)
        });
        let same_endpoint_preview = preview.items.iter().any(|item| {
            item.address.eq_ignore_ascii_case(&hostname)
                && item.port == port
                && item.username.eq_ignore_ascii_case(&username)
        });
        if duplicate_existing_name || duplicate_preview {
            preview.skipped.push(ImportSkipped {
                line: Some(block.start_line),
                label: name,
                reason: "与已有主机或前面预览项同名，未导入".to_string(),
            });
            return;
        }
        if same_endpoint || same_endpoint_preview {
            preview.skipped.push(ImportSkipped {
                line: Some(block.start_line),
                label: name,
                reason: "与已有主机或前面预览项的地址/端口/用户相同，可能重复，未导入".to_string(),
            });
            return;
        }
        preview.items.push(ImportItem {
            name,
            address: hostname,
            port,
            username,
            identity_file,
            line: block.start_line,
        });
    }

    for (idx, raw_line) in input.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((keyword, rest_raw)) = split_directive(line) else {
            continue;
        };
        let keyword_lc = keyword.to_lowercase();
        let rest = rest_raw.trim();
        if keyword_lc == "host" {
            finish(current.take(), existing, &mut preview);
            let mut block = RawBlock {
                start_line: line_no,
                ..Default::default()
            };
            block.aliases = strip_quotes(rest)
                .split_whitespace()
                .map(|s| s.trim_matches('"').trim_matches('\'').to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if block.aliases.is_empty() {
                block.skip_reason = Some("Host 模式为空，不导入".to_string());
            }
            current = Some(block);
            continue;
        }
        let Some(block) = current.as_mut() else {
            preview.skipped.push(ImportSkipped {
                line: Some(line_no),
                label: keyword.to_string(),
                reason: "Host 块之外的选项未导入".to_string(),
            });
            continue;
        };
        match keyword_lc.as_str() {
            "hostname" => {
                if block.hostname.is_some() {
                    block.extra_skipped.push(ImportSkipped {
                        line: Some(line_no),
                        label: block.aliases.join(" "),
                        reason: "重复的 HostName，仅采用第一个".to_string(),
                    });
                } else {
                    block.hostname = Some(strip_quotes(rest).to_string());
                }
            }
            "port" => {
                if block.port.is_some() {
                    block.extra_skipped.push(ImportSkipped {
                        line: Some(line_no),
                        label: block.aliases.join(" "),
                        reason: "重复的 Port，仅采用第一个".to_string(),
                    });
                } else {
                    block.port = Some(strip_quotes(rest).to_string());
                }
            }
            "user" => {
                if block.user.is_some() {
                    block.extra_skipped.push(ImportSkipped {
                        line: Some(line_no),
                        label: block.aliases.join(" "),
                        reason: "重复的 User，仅采用第一个".to_string(),
                    });
                } else {
                    block.user = Some(strip_quotes(rest).to_string());
                }
            }
            "identityfile" => block
                .identity_files
                .push((line_no, strip_quotes(rest).to_string())),
            "include"
            | "match"
            | "proxycommand"
            | "proxyjump"
            | "localforward"
            | "remoteforward"
            | "dynamicforward"
            | "identityagent"
            | "certificatefile"
            | "canonicalizehostname"
            | "controlmaster"
            | "controlpath"
            | "remotecommand"
            | "requesttty"
            | "sessiontype"
            | "forkafterauthentication" => {
                block.skip_reason = Some(format!(
                    "包含当前不支持的连接相关指令：{keyword}（不执行外部命令；整块跳过）"
                ));
            }
            _ => block.extra_skipped.push(ImportSkipped {
                line: Some(line_no),
                label: block.aliases.join(" "),
                reason: format!("暂不支持的指令：{keyword}（已跳过该指令）"),
            }),
        }
    }
    finish(current.take(), existing, &mut preview);
    // Defense in depth at the import source: every skipped label/reason is
    // shown in the preview, so all of them pass through the shared redactor.
    for skipped in &mut preview.skipped {
        skipped.label = sanitize_text(&skipped.label);
        skipped.reason = sanitize_text(&skipped.reason);
    }
    preview
}

/// Apply a previously previewed import to a config in memory. Caller persists
/// after this returns; duplicate checks are re-run defensively.
pub fn apply_import(config: &mut ConfigState, preview: &ImportPreview) -> ImportReport {
    let mut report = ImportReport::default();
    for item in &preview.items {
        let duplicate_name = config
            .ssh_hosts
            .iter()
            .any(|h| h.name.eq_ignore_ascii_case(&item.name));
        let duplicate_endpoint = config.ssh_hosts.iter().any(|h| {
            h.address.eq_ignore_ascii_case(&item.address)
                && h.port == item.port
                && h.username.eq_ignore_ascii_case(&item.username)
        });
        if duplicate_name || duplicate_endpoint {
            report.skipped.push(ImportSkipped {
                line: Some(item.line),
                label: item.name.clone(),
                reason: if duplicate_name {
                    "与已有主机同名，未导入".to_string()
                } else {
                    "与已有主机的地址/端口/用户相同，未导入".to_string()
                },
            });
            continue;
        }
        let draft = SshHostDraft {
            name: item.name.clone(),
            address: item.address.clone(),
            port: item.port,
            username: item.username.clone(),
            env: EnvTag::Unmarked,
            group_id: None,
        };
        match config.add_ssh_host(draft) {
            Ok(host) => {
                if let Some(host_mut) = config.ssh_hosts.iter_mut().find(|h| h.id == host.id) {
                    if let Some(path) = &item.identity_file {
                        host_mut.auth_method = AuthMethod::PublicKey;
                        host_mut.identity_file = Some(path.clone());
                    }
                }
                report.imported += 1;
            }
            Err(err) => report.skipped.push(ImportSkipped {
                line: Some(item.line),
                label: item.name.clone(),
                reason: format!("导入失败：{err}"),
            }),
        }
    }
    for skipped in &mut report.skipped {
        skipped.label = sanitize_text(&skipped.label);
        skipped.reason = sanitize_text(&skipped.reason);
    }
    report
}
