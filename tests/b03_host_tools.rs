use tempfile::tempdir;
use termpier::config::ConfigState;
use termpier::host_tools::*;
use termpier::model::*;
use termpier::store::{Profile, Store};

fn host(config: &mut ConfigState, name: &str, address: &str, user: &str) -> String {
    let h = config
        .add_ssh_host(SshHostDraft {
            name: name.into(),
            address: address.into(),
            port: 22,
            username: user.into(),
            env: EnvTag::Dev,
            group_id: None,
        })
        .unwrap();
    h.id
}

#[test]
fn search_favorites_tags_recent_and_metadata_persist() {
    let mut config = ConfigState::default();
    let a = host(&mut config, "Alpha API", "192.0.2.10", "alice");
    let b = host(&mut config, "Beta Web", "198.51.100.20", "bob");
    let c = host(&mut config, "Chinese Box", "203.0.113.30", "王小明");
    config.ssh_hosts[0].favorite = true;
    let a_tags = config
        .set_ssh_host_tag_names(&a, &normalize_tags("生产, 华东, 生产, api"))
        .unwrap();
    let b_tags = config
        .set_ssh_host_tag_names(&b, &normalize_tags("测试，api"))
        .unwrap();
    config.ssh_hosts[1].last_used_at = Some(200);
    config.ssh_hosts[2].last_used_at = Some(100);
    assert_eq!(config.ssh_hosts[0].tags, a_tags);
    assert_eq!(config.ssh_hosts[1].tags, b_tags);
    assert_eq!(
        config.host_tag_names(&config.ssh_hosts[0]),
        vec!["生产", "华东", "api"]
    );
    assert_eq!(config.tags.len(), 4, "api is reused, not duplicated");
    assert_eq!(
        a_tags[2], b_tags[1],
        "the shared tag name must resolve to one stable ID"
    );

    let matches = |host: &SshHostConfig, q: &str, fav: bool, tag: Option<&str>| {
        host_matches_filter(&config, host, q, fav, tag)
    };
    assert!(matches(&config.ssh_hosts[0], "alpha", false, None));
    assert!(matches(&config.ssh_hosts[0], "192.0.2", false, None));
    assert!(matches(&config.ssh_hosts[0], "ALICE", false, None));
    assert!(matches(&config.ssh_hosts[1], "api", false, None));
    assert!(matches(&config.ssh_hosts[2], "王小明", false, None));
    assert!(!matches(&config.ssh_hosts[1], "alpha", false, None));
    assert!(matches(&config.ssh_hosts[0], "", true, None));
    assert!(!matches(&config.ssh_hosts[1], "", true, None));
    assert!(matches(&config.ssh_hosts[1], "", false, Some("api")));
    assert!(!matches(&config.ssh_hosts[2], "", false, Some("api")));
    assert_eq!(
        normalize_tags("a,b，c;d；e, a"),
        vec!["a", "b", "c", "d", "e"]
    );

    // Sorting: favorites first; recent setting orders by persisted last_used_at.
    let mut sorted = config.ssh_hosts.clone();
    sort_hosts(&mut sorted, true);
    assert_eq!(sorted[0].id, a);
    assert_eq!(sorted[1].id, b);
    assert_eq!(sorted[2].id, c);
    let mark = 999;
    assert!(mark_host_used(&mut config, &c, mark));
    let mut sorted = config.ssh_hosts.clone();
    sort_hosts(&mut sorted, true);
    assert_eq!(sorted[1].id, c);
    assert_eq!(sorted[2].id, b);
    // Favorite still dominates recent sorting.
    assert_eq!(sorted[0].id, a);

    // Persistence through Store/ConfigState: auth prefs, credential reference,
    // favorite, last_used_at, tags and identity path all survive snapshot save.
    config.ssh_hosts[0].auth_method = AuthMethod::PublicKey;
    config.ssh_hosts[0].identity_file = Some("/home/alice/.ssh/id_ed25519".into());
    config.ssh_hosts[0].credential_ref = Some("keyring:termpier:normal:test-ref".into());
    config.ssh_hosts[1].auth_method = AuthMethod::Agent;
    config.ssh_hosts[2].auth_method = AuthMethod::KeyboardInteractive;
    let dir = tempdir().unwrap();
    let path = dir.path().join("termpier.sqlite3");
    let mut store = Store::open(&path, Profile::Normal).unwrap();
    let saved = store.save_config(&config).unwrap();
    drop(store);
    let store = Store::open(&path, Profile::Normal).unwrap();
    let loaded = store.load_config().unwrap();
    assert_eq!(loaded.ssh_hosts, saved.ssh_hosts);
    assert_eq!(loaded.ssh_hosts[0].auth_method, AuthMethod::PublicKey);
    assert_eq!(
        loaded.ssh_hosts[0].identity_file.as_deref(),
        Some("/home/alice/.ssh/id_ed25519")
    );
    assert_eq!(
        loaded.ssh_hosts[0].credential_ref.as_deref(),
        Some("keyring:termpier:normal:test-ref")
    );
    assert!(loaded.ssh_hosts[0].favorite);
    assert_eq!(loaded.ssh_hosts[0].tags, a_tags);
    assert_eq!(
        loaded.host_tag_names(&loaded.ssh_hosts[0]),
        vec!["生产", "华东", "api"]
    );
    assert_eq!(loaded.ssh_hosts[1].auth_method, AuthMethod::Agent);
    assert_eq!(loaded.ssh_hosts[1].last_used_at, Some(200));
    assert_eq!(loaded.ssh_hosts[2].last_used_at, Some(mark));
    assert_eq!(
        loaded.ssh_hosts[2].auth_method,
        AuthMethod::KeyboardInteractive
    );
    assert_eq!(loaded.ssh_hosts[1].tags, b_tags);
    assert_eq!(
        loaded.host_tag_names(&loaded.ssh_hosts[1]),
        vec!["测试", "api"]
    );
}

