//! Pure configuration operations: groups and non-sensitive connection profiles.
//!
//! Keeping these rules independent of egui and SQLite makes them deterministic
//! and directly testable. Persistence is handled by crate::store, UI by crate::app.

use crate::model::*;
use std::collections::BTreeSet;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    EmptyField(&'static str),
    InvalidPort,
    DuplicateGroupName(String),
    GroupNotFound,
    GroupKindMismatch,
    GroupCycle,
    HostNotFound,
    DbConfigNotFound,
    InvalidHost,
    InvalidJump(&'static str),
    GroupDeleteNameConflict {
        group: String,
        conflicts: Vec<String>,
    },
    TagNotFound(String),
    DuplicateTagName(String),
    DuplicateHostTag(TagId),
    HostInUse {
        host_name: String,
        workspaces: Vec<String>,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::EmptyField(field) => write!(f, "{field}不能为空"),
            ConfigError::InvalidPort => write!(f, "端口必须在 1–65535 之间"),
            ConfigError::DuplicateGroupName(name) => {
                write!(f, "同一级下已存在分组「{name}」，请换一个名称")
            }
            ConfigError::GroupNotFound => write!(f, "分组不存在或已被删除"),
            ConfigError::GroupKindMismatch => write!(f, "不能使用其他模块的分组"),
            ConfigError::GroupCycle => write!(f, "不能把分组移动到它自己或它的子分组下"),
            ConfigError::HostNotFound => write!(f, "主机配置不存在或已被删除"),
            ConfigError::DbConfigNotFound => write!(f, "数据库连接不存在或已被删除"),
            ConfigError::InvalidJump(reason) => f.write_str(reason),
            ConfigError::InvalidHost => write!(
                f,
                "主机地址格式无效：仅填写主机名或 IPv4 / IPv6 地址，不要包含协议、用户名、密码、路径、查询参数或端口"
            ),
            ConfigError::GroupDeleteNameConflict { group, conflicts } => write!(
                f,
                "无法删除分组「{group}」：上移后「{}」会与目标层级的已有分组重名。请先重命名或移动冲突的子组。",
                conflicts.join("」、「")
            ),
            ConfigError::TagNotFound(id) => write!(f, "标签不存在或已被删除：{id}"),
            ConfigError::DuplicateTagName(name) => {
                write!(f, "已存在同名标签「{name}」，请换一个名称")
            }
            ConfigError::DuplicateHostTag(id) => write!(f, "主机标签引用重复：{id}"),
            ConfigError::HostInUse {
                host_name,
                workspaces,
            } => write!(
                f,
                "主机配置「{host_name}」仍被工作区使用（{}），不能删除；请先关闭这些工作区",
                workspaces.join("、")
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Summary returned by a group deletion. All members are retained; they move
/// to the deleted group's parent (or to ungrouped when it was top level).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupDeleteReport {
    pub group_id: String,
    pub group_name: String,
    pub new_parent_id: Option<String>,
    pub moved_subgroups: usize,
    pub moved_ssh_hosts: usize,
    pub moved_db_configs: usize,
}

/// Summary returned by deleting a tag definition. Hosts are kept; only the
/// now-invalid tag references are removed from them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagDeleteReport {
    pub tag_id: TagId,
    pub tag_name: String,
    pub removed_host_refs: usize,
}

/// What a delete-host confirmation would show: the exact host snapshot and
/// every open workspace that still uses it. M1 currently exposes no delete-host
/// UI entry; this scope is the model contract that any future entry must use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDeleteScope {
    pub host: SshHostConfig,
    /// Sorted workspace IDs (Runtime::workspace_ids) using this host config.
    pub using_workspaces: Vec<String>,
}

impl HostDeleteScope {
    pub fn is_in_use(&self) -> bool {
        !self.using_workspaces.is_empty()
    }
}

/// Result of deleting a host configuration that was not in use. Tag
/// definitions and independent known-host trust records are not deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDeleteReport {
    pub host_id: String,
    pub host_name: String,
    pub removed_tag_refs: usize,
}

/// Longest tag display name kept by the M1 tag CRUD (matching the legacy
/// comma-separated tag editor's 32-character limit).
pub const MAX_TAG_NAME_CHARS: usize = 32;
/// A host may reference at most this many distinct tags (legacy editor limit).
pub const MAX_TAGS_PER_HOST: usize = 20;

/// All persistent configuration in one value: the exact data plus the
/// persisted revision it was loaded from (or last saved at).
///
/// The revision travels with the data; it is deliberately not part of
/// equality because it is bookkeeping, not configuration content. A snapshot
/// is never given a newer revision just because some other read happened.
#[derive(Debug, Clone, Default)]
pub struct ConfigState {
    pub groups: Vec<Group>,
    /// Reusable tag definitions with stable `TagId`s. Hosts reference these
    /// IDs; renaming a tag never rewrites host rows.
    pub tags: Vec<Tag>,
    pub ssh_hosts: Vec<SshHostConfig>,
    pub db_configs: Vec<DbConfig>,
    /// Revision this snapshot is based on. 0 for a fresh/default state.
    snapshot_rev: i64,
}

impl PartialEq for ConfigState {
    fn eq(&self, other: &Self) -> bool {
        self.groups == other.groups
            && self.tags == other.tags
            && self.ssh_hosts == other.ssh_hosts
            && self.db_configs == other.db_configs
    }
}

impl ConfigState {
    /// Revision of this configuration snapshot. Pass this snapshot to
    /// `Store::save_config` to make the compare-and-set explicit.
    pub fn revision(&self) -> i64 {
        self.snapshot_rev
    }

    pub(crate) fn set_revision(&mut self, revision: i64) {
        self.snapshot_rev = revision;
    }
}

fn clean(raw: &str) -> String {
    raw.trim().to_string()
}

/// Whether a host field is a plain hostname, IPv4 address or IPv6 literal.
/// URL schemes, userinfo, passwords, connection strings, paths, queries,
/// fragments, explicit ports and whitespace are rejected so a pasted URI can
/// never be persisted or echoed as a host address.
pub fn is_valid_host_address(raw: &str) -> bool {
    let host = raw.trim();
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.starts_with('[') || host.ends_with(']') {
        if !(host.starts_with('[') && host.ends_with(']')) {
            return false;
        }
        let inner = &host[1..host.len() - 1];
        return inner.parse::<std::net::Ipv6Addr>().is_ok();
    }
    if host.parse::<std::net::Ipv4Addr>().is_ok() {
        return true;
    }
    if host.contains(':') {
        return host.parse::<std::net::Ipv6Addr>().is_ok();
    }
    let trimmed = host.strip_suffix('.').unwrap_or(host);
    if trimmed.is_empty() {
        return false;
    }
    let mut label_count = 0usize;
    for label in trimmed.split('.') {
        label_count += 1;
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        let bytes = label.as_bytes();
        if bytes.first() == Some(&b'-') || bytes.last() == Some(&b'-') {
            return false;
        }
        if !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
        {
            return false;
        }
    }
    label_count >= 1
}

/// Host value that is safe to display. Invalid values loaded from an older or
/// externally edited database are masked instead of being echoed in the UI.
pub fn display_host_address(raw: &str) -> &str {
    if is_valid_host_address(raw) {
        raw
    } else {
        "（地址格式异常，已隐藏，请重新编辑）"
    }
}

