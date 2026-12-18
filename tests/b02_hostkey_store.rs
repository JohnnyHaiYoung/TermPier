use tempfile::tempdir;
use termpier::store::{Profile, Store, SCHEMA_VERSION};

#[test]
fn known_hosts_table_is_schema_v2_persistent_and_independent_from_config() {
    assert_eq!(SCHEMA_VERSION, 3);
    let dir = tempdir().unwrap();
    let path = dir.path().join("termpier.sqlite3");
    {
        let mut store = Store::open(&path, Profile::Normal).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        assert!(store
            .known_host_keys("example.test", 2222)
            .unwrap()
            .is_empty());
        store
            .trust_host_key("example.test", 2222, "ssh-ed25519", "SHA256:first")
            .unwrap();
        store
            .trust_host_key("example.test", 2222, "rsa-sha2-512", "SHA256:rsa-first")
            .unwrap();
        store
            .trust_host_key("other.test", 2222, "ssh-ed25519", "SHA256:other")
            .unwrap();
        store
            .trust_host_key("example.test", 22, "ssh-ed25519", "SHA256:port22")
            .unwrap();
        let keys = store.known_host_keys("example.test", 2222).unwrap();
        assert_eq!(keys.len(), 2, "algorithm is part of the trust key");
        assert!(keys
            .iter()
            .any(|k| k.algorithm == "ssh-ed25519" && k.fingerprint == "SHA256:first"));
        assert!(keys
            .iter()
            .any(|k| k.algorithm == "rsa-sha2-512" && k.fingerprint == "SHA256:rsa-first"));
        // Different host and different port are separate entries.
        assert_eq!(store.known_host_keys("other.test", 2222).unwrap().len(), 1);
        assert_eq!(
            store.known_host_keys("example.test", 22).unwrap()[0].fingerprint,
            "SHA256:port22"
        );
    }
    // Reopen runs migrations idempotently and the independent table survives.
    {
        let mut store = Store::open(&path, Profile::Normal).unwrap();
        assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
        let keys = store.known_host_keys("example.test", 2222).unwrap();
        assert_eq!(keys.len(), 2);
        // Updating a changed key only happens through this explicit call; it replaces
        // the one tuple (host,port,algorithm) and leaves the other rows intact.
        store
            .trust_host_key("example.test", 2222, "ssh-ed25519", "SHA256:changed")
            .unwrap();
        let keys = store.known_host_keys("example.test", 2222).unwrap();
        assert_eq!(keys.len(), 2);
        assert!(keys
            .iter()
            .any(|k| k.algorithm == "ssh-ed25519" && k.fingerprint == "SHA256:changed"));
        assert!(keys
            .iter()
            .any(|k| k.algorithm == "rsa-sha2-512" && k.fingerprint == "SHA256:rsa-first"));
        // Config snapshot persistence neither clears nor reads known_hosts.
        let cfg = store.load_config().unwrap();
        store.save_config(&cfg).unwrap();
        assert_eq!(
            store.known_host_keys("example.test", 2222).unwrap().len(),
            2
        );
        assert_eq!(
            store.known_host_keys("other.test", 2222).unwrap()[0].fingerprint,
            "SHA256:other"
        );
    }
    // Normal and demo profiles use separate databases/records.
    let demo_path = dir.path().join("demo.sqlite3");
    let demo = Store::open(&demo_path, Profile::Demo).unwrap();
    assert!(demo
        .known_host_keys("example.test", 2222)
        .unwrap()
        .is_empty());
}
