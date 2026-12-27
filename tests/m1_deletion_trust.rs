//! M1-T08: deleting host config never silently deletes host-key trust records.
use tempfile::tempdir;
use termpier::config::ConfigState;
use termpier::model::{EnvTag, SshHostDraft};
use termpier::store::{Profile, Store};

fn one_host() -> (ConfigState, String) {
    let mut c = ConfigState::default();
    c.add_ssh_host(SshHostDraft {
        name: "api".into(),
        address: "192.0.2.80".into(),
        port: 2222,
        username: "dev".into(),
        env: EnvTag::Test,
        group_id: None,
    })
    .unwrap();
    let addr = c.ssh_hosts[0].address.clone();
    (c, addr)
}

#[test]
fn deleting_host_from_config_keeps_trusted_host_key_record() {
    let dir = tempdir().unwrap();
    let mut store =
        Store::open(dir.path().join("normal/termpier.sqlite3"), Profile::Normal).unwrap();
    let (config, addr) = one_host();
    let saved = store.save_config(&config).unwrap();
    store
        .trust_host_key(&addr, 2222, "ssh-ed25519", "SHA256:m1-trust-must-remain")
        .unwrap();
    assert_eq!(store.known_host_keys(&addr, 2222).unwrap().len(), 1);

    let mut without_host = saved.clone();
    without_host.ssh_hosts.clear();
    store.save_config(&without_host).unwrap();
    assert!(store.load_config().unwrap().ssh_hosts.is_empty());
    let trust = store.known_host_keys(&addr, 2222).unwrap();
    assert_eq!(
        trust.len(),
        1,
        "deleting host config must not silently delete trust"
    );
    assert_eq!(trust[0].fingerprint, "SHA256:m1-trust-must-remain");
}

#[test]
fn deleting_group_moves_host_but_keeps_host_and_trust_record() {
    let dir = tempdir().unwrap();
    let mut store =
        Store::open(dir.path().join("normal/termpier.sqlite3"), Profile::Normal).unwrap();
    let mut c = ConfigState::default();
    let g = c
        .add_group(termpier::model::GroupKind::Ssh, "g", None)
        .unwrap();
    c.add_ssh_host(SshHostDraft {
        name: "api".into(),
        address: "192.0.2.81".into(),
        port: 22,
        username: "dev".into(),
        env: EnvTag::Test,
        group_id: Some(g.id.clone()),
    })
    .unwrap();
    let addr = c.ssh_hosts[0].address.clone();
    let saved = store.save_config(&c).unwrap();
    store
        .trust_host_key(&addr, 22, "ssh-ed25519", "SHA256:m1-group-trust")
        .unwrap();
    let mut next = saved.clone();
    next.delete_group(termpier::model::GroupKind::Ssh, &g.id)
        .unwrap();
    store.save_config(&next).unwrap();
    let reloaded = store.load_config().unwrap();
    assert_eq!(
        reloaded.ssh_hosts.len(),
        1,
        "group deletion must not delete host config"
    );
    assert_eq!(reloaded.ssh_hosts[0].group_id, None);
    assert_eq!(store.known_host_keys(&addr, 22).unwrap().len(), 1);
}