fn required(raw: &str, field: &'static str) -> Result<String, ConfigError> {
    let v = clean(raw);
    if v.is_empty() {
        Err(ConfigError::EmptyField(field))
    } else {
        Ok(v)
    }
}

fn trim_optional(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

fn normalize_tag_name(raw: &str) -> Result<String, ConfigError> {
    let name = required(raw, "标签名称")?;
    Ok(name.chars().take(MAX_TAG_NAME_CHARS).collect())
}

impl ConfigState {
    pub fn group(&self, id: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }

    pub fn host(&self, id: &str) -> Option<&SshHostConfig> {
        self.ssh_hosts.iter().find(|h| h.id == id)
    }

    pub fn db_config(&self, id: &str) -> Option<&DbConfig> {
        self.db_configs.iter().find(|c| c.id == id)
    }

    pub fn groups_of(&self, kind: GroupKind) -> Vec<&Group> {
        self.groups.iter().filter(|g| g.kind == kind).collect()
    }

    /// Direct child groups under parent (None means top level).
    pub fn child_groups(&self, kind: GroupKind, parent: Option<&str>) -> Vec<&Group> {
        self.groups
            .iter()
            .filter(|g| g.kind == kind && g.parent_id.as_deref() == parent)
            .collect()
    }

    /// Direct hosts in a group (None means ungrouped).
    pub fn hosts_in_group(&self, group: Option<&str>) -> Vec<&SshHostConfig> {
        self.ssh_hosts
            .iter()
            .filter(|h| h.group_id.as_deref() == group)
            .collect()
    }

    pub fn db_configs_in_group(&self, group: Option<&str>) -> Vec<&DbConfig> {
        self.db_configs
            .iter()
            .filter(|c| c.group_id.as_deref() == group)
            .collect()
    }

    fn name_taken(
        &self,
        kind: GroupKind,
        parent: Option<&str>,
        name: &str,
        exclude_id: Option<&str>,
    ) -> bool {
        let wanted = name.to_lowercase();
        self.groups.iter().any(|g| {
            g.kind == kind
                && g.parent_id.as_deref() == parent
                && g.name.to_lowercase() == wanted
                && Some(g.id.as_str()) != exclude_id
        })
    }

    fn validate_group_ref(
        &self,
        kind: GroupKind,
        group_id: Option<&str>,
    ) -> Result<Option<String>, ConfigError> {
        match group_id {
            None => Ok(None),
            Some(id) if id.trim().is_empty() => Ok(None),
            Some(id) => match self.group(id) {
                None => Err(ConfigError::GroupNotFound),
                Some(g) if g.kind != kind => Err(ConfigError::GroupKindMismatch),
                Some(g) => Ok(Some(g.id.clone())),
            },
        }
    }

    /// Is candidate a descendant of ancestor (or equal)? Used to prevent cycles.
    pub fn is_same_or_descendant(&self, candidate: &str, ancestor: &str) -> bool {
        let mut cursor = Some(candidate.to_string());
        let mut hops = 0usize;
        while let Some(id) = cursor {
            if id == ancestor {
                return true;
            }
            hops += 1;
            if hops > self.groups.len() + 1 {
                return false;
            }
            cursor = self.group(&id).and_then(|g| g.parent_id.clone());
        }
        false
    }

    /// Display path such as "测试环境 / 子分组". Stops on malformed cycles.
    pub fn group_path(&self, id: &str) -> String {
        let mut parts = Vec::new();
        let mut cursor = Some(id.to_string());
        let mut hops = 0usize;
        while let Some(cid) = cursor {
            let Some(group) = self.group(&cid) else { break };
            parts.push(group.name.clone());
            hops += 1;
            if hops > self.groups.len() + 1 {
                break;
            }
            cursor = group.parent_id.clone();
        }
        parts.reverse();
        parts.join(" / ")
    }

    pub fn add_group(
        &mut self,
        kind: GroupKind,
        raw_name: &str,
        parent_id: Option<&str>,
    ) -> Result<Group, ConfigError> {
        let name = required(raw_name, "分组名称")?;
        let parent = self.validate_group_ref(kind, parent_id)?;
        if self.name_taken(kind, parent.as_deref(), &name, None) {
            return Err(ConfigError::DuplicateGroupName(name));
        }
        let group = Group {
            id: new_id("grp"),
            kind,
            parent_id: parent,
            name,
        };
        self.groups.push(group.clone());
        Ok(group)
    }

    pub fn rename_group(
        &mut self,
        kind: GroupKind,
        id: &str,
        raw_name: &str,
    ) -> Result<(), ConfigError> {
        let name = required(raw_name, "分组名称")?;
        let Some(current) = self.group(id) else {
            return Err(ConfigError::GroupNotFound);
        };
        if current.kind != kind {
            return Err(ConfigError::GroupKindMismatch);
        }
        let parent = current.parent_id.clone();
        if self.name_taken(kind, parent.as_deref(), &name, Some(id)) {
            return Err(ConfigError::DuplicateGroupName(name));
        }
        if let Some(group) = self.groups.iter_mut().find(|g| g.id == id) {
            group.name = name;
        }
        Ok(())
    }

    pub fn move_group(
        &mut self,
        kind: GroupKind,
        id: &str,
        new_parent_id: Option<&str>,
    ) -> Result<(), ConfigError> {
        let Some(current) = self.group(id) else {
            return Err(ConfigError::GroupNotFound);
        };
        if current.kind != kind {
            return Err(ConfigError::GroupKindMismatch);
        }
        let new_parent = self.validate_group_ref(kind, new_parent_id)?;
        if let Some(ref parent) = new_parent {
            if self.is_same_or_descendant(parent, id) {
                return Err(ConfigError::GroupCycle);
            }
        }
        let name = current.name.clone();
        if self.name_taken(kind, new_parent.as_deref(), &name, Some(id)) {
            return Err(ConfigError::DuplicateGroupName(name));
        }
        if let Some(group) = self.groups.iter_mut().find(|g| g.id == id) {
            group.parent_id = new_parent;
        }
        Ok(())
    }

    /// Deletes a group. Direct child groups and members are moved to the
    /// deleted group's parent; nothing else is deleted.
    pub fn delete_group(
        &mut self,
        kind: GroupKind,
        id: &str,
    ) -> Result<GroupDeleteReport, ConfigError> {
        let Some(pos) = self.groups.iter().position(|g| g.id == id) else {
            return Err(ConfigError::GroupNotFound);
        };
        if self.groups[pos].kind != kind {
            return Err(ConfigError::GroupKindMismatch);
        }
        let group = self.groups[pos].clone();
        let conflicts = self.delete_group_conflicts(kind, id);
        if !conflicts.is_empty() {
            return Err(ConfigError::GroupDeleteNameConflict {
                group: group.name,
                conflicts,
            });
        }
        let parent = group.parent_id.clone();
        let mut moved_subgroups = 0usize;
        for g in self.groups.iter_mut() {
            if g.parent_id.as_deref() == Some(id) {
                g.parent_id = parent.clone();
                moved_subgroups += 1;
            }
        }
        let mut moved_ssh_hosts = 0usize;
        let mut moved_db_configs = 0usize;
        if kind == GroupKind::Ssh {
            for h in self.ssh_hosts.iter_mut() {
                if h.group_id.as_deref() == Some(id) {
                    h.group_id = parent.clone();
                    moved_ssh_hosts += 1;
                }
            }
        } else {
            for c in self.db_configs.iter_mut() {
                if c.group_id.as_deref() == Some(id) {
                    c.group_id = parent.clone();
                    moved_db_configs += 1;
                }
            }
        }
        self.groups.remove(pos);
        Ok(GroupDeleteReport {
            group_id: id.to_string(),
            group_name: group.name,
            new_parent_id: parent,
            moved_subgroups,
            moved_ssh_hosts,
            moved_db_configs,
        })
    }

    /// Names of direct child groups that would collide with an existing group
    /// if their parent were deleted and they were moved up one level.
    pub fn delete_group_conflicts(&self, kind: GroupKind, id: &str) -> Vec<String> {
        let Some(group) = self.group(id) else {
            return Vec::new();
        };
        if group.kind != kind {
            return Vec::new();
        }
        let parent = group.parent_id.as_deref();
        let mut conflicts = Vec::new();
        for child in self
            .groups
            .iter()
            .filter(|g| g.parent_id.as_deref() == Some(id))
        {
            let wanted = child.name.to_lowercase();
            let clash = self.groups.iter().any(|g| {
                g.kind == child.kind
                    && g.parent_id.as_deref() == parent
                    && g.id != id
                    && g.name.to_lowercase() == wanted
            });
            if clash {
                conflicts.push(child.name.clone());
            }
        }
        conflicts.sort();
        conflicts.dedup();
        conflicts
    }

    /// Everything the delete confirmation promises the user: the exact group
    /// row, its displayed path, destination, direct child-group IDs and direct
    /// member IDs (plus any name-conflict list). Equal counts are not enough:
    /// swapping one member for another produces a different ID set.
    pub fn delete_group_scope(&self, kind: GroupKind, id: &str) -> Option<GroupDeleteScope> {
        let group = self.group(id)?.clone();
        if group.kind != kind {
            return None;
        }
        let path = self.group_path(id);
        let destination_parent = group.parent_id.clone();
        let destination_label = match &destination_parent {
            Some(parent) => format!("上级分组「{}」", self.group_path(parent)),
            None => "顶层（未分组）".to_string(),
        };
        let mut subgroup_ids: Vec<String> = self
            .groups
            .iter()
            .filter(|g| g.parent_id.as_deref() == Some(id))
            .map(|g| g.id.clone())
            .collect();
        subgroup_ids.sort();
        let mut member_ids: Vec<String> = match kind {
            GroupKind::Ssh => self
                .ssh_hosts
                .iter()
                .filter(|h| h.group_id.as_deref() == Some(id))
                .map(|h| h.id.clone())
                .collect(),
            GroupKind::Database => self
                .db_configs
                .iter()
                .filter(|c| c.group_id.as_deref() == Some(id))
                .map(|c| c.id.clone())
                .collect(),
        };
        member_ids.sort();
        let mut conflicts = self.delete_group_conflicts(kind, id);
        conflicts.sort();
        Some(GroupDeleteScope {
            kind,
            group,
            path,
            destination_parent,
            destination_label,
            subgroup_ids,
            member_ids,
            conflicts,
        })
    }

    fn normalize_ssh_draft(&self, draft: SshHostDraft) -> Result<SshHostDraft, ConfigError> {
        let name = required(&draft.name, "主机名称")?;
        let address = required(&draft.address, "主机地址")?;
        if !is_valid_host_address(&address) {
            return Err(ConfigError::InvalidHost);
        }
        if draft.port == 0 {
            return Err(ConfigError::InvalidPort);
        }
        let username = required(&draft.username, "登录用户")?;
        let group_id = self.validate_group_ref(GroupKind::Ssh, draft.group_id.as_deref())?;
        Ok(SshHostDraft {
            name,
            address,
            port: draft.port,
            username,
            env: draft.env,
            group_id,
        })
    }

    pub fn add_ssh_host(&mut self, draft: SshHostDraft) -> Result<SshHostConfig, ConfigError> {
        let draft = self.normalize_ssh_draft(draft)?;
        let host = SshHostConfig {
            id: new_id("host"),
            name: draft.name,
            address: draft.address,
            port: draft.port,
            username: draft.username,
            env: draft.env,
            group_id: draft.group_id,
            auth_method: AuthMethod::Password,
            identity_file: None,
            credential_ref: None,
            favorite: false,
            last_used_at: None,
            tags: Vec::new(),
            notes: String::new(),
            proxy_jump: None,
            initial_directory: None,
            connection_overrides: ConnectionOverrides::default(),
        };
        self.ssh_hosts.push(host.clone());
        Ok(host)
    }

    pub fn update_ssh_host(&mut self, id: &str, draft: SshHostDraft) -> Result<(), ConfigError> {
        if self.host(id).is_none() {
            return Err(ConfigError::HostNotFound);
        }
        let draft = self.normalize_ssh_draft(draft)?;
        if let Some(host) = self.ssh_hosts.iter_mut().find(|h| h.id == id) {
            host.name = draft.name;
            host.address = draft.address;
            host.port = draft.port;
            host.username = draft.username;
            host.env = draft.env;
            host.group_id = draft.group_id;
        }
        Ok(())
    }

    /// Moves a host between SSH groups. Identity, environment and workspace are unchanged.
    pub fn move_ssh_host(&mut self, id: &str, group_id: Option<&str>) -> Result<(), ConfigError> {
        if self.host(id).is_none() {
            return Err(ConfigError::HostNotFound);
        }
        let group = self.validate_group_ref(GroupKind::Ssh, group_id)?;
        if let Some(host) = self.ssh_hosts.iter_mut().find(|h| h.id == id) {
            host.group_id = group;
        }
        Ok(())
    }

    // ------------------------------------------------------------ M1 tags

    /// Finds a tag definition by its stable identifier.
    pub fn tag(&self, id: &str) -> Option<&Tag> {
        self.tags.iter().find(|t| t.id.as_str() == id)
    }

    /// Finds a tag definition by display name (trimmed, ASCII case-insensitive).
    pub fn tag_by_name(&self, name: &str) -> Option<&Tag> {
        let wanted = name.trim();
        self.tags
            .iter()
            .find(|t| t.name.eq_ignore_ascii_case(wanted))
    }

    fn tag_name_taken(&self, name: &str, exclude_id: Option<&str>) -> bool {
        self.tags
            .iter()
            .any(|t| t.name.eq_ignore_ascii_case(name) && Some(t.id.as_str()) != exclude_id)
    }

    /// Resolves stable host tag references to their current display names, in
    /// the host's assignment order. Dangling references are skipped on read
    /// (validation rejects them before any write).
    pub fn host_tag_names(&self, host: &SshHostConfig) -> Vec<String> {
        host.tags
            .iter()
            .filter_map(|id| self.tag(id.as_str()).map(|tag| tag.name.clone()))
            .collect()
    }

    /// Creates a reusable tag definition. The name is trimmed, truncated to
    /// [`MAX_TAG_NAME_CHARS`] characters and unique case-insensitively. The
    /// generated [`TagId`] is stable across every later rename.
    pub fn add_tag(&mut self, raw_name: &str) -> Result<Tag, ConfigError> {
        let name = normalize_tag_name(raw_name)?;
        if self.tag_name_taken(&name, None) {
            return Err(ConfigError::DuplicateTagName(name));
        }
        let tag = Tag {
            id: TagId::generate(),
            name,
        };
        self.tags.push(tag.clone());
        Ok(tag)
    }

    /// Renames a tag. Only the display name changes: its `TagId` and every
    /// host reference to it stay untouched.
    pub fn rename_tag(&mut self, id: &str, raw_name: &str) -> Result<(), ConfigError> {
        let name = normalize_tag_name(raw_name)?;
        if self.tag(id).is_none() {
            return Err(ConfigError::TagNotFound(id.to_string()));
        }
        if self.tag_name_taken(&name, Some(id)) {
            return Err(ConfigError::DuplicateTagName(name));
        }
        if let Some(tag) = self.tags.iter_mut().find(|t| t.id.as_str() == id) {
            tag.name = name;
        }
        Ok(())
    }

    /// Deletes a tag definition. Hosts stay; each host reference to the tag is
    /// removed and reported. Invalid references therefore never survive.
    pub fn delete_tag(&mut self, id: &str) -> Result<TagDeleteReport, ConfigError> {
        let Some(pos) = self.tags.iter().position(|t| t.id.as_str() == id) else {
            return Err(ConfigError::TagNotFound(id.to_string()));
        };
        let tag = self.tags.remove(pos);
        let mut removed_host_refs = 0usize;
        for host in &mut self.ssh_hosts {
            let before = host.tags.len();
            host.tags.retain(|tag_id| tag_id != &tag.id);
            removed_host_refs += before - host.tags.len();
        }
        Ok(TagDeleteReport {
            tag_id: tag.id,
            tag_name: tag.name,
            removed_host_refs,
        })
    }

    /// Validates host tag references: every ID must name an existing tag and
    /// no ID may appear twice. Nothing is modified on error.
    pub fn validate_host_tag_refs(&self, tag_ids: &[TagId]) -> Result<(), ConfigError> {
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        for id in tag_ids {
            if self.tags.iter().all(|tag| &tag.id != id) {
                return Err(ConfigError::TagNotFound(id.to_string()));
            }
            if !seen.insert(id.as_str()) {
                return Err(ConfigError::DuplicateHostTag(id.clone()));
            }
        }
        Ok(())
    }

    /// Replaces a host's tag assignments using stable tag IDs. Unknown or
    /// duplicate references are rejected without changing any host.
    pub fn set_ssh_host_tags(
        &mut self,
        host_id: &str,
        tag_ids: &[TagId],
    ) -> Result<(), ConfigError> {
        if self.host(host_id).is_none() {
            return Err(ConfigError::HostNotFound);
        }
        self.validate_host_tag_refs(tag_ids)?;
        if let Some(host) = self.ssh_hosts.iter_mut().find(|h| h.id == host_id) {
            host.tags = tag_ids.to_vec();
        }
        Ok(())
    }

    /// Replaces a host's tag assignments by display names: existing tags are
    /// reused (stable IDs preserved) and only genuinely new names create a new
    /// tag definition. This is the legacy comma-separated tag editor path made
    /// stable-ID safe. Empty names are ignored and at most
    /// [`MAX_TAGS_PER_HOST`] distinct names are kept.
    pub fn set_ssh_host_tag_names(
        &mut self,
        host_id: &str,
        names: &[String],
    ) -> Result<Vec<TagId>, ConfigError> {
        if self.host(host_id).is_none() {
            return Err(ConfigError::HostNotFound);
        }
        let mut normalized: Vec<String> = Vec::new();
        for raw in names {
            let name = normalize_tag_name(raw)?;
            if normalized
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&name))
            {
                continue;
            }
            normalized.push(name);
            if normalized.len() >= MAX_TAGS_PER_HOST {
                break;
            }
        }
        let mut ids: Vec<TagId> = Vec::new();
        for name in normalized {
            let existing_id = self.tag_by_name(&name).map(|tag| tag.id.clone());
            match existing_id {
                Some(id) => ids.push(id),
                None => ids.push(self.add_tag(&name)?.id),
            }
        }
        self.validate_host_tag_refs(&ids)?;
        if let Some(host) = self.ssh_hosts.iter_mut().find(|h| h.id == host_id) {
            host.tags = ids.clone();
        }
        Ok(ids)
    }

    /// Validates the whole tag graph: unique tag IDs and names, and every host
    /// reference pointing to an existing tag with no duplicates. Store::save
    /// invokes this before writing a snapshot so a hand-mutated ConfigState
    /// cannot persist dangling or duplicate tag references.
    pub fn validate_tags(&self) -> Result<(), ConfigError> {
        let mut ids: BTreeSet<&str> = BTreeSet::new();
        let mut names: Vec<&str> = Vec::new();
        for tag in &self.tags {
            if !ids.insert(tag.id.as_str()) {
                return Err(ConfigError::DuplicateHostTag(tag.id.clone()));
            }
            if names
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&tag.name))
            {
                return Err(ConfigError::DuplicateTagName(tag.name.clone()));
            }
            names.push(&tag.name);
        }
        for host in &self.ssh_hosts {
            self.validate_host_tag_refs(&host.tags)?;
        }
        Ok(())
    }

    // ------------------------------------------- M1 full-field host CRUD

    fn validate_ssh_host_details(
        &self,
        details: SshHostDetails,
    ) -> Result<SshHostDetails, ConfigError> {
        let core = self.normalize_ssh_draft(SshHostDraft {
            name: details.name,
            address: details.address,
            port: details.port,
            username: details.username,
            env: details.env,
            group_id: details.group_id,
        })?;
        self.validate_host_tag_refs(&details.tags)?;
        Ok(SshHostDetails {
            name: core.name,
            address: core.address,
            port: core.port,
            username: core.username,
            env: core.env,
            group_id: core.group_id,
            auth_method: details.auth_method,
            identity_file: trim_optional(details.identity_file),
            credential_ref: trim_optional(details.credential_ref),
            favorite: details.favorite,
            notes: details.notes.trim().to_string(),
            proxy_jump: trim_optional(details.proxy_jump),
            initial_directory: trim_optional(details.initial_directory),
            connection_overrides: details.connection_overrides,
            tags: details.tags,
        })
    }

    /// Creates a host with every editable M1 field validated and stored.
    pub fn add_ssh_host_with_details(
        &mut self,
        details: SshHostDetails,
    ) -> Result<SshHostConfig, ConfigError> {
        let details = self.validate_ssh_host_details(details)?;
        let host = SshHostConfig {
            id: new_id("host"),
            name: details.name,
            address: details.address,
            port: details.port,
            username: details.username,
            env: details.env,
            group_id: details.group_id,
            auth_method: details.auth_method,
            identity_file: details.identity_file,
            credential_ref: details.credential_ref,
            favorite: details.favorite,
            last_used_at: None,
            tags: details.tags,
            notes: details.notes,
            proxy_jump: details.proxy_jump,
            initial_directory: details.initial_directory,
            connection_overrides: details.connection_overrides,
        };
        self.ssh_hosts.push(host.clone());
        Ok(host)
    }

    /// Replaces every editable field of an existing host. Identity and
    /// `last_used_at` stay intact; unknown/duplicate tag references are
    /// rejected before any field is changed.
    pub fn update_ssh_host_details(
        &mut self,
        id: &str,
        details: SshHostDetails,
    ) -> Result<(), ConfigError> {
        if self.host(id).is_none() {
            return Err(ConfigError::HostNotFound);
        }
        let details = self.validate_ssh_host_details(details)?;
        if let Some(host) = self.ssh_hosts.iter_mut().find(|h| h.id == id) {
            host.name = details.name;
            host.address = details.address;
            host.port = details.port;
            host.username = details.username;
            host.env = details.env;
            host.group_id = details.group_id;
            host.auth_method = details.auth_method;
            host.identity_file = details.identity_file;
            host.credential_ref = details.credential_ref;
            host.favorite = details.favorite;
            host.notes = details.notes;
            host.proxy_jump = details.proxy_jump;
            host.initial_directory = details.initial_directory;
            host.connection_overrides = details.connection_overrides;
            host.tags = details.tags;
        }
        Ok(())
    }

    /// What a delete-host confirmation would show, including every open
    /// workspace that still uses this host config. `open_workspace_ids` is the
    /// list returned by the workspace runtime plus real SSH workspace ids:
    /// M1 direct workspace ids equal host ids, and independent real-SSH
    /// connections use the `{host_id}#independent-N` naming produced by the
    /// application, which still belongs to this host config.
    pub fn ssh_host_delete_scope(
        &self,
        id: &str,
        open_workspace_ids: &[String],
    ) -> Option<HostDeleteScope> {
        let host = self.host(id)?.clone();
        let mut using_workspaces: Vec<String> = open_workspace_ids
            .iter()
            .filter(|workspace| {
                let workspace = workspace.as_str();
                workspace == id
                    || workspace
                        .strip_prefix(id)
                        .is_some_and(|suffix| suffix.starts_with("#independent-"))
            })
            .cloned()
            .collect();
        using_workspaces.sort();
        using_workspaces.dedup();
        Some(HostDeleteScope {
            host,
            using_workspaces,
        })
    }

    /// Deletes a host configuration only when no open workspace still uses it.
    /// An in-use host returns [`ConfigError::HostInUse`] naming the workspaces.
    /// Tag definitions, groups and independent host-key trust records are never
    /// deleted by this operation.
    pub fn delete_ssh_host(
        &mut self,
        id: &str,
        open_workspace_ids: &[String],
    ) -> Result<HostDeleteReport, ConfigError> {
        let scope = self
            .ssh_host_delete_scope(id, open_workspace_ids)
            .ok_or(ConfigError::HostNotFound)?;
        if scope.is_in_use() {
            return Err(ConfigError::HostInUse {
                host_name: scope.host.name,
                workspaces: scope.using_workspaces,
            });
        }
        let Some(pos) = self.ssh_hosts.iter().position(|h| h.id == id) else {
            return Err(ConfigError::HostNotFound);
        };
        let host = self.ssh_hosts.remove(pos);
        Ok(HostDeleteReport {
            host_id: host.id,
            host_name: host.name,
            removed_tag_refs: host.tags.len(),
        })
    }

    fn normalize_db_draft(&self, draft: DbConfigDraft) -> Result<DbConfigDraft, ConfigError> {
        let name = required(&draft.name, "连接名称")?;
        let group_id = self.validate_group_ref(GroupKind::Database, draft.group_id.as_deref())?;
        let engine = draft.engine;
        let username = clean(&draft.username);
        if engine.is_file_based() {
            let database = required(&draft.database, "SQLite 文件路径")?;
            Ok(DbConfigDraft {
                name,
                engine,
                host: String::new(),
                port: None,
                username: String::new(),
                database,
                group_id,
            })
        } else {
            let host = required(&draft.host, "主机地址")?;
            if !is_valid_host_address(&host) {
                return Err(ConfigError::InvalidHost);
            }
            let port = draft
                .port
                .or_else(|| engine.default_port())
                .ok_or(ConfigError::InvalidPort)?;
            if port == 0 {
                return Err(ConfigError::InvalidPort);
            }
            let database = clean(&draft.database);
            Ok(DbConfigDraft {
                name,
                engine,
                host,
                port: Some(port),
                username,
                database,
                group_id,
            })
        }
    }

    pub fn add_db_config(&mut self, draft: DbConfigDraft) -> Result<DbConfig, ConfigError> {
        let draft = self.normalize_db_draft(draft)?;
        let config = DbConfig {
            id: new_id("db"),
            name: draft.name,
            engine: draft.engine,
            host: draft.host,
            port: draft.port,
            username: draft.username,
            database: draft.database,
            group_id: draft.group_id,
        };
        self.db_configs.push(config.clone());
        Ok(config)
    }

    pub fn update_db_config(&mut self, id: &str, draft: DbConfigDraft) -> Result<(), ConfigError> {
        if self.db_config(id).is_none() {
            return Err(ConfigError::DbConfigNotFound);
        }
        let draft = self.normalize_db_draft(draft)?;
        if let Some(config) = self.db_configs.iter_mut().find(|c| c.id == id) {
            config.name = draft.name;
            config.engine = draft.engine;
            config.host = draft.host;
            config.port = draft.port;
            config.username = draft.username;
            config.database = draft.database;
            config.group_id = draft.group_id;
        }
        Ok(())
    }

    pub fn move_db_config(&mut self, id: &str, group_id: Option<&str>) -> Result<(), ConfigError> {
        if self.db_config(id).is_none() {
            return Err(ConfigError::DbConfigNotFound);
        }
        let group = self.validate_group_ref(GroupKind::Database, group_id)?;
        if let Some(config) = self.db_configs.iter_mut().find(|c| c.id == id) {
            config.group_id = group;
        }
        Ok(())
    }
}

