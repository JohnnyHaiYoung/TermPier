//! M1-01: database configs stay local but leave the product-level export.
use termpier::config::ConfigState;
use termpier::host_tools::export_safe_config;
use termpier::model::{DbConfigDraft, DbEngine, EnvTag, GroupKind, SshHostDraft};

#[test]
fn safe_export_omits_database_rows_and_groups_without_mutating_old_data() {
    let mut config = ConfigState::default();
    let ssh_group = config.add_group(GroupKind::Ssh, "SSH 组", None).unwrap();
    let db_group = config
        .add_group(GroupKind::Database, "旧数据库组", None)
        .unwrap();
    config
        .add_ssh_host(SshHostDraft {
            name: "api".into(),
            address: "192.0.2.10".into(),
            port: 22,
            username: "dev".into(),
            env: EnvTag::Test,
            group_id: Some(ssh_group.id.clone()),
        })
        .unwrap();
    config
        .add_db_config(DbConfigDraft {
            name: "orders".into(),
            engine: DbEngine::PostgreSql,
            host: "db.internal".into(),
            port: Some(5432),
            username: "app".into(),
            database: "orders".into(),
            group_id: Some(db_group.id.clone()),
        })
        .unwrap();
    let before = config.clone();
    let exported = export_safe_config(&config).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&exported).unwrap();
    assert!(parsed.get("db_configs").is_none());
    assert!(!exported.contains("旧数据库组"));
    assert!(!exported.contains("db.internal"));
    assert!(parsed["groups"]
        .as_array()
        .unwrap()
        .iter()
        .all(|g| g["kind"] == "ssh"));
    assert_eq!(
        config, before,
        "export is read-only; old DB rows remain for backup/migration"
    );
}
