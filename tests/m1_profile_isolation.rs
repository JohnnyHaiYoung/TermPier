//! M1-T02: normal and demo profiles have separate data and runtime state.
use tempfile::tempdir;
use termpier::cli::{CliOptions, RunConfig};
use termpier::config::ConfigState;
use termpier::model::{EnvTag, SshHostDraft};
use termpier::store::Store;
use termpier::workspace::{Runtime, WorkspaceSeed};

fn run(root: &std::path::Path, demo: bool) -> RunConfig {
    RunConfig::from_options(&CliOptions {
        demo,
        data_dir: Some(root.to_path_buf()),
        ..Default::default()
    })
}

#[test]
fn normal_and_demo_profile_data_are_isolated() {
    let root = tempdir().unwrap();
    let normal_run = run(root.path(), false);
    let demo_run = run(root.path(), true);
    assert_ne!(normal_run.profile_dir, demo_run.profile_dir);
    assert_ne!(normal_run.db_path, demo_run.db_path);

    let mut normal = Store::open(&normal_run.db_path, normal_run.profile).unwrap();
    let mut config = ConfigState::default();
    config
        .add_ssh_host(SshHostDraft {
            name: "normal-only-host".into(),
            address: "192.0.2.101".into(),
            port: 22,
            username: "dev".into(),
            env: EnvTag::Test,
            group_id: None,
        })
        .unwrap();
    let saved = normal.save_config(&config).unwrap();
    let normal_rev = saved.revision();

    let mut demo = Store::open(&demo_run.db_path, demo_run.profile).unwrap();
    let demo_config = demo.load_config().unwrap();
    assert_eq!(
        demo_config.ssh_hosts.len(),
        2,
        "demo has its own two mock hosts"
    );
    assert!(demo_config
        .ssh_hosts
        .iter()
        .all(|h| h.name != "normal-only-host"));
    assert_eq!(normal.load_config().unwrap().ssh_hosts.len(), 1);
    assert_eq!(
        normal.load_config().unwrap().revision(),
        normal_rev,
        "opening/seeding demo does not touch normal revision"
    );

    let mut edited_demo = demo_config.clone();
    edited_demo.ssh_hosts[0].name = "demo-renamed".into();
    demo.save_config(&edited_demo).unwrap();
    assert_eq!(
        normal.load_config().unwrap().ssh_hosts[0].name,
        "normal-only-host"
    );
    assert_eq!(
        normal.load_config().unwrap().revision(),
        normal_rev,
        "demo edit must not change the normal revision"
    );
}

#[test]
fn normal_and_demo_workspace_generations_do_not_interfere() {
    let mut normal_rt = Runtime::new();
    normal_rt.open_workspace(WorkspaceSeed {
        host_id: "normal-ws".into(),
        home_dir: "/srv".into(),
        username: "dev".into(),
        hostname: "normal.example".into(),
        banner: vec![],
    });
    let mut demo_rt = Runtime::new();
    demo_rt.open_workspace(WorkspaceSeed {
        host_id: "demo-ws".into(),
        home_dir: "/demo".into(),
        username: "demo".into(),
        hostname: "demo.example".into(),
        banner: vec![],
    });
    let demo_id = termpier::m1::ids::WorkspaceId::new("demo-ws").unwrap();
    assert_eq!(
        demo_rt.target_registry().current(&demo_id).unwrap().get(),
        1
    );
    assert_eq!(normal_rt.simulate_reconnect("normal-ws"), Some(2));
    assert_eq!(
        demo_rt.target_registry().current(&demo_id).unwrap().get(),
        1,
        "normal reconnect cannot advance demo generation"
    );
    normal_rt.workspace_mut("normal-ws").unwrap().hostname = "normal-after".into();
    assert_eq!(
        demo_rt.workspace("demo-ws").unwrap().hostname,
        "demo.example"
    );
}