#[test]
fn ssh_config_import_preview_reports_items_and_skips_without_executing_commands() {
    let dir = tempdir().unwrap();
    let marker = dir.path().join("proxycommand-was-executed");
    let marker_text = marker.to_string_lossy().to_string();
    let sample = format!(
        r#"
# comment
Host alpha
  HostName 192.0.2.10
  Port 2200
  User alice
  IdentityFile "/keys/id_alpha"
  ForwardAgent yes
  ServerAliveInterval 30
Host beta
  HostName 192.0.2.11
  User bob
  ProxyCommand touch {marker_text}
Host *
  User root
Host dup
  HostName 192.0.2.10
  Port 2200
  User alice
Host missinguser
  HostName 192.0.2.12
Host badport
  HostName 192.0.2.13
  User carol
  Port not-a-number
Host expanded
  HostName %h.example.test
  User dave
Host wildcard-?
  HostName 192.0.2.14
  User erin
"#
    );
    let existing = ConfigState::default();
    let preview = parse_ssh_config(&sample, &existing);
    assert_eq!(preview.items.len(), 1, "{preview:?}");
    assert_eq!(preview.items[0].name, "alpha");
    assert_eq!(preview.items[0].address, "192.0.2.10");
    assert_eq!(preview.items[0].port, 2200);
    assert_eq!(preview.items[0].username, "alice");
    assert_eq!(
        preview.items[0].identity_file.as_deref(),
        Some("/keys/id_alpha")
    );
    let reasons: Vec<String> = preview
        .skipped
        .iter()
        .map(|s| format!("{} {}", s.label, s.reason))
        .collect();
    let all = reasons.join("\n");
    assert!(
        all.contains("beta") && all.contains("ProxyCommand"),
        "{all}"
    );
    assert!(all.contains("通配符") || all.contains("Host *"), "{all}");
    assert!(
        all.contains("dup") && all.contains("地址/端口/用户"),
        "{all}"
    );
    assert!(all.contains("missinguser") && all.contains("User"), "{all}");
    assert!(all.contains("badport") && all.contains("端口"), "{all}");
    assert!(
        all.contains("expanded") && all.contains("HostName"),
        "{all}"
    );
    assert!(
        all.contains("wildcard-?") || all.contains("通配符"),
        "{all}"
    );
    assert!(
        all.contains("ForwardAgent") && all.contains("暂不支持"),
        "{all}"
    );
    assert!(all.contains("ServerAliveInterval"), "{all}");
    assert!(
        !marker.exists(),
        "parser must not execute ProxyCommand or any external command"
    );

    // Applying the preview imports only the supported explicit host, with
    // IdentityFile mapped to a PublicKey auth preference (path only).
    let mut config = existing;
    let report = apply_import(&mut config, &preview);
    assert_eq!(report.imported, 1);
    assert_eq!(config.ssh_hosts.len(), 1);
    let imported = &config.ssh_hosts[0];
    assert_eq!(imported.name, "alpha");
    assert_eq!(imported.address, "192.0.2.10");
    assert_eq!(imported.port, 2200);
    assert_eq!(imported.username, "alice");
    assert_eq!(imported.auth_method, AuthMethod::PublicKey);
    assert_eq!(imported.identity_file.as_deref(), Some("/keys/id_alpha"));

    // Re-parsing against now-existing config explains duplicate skips.
    let again = parse_ssh_config(
        "Host alpha\n  HostName 192.0.2.10\n  User alice\n  Port 2200\nHost other\n  HostName 192.0.2.10\n  User alice\n  Port 2200\n",
        &config,
    );
    assert!(again.items.is_empty());
    assert!(again
        .skipped
        .iter()
        .any(|s| s.label == "alpha" && s.reason.contains("同名")));
    assert!(again
        .skipped
        .iter()
        .any(|s| s.label == "other" && s.reason.contains("可能重复")));

    // Re-applying an old preview against updated config defensively skips.
    let reapply = apply_import(&mut config, &preview);
    assert_eq!(reapply.imported, 0);
    assert_eq!(reapply.skipped.len(), 1);
    assert_eq!(config.ssh_hosts.len(), 1);
}

