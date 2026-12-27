//! M1-08/M1-T17: exported notes and ProxyJump cannot carry supported secrets.
use termpier::config::ConfigState;
use termpier::host_tools::export_safe_config;
use termpier::model::{EnvTag, SshHostDraft};

#[test]
fn export_redacts_secret_shapes_in_notes_and_proxy_jump() {
    let mut config = ConfigState::default();
    config
        .add_ssh_host(SshHostDraft {
            name: "api".into(),
            address: "192.0.2.10".into(),
            port: 22,
            username: "dev".into(),
            env: EnvTag::Test,
            group_id: None,
        })
        .unwrap();
    config.ssh_hosts[0].notes =
        "临时记录 password=HUNTER2-EXPORT-SECRET 以及 token=sk-abcdefghijklmnopqrstuvwx".into();
    config.ssh_hosts[0].proxy_jump = Some("ssh://alice:JUMP-SECRET@jump.example:2222".into());
    let exported = export_safe_config(&config).unwrap();
    assert!(
        !exported.contains("HUNTER2-EXPORT-SECRET"),
        "notes secret leaked: {exported}"
    );
    assert!(
        !exported.contains("JUMP-SECRET"),
        "proxy secret leaked: {exported}"
    );
    assert!(!exported.contains("sk-abcdefghijklmnopqrstuvwx"));
    let parsed: serde_json::Value = serde_json::from_str(&exported).unwrap();
    assert_eq!(parsed["ssh_hosts"][0]["address"], "192.0.2.10");
    assert!(parsed["warning"].as_str().unwrap().contains("备注"));
}
