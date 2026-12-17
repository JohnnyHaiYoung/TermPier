//! Pure configuration operations: groups and non-sensitive connection profiles.
//!
//! Keeping these rules independent of egui and SQLite makes them deterministic
//! and directly testable. Persistence is handled by crate::store, UI by crate::app.

use crate::model::*;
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

/// All persistent configuration in one pure value.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConfigState {
    pub groups: Vec<Group>,
    pub ssh_hosts: Vec<SshHostConfig>,
    pub db_configs: Vec<DbConfig>,
}

fn clean(raw: &str) -> String {
    raw.trim().to_string()
}

fn required(raw: &str, field: &'static str) -> Result<String, ConfigError> {
    let v = clean(raw);
    if v.is_empty() {
        Err(ConfigError::EmptyField(field))
    } else {
        Ok(v)
    }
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

    fn normalize_ssh_draft(&self, draft: SshHostDraft) -> Result<SshHostDraft, ConfigError> {
        let name = required(&draft.name, "主机名称")?;
        let address = required(&draft.address, "主机地址")?;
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