/// Entity ids touched between two configuration snapshots. Used to decide
/// whether a concurrent change overlaps a pending local mutation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigChangeSet {
    pub groups: BTreeSet<String>,
    pub tags: BTreeSet<String>,
    pub ssh_hosts: BTreeSet<String>,
    pub db_configs: BTreeSet<String>,
}

impl ConfigChangeSet {
    pub fn overlaps(&self, other: &Self) -> bool {
        !self.groups.is_disjoint(&other.groups)
            || !self.tags.is_disjoint(&other.tags)
            || !self.ssh_hosts.is_disjoint(&other.ssh_hosts)
            || !self.db_configs.is_disjoint(&other.db_configs)
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
            && self.tags.is_empty()
            && self.ssh_hosts.is_empty()
            && self.db_configs.is_empty()
    }
}

/// A snapshot of an existing object captured when an edit dialog opens.
/// It is compared with the latest persisted object before a save is attempted.
#[derive(Clone, Debug, PartialEq)]
pub enum ConfigTarget {
    Group(Group),
    SshHost(SshHostConfig),
    DbConfig(DbConfig),
}

impl ConfigTarget {
    /// True only while the latest state still contains the exact object that
    /// the user originally opened. Any field change (including moving a host
    /// to another group) or disappearance makes the snapshot stale.
    pub fn still_matches(&self, config: &ConfigState) -> bool {
        match self {
            ConfigTarget::Group(snapshot) => config.group(&snapshot.id) == Some(snapshot),
            ConfigTarget::SshHost(snapshot) => config.host(&snapshot.id) == Some(snapshot),
            ConfigTarget::DbConfig(snapshot) => config.db_config(&snapshot.id) == Some(snapshot),
        }
    }
}