#[test]
fn export_defaults_to_non_secret_fields_and_warns_about_address_sensitivity() {
    let mut config = ConfigState::default();
    let id = host(&mut config, "export-host", "203.0.113.77", "export-user");
    config.ssh_hosts[0].auth_method = AuthMethod::PublicKey;
    config.ssh_hosts[0].identity_file = Some("/local/path/id_ed25519".into());
    config.ssh_hosts[0].credential_ref = Some("keyring:termpier:normal:should-not-export".into());
    config.ssh_hosts[0].favorite = true;
    let imported_tag = config.add_tag("导入").unwrap();
    config.ssh_hosts[0].tags = vec![imported_tag.id];
    config.ssh_hosts[0].last_used_at = Some(12345);
    let exported = export_safe_config(&config).unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&exported).unwrap();
    assert_eq!(parsed["format"], SAFE_EXPORT_FORMAT);
    assert_eq!(parsed["version"], SAFE_EXPORT_VERSION);
    assert!(parsed["warning"].as_str().unwrap().contains("也可能敏感"));
    let host_json = &parsed["ssh_hosts"][0];
    assert_eq!(host_json["id"], id);
    assert_eq!(host_json["name"], "export-host");
    assert_eq!(host_json["address"], "203.0.113.77");
    assert_eq!(host_json["auth_method"], "public_key");
    assert_eq!(host_json["identity_file"], "/local/path/id_ed25519");
    assert_eq!(host_json["favorite"], true);
    assert_eq!(host_json["tags"][0], "导入");
    assert!(host_json.get("credential_ref").is_none());
    assert!(!exported.contains("should-not-export"));
    assert!(!exported.contains("keyring:termpier:"));
    // Addresses/usernames remain in export by design, hence the explicit warning.
    assert!(exported.contains("export-user"));
    // M1-05B/M1-03: non-secret new fields are exported, while notes warning is explicit.
    assert_eq!(host_json["notes"], "");
    assert!(host_json.get("proxy_jump").is_some());
    assert!(host_json.get("initial_directory").is_some());
    assert!(host_json.get("connection_overrides").is_some());
    assert!(parsed["warning"].as_str().unwrap().contains("备注"));
}
