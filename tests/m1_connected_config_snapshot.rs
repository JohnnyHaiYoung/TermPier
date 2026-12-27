//! M1-T07/T08: an opened workspace keeps the snapshot it connected with.
use termpier::config::ConfigState;
use termpier::m1::ids::{ConnectionGeneration, RequestId, WorkspaceId};
use termpier::model::{EnvTag, SshHostDraft};
use termpier::workspace::{Runtime, WorkspaceSeed};

fn seed(config: &ConfigState) -> WorkspaceSeed {
    let host = &config.ssh_hosts[0];
    WorkspaceSeed {
        host_id: host.id.clone(),
        home_dir: "/home/dev".into(),
        username: host.username.clone(),
        hostname: host.address.clone(),
        banner: vec![],
    }
}

#[test]
fn editing_or_deleting_host_config_does_not_mutate_connected_workspace_snapshot() {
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
    let id = config.ssh_hosts[0].id.clone();
    let mut rt = Runtime::new();
    rt.open_workspace(seed(&config));
    let target = rt
        .target_snapshot(&id, RequestId::new(42).unwrap())
        .unwrap();
    assert_eq!(target.connection_generation(), ConnectionGeneration::FIRST);
    assert_eq!(rt.workspace(&id).unwrap().hostname, "192.0.2.10");
    assert_eq!(rt.workspace(&id).unwrap().username, "dev");

    // Same host ID is edited in place: this is the "next connection" config.
    config.ssh_hosts[0].name = "api-renamed".into();
    config.ssh_hosts[0].address = "192.0.2.99".into();
    config.ssh_hosts[0].username = "other".into();
    config.ssh_hosts[0].notes = "changed later".into();
    let connected = rt.workspace(&id).unwrap();
    assert_eq!(
        connected.hostname, "192.0.2.10",
        "current workspace keeps connected address"
    );
    assert_eq!(
        connected.username, "dev",
        "current workspace keeps connected login"
    );
    assert_eq!(
        rt.target_registry()
            .current(&WorkspaceId::new(&id).unwrap()),
        Some(ConnectionGeneration::FIRST)
    );
    assert!(
        rt.validate_target(&target).is_current(),
        "config edit never advances or invalidates generation"
    );

    // A new explicit workspace (a next connection) gets the new config snapshot.
    let mut next = Runtime::new();
    next.open_workspace(seed(&config));
    assert_eq!(next.workspace(&id).unwrap().hostname, "192.0.2.99");
    assert_eq!(next.workspace(&id).unwrap().username, "other");
    assert!(next
        .validate_target(
            &next
                .target_snapshot(&id, RequestId::new(1).unwrap())
                .unwrap()
        )
        .is_current());

    // Deleting config does not close/bypass the current workspace snapshot.
    config.ssh_hosts.clear();
    assert!(rt.workspace(&id).is_some());
    assert!(rt.validate_target(&target).is_current());
    assert_eq!(rt.workspace(&id).unwrap().hostname, "192.0.2.10");
}