/// Snapshot that binds a delete-confirmation dialog to the exact scope the
/// user saw. See ConfigState::delete_group_scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GroupDeleteScope {
    pub kind: GroupKind,
    pub group: Group,
    pub path: String,
    pub destination_parent: Option<String>,
    pub destination_label: String,
    pub subgroup_ids: Vec<String>,
    pub member_ids: Vec<String>,
    pub conflicts: Vec<String>,
}

fn collect_changed_ids<T: PartialEq>(
    before: &[T],
    after: &[T],
    id_of: impl Fn(&T) -> &str,
    out: &mut BTreeSet<String>,
) {
    for item in after {
        let id = id_of(item);
        match before.iter().find(|old| id_of(old) == id) {
            Some(old) if old == item => {}
            _ => {
                out.insert(id.to_string());
            }
        }
    }
    for item in before {
        let id = id_of(item);
        if !after.iter().any(|new| id_of(new) == id) {
            out.insert(id.to_string());
        }
    }
}

pub fn config_changes(before: &ConfigState, after: &ConfigState) -> ConfigChangeSet {
    let mut changes = ConfigChangeSet::default();
    collect_changed_ids(
        &before.groups,
        &after.groups,
        |g| g.id.as_str(),
        &mut changes.groups,
    );
    collect_changed_ids(
        &before.tags,
        &after.tags,
        |t| t.id.as_str(),
        &mut changes.tags,
    );
    collect_changed_ids(
        &before.ssh_hosts,
        &after.ssh_hosts,
        |h| h.id.as_str(),
        &mut changes.ssh_hosts,
    );
    collect_changed_ids(
        &before.db_configs,
        &after.db_configs,
        |c| c.id.as_str(),
        &mut changes.db_configs,
    );
    changes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft_host(name: &str, group: Option<String>) -> SshHostDraft {
        SshHostDraft {
            name: name.into(),
            address: "10.0.0.9".into(),
            port: 22,
            username: "dev".into(),
            env: EnvTag::Test,
            group_id: group,
        }
    }

    fn draft_db(name: &str, group: Option<String>) -> DbConfigDraft {
        DbConfigDraft {
            name: name.into(),
            engine: DbEngine::PostgreSql,
            host: "db.internal".into(),
            port: None,
            username: "app".into(),
            database: "orders".into(),
            group_id: group,
        }
    }

    #[test]
    fn same_name_groups_in_two_modules_are_independent() {
        let mut c = ConfigState::default();
        let ssh_group = c.add_group(GroupKind::Ssh, "同名组", None).unwrap();
        let db_group = c.add_group(GroupKind::Database, "同名组", None).unwrap();
        assert_ne!(ssh_group.id, db_group.id);
        assert_eq!(c.groups_of(GroupKind::Ssh).len(), 1);
        assert_eq!(c.groups_of(GroupKind::Database).len(), 1);

        let ssh_host = c
            .add_ssh_host(draft_host("api-01", Some(ssh_group.id.clone())))
            .unwrap();
        let db_config = c
            .add_db_config(draft_db("orders-db", Some(db_group.id.clone())))
            .unwrap();

        // Moving/deleting the SSH group must not touch database groups or members.
        c.move_group(GroupKind::Ssh, &ssh_group.id, None).unwrap();
        assert!(c.group(&ssh_group.id).is_some());
        assert_eq!(c.group(&ssh_group.id).unwrap().parent_id, None);
        let report = c.delete_group(GroupKind::Ssh, &ssh_group.id).unwrap();
        assert_eq!(report.moved_ssh_hosts, 1);
        assert_eq!(report.moved_db_configs, 0);
        assert!(c.group(&ssh_group.id).is_none());
        assert!(c.group(&db_group.id).is_some());
        let moved_host = c.host(&ssh_host.id).unwrap();
        assert_eq!(moved_host.group_id, None);
        assert_eq!(moved_host.env, EnvTag::Test);
        let db_after = c.db_config(&db_config.id).unwrap();
        assert_eq!(db_after.group_id.as_deref(), Some(db_group.id.as_str()));
    }

    #[test]
    fn duplicate_sibling_names_are_rejected_but_other_parents_allowed() {
        let mut c = ConfigState::default();
        let a = c.add_group(GroupKind::Ssh, "测试环境", None).unwrap();
        assert_eq!(
            c.add_group(GroupKind::Ssh, " 测试环境 ", None),
            Err(ConfigError::DuplicateGroupName("测试环境".into()))
        );
        let child = c
            .add_group(GroupKind::Ssh, "测试环境", Some(&a.id))
            .unwrap();
        assert_eq!(child.parent_id.as_deref(), Some(a.id.as_str()));
        let other = c.add_group(GroupKind::Ssh, "生产环境", None).unwrap();
        let child2 = c
            .add_group(GroupKind::Ssh, "测试环境", Some(&other.id))
            .unwrap();
        assert_eq!(child2.parent_id.as_deref(), Some(other.id.as_str()));
    }

    #[test]
    fn group_kind_is_checked_for_parent_and_members() {
        let mut c = ConfigState::default();
        let ssh = c.add_group(GroupKind::Ssh, "ssh-group", None).unwrap();
        let db = c.add_group(GroupKind::Database, "db-group", None).unwrap();
        assert_eq!(
            c.add_group(GroupKind::Database, "child", Some(&ssh.id)),
            Err(ConfigError::GroupKindMismatch)
        );
        assert_eq!(
            c.add_ssh_host(draft_host("h", Some(db.id.clone()))),
            Err(ConfigError::GroupKindMismatch)
        );
        assert_eq!(
            c.add_db_config(draft_db("d", Some(ssh.id.clone()))),
            Err(ConfigError::GroupKindMismatch)
        );
        let h = c.add_ssh_host(draft_host("h", None)).unwrap();
        let d = c.add_db_config(draft_db("d", None)).unwrap();
        assert_eq!(
            c.move_ssh_host(&h.id, Some(&db.id)),
            Err(ConfigError::GroupKindMismatch)
        );
        assert_eq!(
            c.move_db_config(&d.id, Some(&ssh.id)),
            Err(ConfigError::GroupKindMismatch)
        );
        assert_eq!(
            c.delete_group(GroupKind::Database, &ssh.id),
            Err(ConfigError::GroupKindMismatch)
        );
    }

    #[test]
    fn delete_non_empty_group_moves_subgroups_and_members_to_parent() {
        let mut c = ConfigState::default();
        let root = c.add_group(GroupKind::Ssh, "根", None).unwrap();
        let mid = c.add_group(GroupKind::Ssh, "中间", Some(&root.id)).unwrap();
        let leaf = c.add_group(GroupKind::Ssh, "叶子", Some(&mid.id)).unwrap();
        let h = c
            .add_ssh_host(draft_host("api", Some(mid.id.clone())))
            .unwrap();
        let report = c.delete_group(GroupKind::Ssh, &mid.id).unwrap();
        assert_eq!(report.new_parent_id.as_deref(), Some(root.id.as_str()));
        assert_eq!(report.moved_subgroups, 1);
        assert_eq!(report.moved_ssh_hosts, 1);
        assert_eq!(
            c.group(&leaf.id).unwrap().parent_id.as_deref(),
            Some(root.id.as_str())
        );
        assert_eq!(
            c.host(&h.id).unwrap().group_id.as_deref(),
            Some(root.id.as_str())
        );
        assert!(c.host(&h.id).is_some());
        assert!(c.group(&mid.id).is_none());
    }

    #[test]
    fn group_move_rejects_cycles_and_duplicate_target_names() {
        let mut c = ConfigState::default();
        let root = c.add_group(GroupKind::Ssh, "根", None).unwrap();
        let child = c.add_group(GroupKind::Ssh, "子", Some(&root.id)).unwrap();
        let grand = c.add_group(GroupKind::Ssh, "孙", Some(&child.id)).unwrap();
        assert_eq!(
            c.move_group(GroupKind::Ssh, &root.id, Some(&grand.id)),
            Err(ConfigError::GroupCycle)
        );
        assert_eq!(
            c.move_group(GroupKind::Ssh, &root.id, Some(&root.id)),
            Err(ConfigError::GroupCycle)
        );
        let sibling = c.add_group(GroupKind::Ssh, "兄弟", None).unwrap();
        let clash = c
            .add_group(GroupKind::Ssh, "子", Some(&sibling.id))
            .unwrap();
        assert_eq!(
            c.move_group(GroupKind::Ssh, &clash.id, Some(&root.id)),
            Err(ConfigError::DuplicateGroupName("子".into()))
        );
        // A valid move keeps identity and does not change member fields.
        let host = c
            .add_ssh_host(draft_host("prod-api", Some(root.id.clone())))
            .unwrap();
        c.move_group(GroupKind::Ssh, &child.id, None).unwrap();
        assert_eq!(c.group(&child.id).unwrap().parent_id, None);
        assert_eq!(
            c.group(&grand.id).unwrap().parent_id.as_deref(),
            Some(child.id.as_str())
        );
        assert_eq!(
            c.host(&host.id).unwrap().group_id.as_deref(),
            Some(root.id.as_str())
        );
        assert_eq!(c.host(&host.id).unwrap().env, EnvTag::Test);
    }

    #[test]
    fn moving_host_between_groups_preserves_environment_and_identity() {
        let mut c = ConfigState::default();
        let g1 = c.add_group(GroupKind::Ssh, "测试", None).unwrap();
        let g2 = c.add_group(GroupKind::Ssh, "生产", None).unwrap();
        let mut draft = draft_host("prod-api", Some(g1.id.clone()));
        draft.env = EnvTag::Production;
        let host = c.add_ssh_host(draft).unwrap();
        c.move_ssh_host(&host.id, Some(&g2.id)).unwrap();
        let after = c.host(&host.id).unwrap();
        assert_eq!(after.group_id.as_deref(), Some(g2.id.as_str()));
        assert_eq!(after.env, EnvTag::Production);
        assert_eq!(after.id, host.id);
        assert_eq!(after.address, host.address);
    }

    #[test]
    fn ssh_form_validation_has_no_side_effects() {
        let mut c = ConfigState::default();
        let mut bad = draft_host(" ", None);
        assert_eq!(
            c.add_ssh_host(bad.clone()),
            Err(ConfigError::EmptyField("主机名称"))
        );
        bad.name = "api".into();
        bad.address = "  ".into();
        assert_eq!(
            c.add_ssh_host(bad.clone()),
            Err(ConfigError::EmptyField("主机地址"))
        );
        bad.address = "10.0.0.1".into();
        bad.port = 0;
        assert_eq!(c.add_ssh_host(bad.clone()), Err(ConfigError::InvalidPort));
        bad.port = 22;
        bad.username = "".into();
        assert_eq!(
            c.add_ssh_host(bad.clone()),
            Err(ConfigError::EmptyField("登录用户"))
        );
        bad.username = "dev".into();
        bad.group_id = Some("missing".into());
        assert_eq!(c.add_ssh_host(bad), Err(ConfigError::GroupNotFound));
        assert!(c.ssh_hosts.is_empty());
    }

    #[test]
    fn sqlite_and_network_drafts_are_normalized() {
        let mut c = ConfigState::default();
        let sqlite = c
            .add_db_config(DbConfigDraft {
                name: "本地样例".into(),
                engine: DbEngine::Sqlite,
                host: "ignored".into(),
                port: Some(1234),
                username: "ignored".into(),
                database: " /tmp/demo.sqlite ".into(),
                group_id: None,
            })
            .unwrap();
        assert_eq!(sqlite.host, "");
        assert_eq!(sqlite.port, None);
        assert_eq!(sqlite.database, "/tmp/demo.sqlite");
        assert_eq!(sqlite.username, "");

        let pg = c.add_db_config(draft_db("pg", None)).unwrap();
        assert_eq!(pg.port, Some(5432));
        assert_eq!(pg.host, "db.internal");

        let before = c.clone();
        let bad = DbConfigDraft {
            name: "".into(),
            engine: DbEngine::Redis,
            host: "".into(),
            port: None,
            username: "".into(),
            database: "".into(),
            group_id: None,
        };
        assert_eq!(
            c.add_db_config(bad),
            Err(ConfigError::EmptyField("连接名称"))
        );
        let bad2 = DbConfigDraft {
            name: "redis".into(),
            engine: DbEngine::Redis,
            host: "".into(),
            port: None,
            username: "".into(),
            database: "".into(),
            group_id: None,
        };
        assert_eq!(
            c.add_db_config(bad2),
            Err(ConfigError::EmptyField("主机地址"))
        );
        assert_eq!(c, before);
    }

    #[test]
    fn host_validation_rejects_connection_strings_but_keeps_plain_addresses() {
        for good in [
            "db.internal",
            "api-01",
            "localhost",
            "192.0.2.10",
            "10.0.0.21",
            "2001:db8::1",
            "[2001:db8::1]",
            "XN--TEST.example.com.",
        ] {
            assert!(is_valid_host_address(good), "should accept {good}");
        }
        for bad in [
            "postgresql://qa:FAKE_MARKER_ONLY@db.invalid/qa",
            "qa:FAKE_MARKER_ONLY@db.invalid",
            "user:pass@db.internal",
            "db.internal:5432",
            "db.internal/qa",
            "db.internal?sslmode=require",
            "db.internal#fragment",
            "mysql://root@127.0.0.1:3306/db",
            "api-01 ssh",
            "https://db.internal",
            "db\ninternal",
            "-bad.example.com",
            "bad-.example.com",
            "[2001:db8::gg]",
        ] {
            assert!(!is_valid_host_address(bad), "should reject {bad:?}");
        }
        assert_eq!(display_host_address("db.internal"), "db.internal");
        assert!(
            !display_host_address("postgresql://qa:FAKE_MARKER_ONLY@db.invalid/qa")
                .contains("FAKE_MARKER_ONLY")
        );
    }

    #[test]
    fn connection_uri_with_userinfo_is_rejected_for_db_and_ssh_without_mutating() {
        let mut c = ConfigState::default();
        let before = c.clone();
        let mut db = draft_db("uri-db", None);
        db.host = "postgresql://qa:FAKE_MARKER_ONLY@db.invalid/qa".into();
        let err = c.add_db_config(db).unwrap_err();
        assert_eq!(err, ConfigError::InvalidHost);
        assert!(!err.to_string().contains("FAKE_MARKER_ONLY"));
        assert_eq!(c, before);
        let mut ssh = draft_host("uri-host", None);
        ssh.address = "ssh://dev:FAKE_MARKER_ONLY@host.invalid".into();
        assert_eq!(c.add_ssh_host(ssh), Err(ConfigError::InvalidHost));
        assert_eq!(c, before);

        // Legal plain values still save, and an invalid legacy value can be repaired by editing.
        let saved = c.add_db_config(draft_db("ok", None)).unwrap();
        let mut bad = draft_db("ok", None);
        bad.host = "db.internal:5432".into();
        assert_eq!(
            c.update_db_config(&saved.id, bad),
            Err(ConfigError::InvalidHost)
        );
        assert_eq!(c.db_config(&saved.id).unwrap().host, "db.internal");
    }

    #[test]
    fn config_target_detects_any_field_change_or_move() {
        let mut c = ConfigState::default();
        let g = c.add_group(GroupKind::Ssh, "team", None).unwrap();
        let h = c.add_ssh_host(draft_host("h1", None)).unwrap();
        let target = ConfigTarget::SshHost(h.clone());
        assert!(target.still_matches(&c));
        // Moving to another group is a change even though every field the edit
        // form shows except the group stays the same.
        c.move_ssh_host(&h.id, Some(&g.id)).unwrap();
        assert!(!target.still_matches(&c));
        let moved = ConfigTarget::SshHost(c.host(&h.id).unwrap().clone());
        assert!(moved.still_matches(&c));
        c.rename_group(GroupKind::Ssh, &g.id, "team2").unwrap();
        // Renaming a group does not alter the host row itself.
        assert!(moved.still_matches(&c));
        let mut other = c.clone();
        other
            .update_ssh_host(
                &h.id,
                SshHostDraft {
                    name: "h1".into(),
                    address: "other.invalid".into(),
                    port: 22,
                    username: "dev".into(),
                    env: EnvTag::Unmarked,
                    group_id: Some(g.id.clone()),
                },
            )
            .unwrap();
        assert!(!moved.still_matches(&other));
        // A target that disappeared can never match again.
        let mut gone = c.clone();
        gone.ssh_hosts.clear();
        assert!(!moved.still_matches(&gone));
    }

    #[test]
    fn delete_scope_binds_member_ids_not_just_counts() {
        let mut c = ConfigState::default();
        let group = c.add_group(GroupKind::Ssh, "team", None).unwrap();
        let h1 = c.add_ssh_host(draft_host("h1", None)).unwrap();
        c.move_ssh_host(&h1.id, Some(&group.id)).unwrap();
        let first = c.delete_group_scope(GroupKind::Ssh, &group.id).unwrap();
        assert_eq!(first.member_ids, vec![h1.id.clone()]);
        // Same member count, different member ID: the old confirmation is stale.
        c.move_ssh_host(&h1.id, None).unwrap();
        let h2 = c.add_ssh_host(draft_host("h2", None)).unwrap();
        c.move_ssh_host(&h2.id, Some(&group.id)).unwrap();
        let second = c.delete_group_scope(GroupKind::Ssh, &group.id).unwrap();
        assert_eq!(first.member_ids.len(), second.member_ids.len());
        assert_ne!(first, second);
        assert_ne!(first.member_ids, second.member_ids);
        // Adding a direct subgroup changes the scope even without any members.
        let child = c
            .add_group(GroupKind::Ssh, "child", Some(&group.id))
            .unwrap();
        let third = c.delete_group_scope(GroupKind::Ssh, &group.id).unwrap();
        assert_eq!(third.subgroup_ids, vec![child.id.clone()]);
        assert_ne!(second, third);
        // Renaming the parent changes the displayed path/destination even though
        // the target row and its direct IDs are unchanged.
        let parent = c.add_group(GroupKind::Ssh, "parent", None).unwrap();
        c.move_group(GroupKind::Ssh, &group.id, Some(&parent.id))
            .unwrap();
        let fourth = c.delete_group_scope(GroupKind::Ssh, &group.id).unwrap();
        c.rename_group(GroupKind::Ssh, &parent.id, "parent-renamed")
            .unwrap();
        let fifth = c.delete_group_scope(GroupKind::Ssh, &group.id).unwrap();
        assert_ne!(fourth, fifth);
        assert!(fifth.destination_label.contains("parent-renamed"));
        assert_ne!(fourth.path, fifth.path);
    }

    #[test]
    fn deleting_parent_with_conflicting_child_name_is_rejected_without_partial_change() {
        for kind in GroupKind::ALL {
            let mut c = ConfigState::default();
            c.add_group(kind, "生产", None).unwrap();
            let parent = c.add_group(kind, "临时", None).unwrap();
            c.add_group(kind, "生产", Some(&parent.id)).unwrap();
            let before = c.clone();
            let err = c.delete_group(kind, &parent.id).unwrap_err();
            assert!(matches!(err, ConfigError::GroupDeleteNameConflict { .. }));
            assert_eq!(c, before, "failed delete must not change names or parents");
            assert_eq!(
                c.child_groups(kind, None)
                    .iter()
                    .filter(|g| g.name == "生产")
                    .count(),
                1
            );
        }
    }

    #[test]
    fn config_changes_tracks_only_touched_ids_and_detects_overlap() {
        let mut base = ConfigState::default();
        let g = base.add_group(GroupKind::Ssh, "g", None).unwrap();
        let host = base.add_ssh_host(draft_host("h", None)).unwrap();
        let mut mine = base.clone();
        mine.add_group(GroupKind::Database, "mine", None).unwrap();
        let mut theirs = base.clone();
        let mut moved = theirs.host(&host.id).unwrap().clone();
        moved.name = "renamed".into();
        theirs.ssh_hosts[0] = moved;
        assert!(!config_changes(&base, &mine).overlaps(&config_changes(&base, &theirs)));
        let mut both = theirs.clone();
        both.rename_group(GroupKind::Ssh, &g.id, "g2").unwrap();
        let mine_group = mine.groups_of(GroupKind::Database)[0].clone();
        mine.rename_group(GroupKind::Database, &mine_group.id, "mine2")
            .unwrap();
        assert!(!config_changes(&base, &mine).overlaps(&config_changes(&base, &both)));
        let mut conflicting = base.clone();
        conflicting
            .rename_group(GroupKind::Ssh, &g.id, "g-other")
            .unwrap();
        let mut also_g = base.clone();
        also_g
            .rename_group(GroupKind::Ssh, &g.id, "g-mine")
            .unwrap();
        assert!(config_changes(&base, &also_g).overlaps(&config_changes(&base, &conflicting)));
    }

    #[test]
    fn group_path_lists_full_ancestry() {
        let mut c = ConfigState::default();
        let root = c.add_group(GroupKind::Ssh, "测试环境", None).unwrap();
        let child = c.add_group(GroupKind::Ssh, "订单", Some(&root.id)).unwrap();
        let leaf = c
            .add_group(GroupKind::Ssh, "订单 / 子组", Some(&child.id))
            .unwrap();
        assert_eq!(c.group_path(&leaf.id), "测试环境 / 订单 / 订单 / 子组");
    }
}
