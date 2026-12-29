use std::sync::Mutex;
use termpier::config::ConfigState;
use termpier::credentials::{
    availability, credential_ref, delete_secret, forced_unavailable_reason, load_secret,
    save_secret, CredentialCommand, CredentialResult, CredentialWorker,
};
use termpier::host_tools::{export_safe_config, unix_now_secs};
use termpier::model::{EnvTag, SshHostDraft};

static ENV_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn credential_reference_is_non_secret_and_contains_no_password() {
    let reference = credential_ref("normal", "host-abc", "password");
    assert!(reference.starts_with("keyring:termpier:normal:"));
    assert!(reference.contains("host-abc"));
    assert!(reference.ends_with(":password"));
    assert_ne!(
        credential_ref("normal", "host-abc", "public_key"),
        reference
    );
    let secret = "this-secret-must-not-be-in-reference-123";
    assert!(!reference.contains(secret));
}

#[cfg(target_os = "windows")]
#[test]
fn windows_credential_manager_roundtrip_save_load_replace_delete() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::remove_var("TERMPIER_DISABLE_KEYRING");
    let host_id = format!("b03keyringtest-{}-{}", std::process::id(), unix_now_secs());
    let reference = credential_ref("test", &host_id, "password");
    let _ = delete_secret(&reference);
    let result = std::panic::catch_unwind(|| {
        availability().expect("Windows credential manager should be available");
        assert!(matches!(load_secret(&reference), Ok(None)));
        let first = "b03-keyring-roundtrip-first";
        save_secret(&reference, first).expect("save to Windows Credential Manager");
        assert_eq!(
            load_secret(&reference)
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some(first)
        );
        let second = "b03-keyring-roundtrip-replaced";
        save_secret(&reference, second).expect("replace credential");
        assert_eq!(
            load_secret(&reference)
                .unwrap()
                .as_deref()
                .map(String::as_str),
            Some(second)
        );
        delete_secret(&reference).expect("delete");
        assert!(matches!(load_secret(&reference), Ok(None)));
        delete_secret(&reference).expect("delete is idempotent");
    });
    let _ = delete_secret(&reference);
    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
    if let Err(payload) = result {
        std::panic::resume_unwind(payload);
    }
}

#[test]
fn disabled_keyring_reports_reason_and_never_falls_back_to_plaintext() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::env::var("TERMPIER_DISABLE_KEYRING").ok();
    std::env::set_var("TERMPIER_DISABLE_KEYRING", "1");
    assert!(forced_unavailable_reason().is_some());
    let reference = credential_ref("test", "disabled-keyring-probe", "password");
    let err = availability().unwrap_err();
    assert!(err.contains("系统") || err.contains("不可用"), "{err}");
    assert!(save_secret(&reference, "must-not-be-saved-plaintext").is_err());
    assert!(load_secret(&reference).is_err());
    assert!(delete_secret(&reference).is_err());

    // Background credential worker reports the same unavailable reason; it does
    // not create a file or keep an in-process cache.
    let worker = CredentialWorker::spawn();
    assert!(worker.send(CredentialCommand::Probe { request_id: 1 }));
    let result = wait_credential(&worker, |result| {
        matches!(result, CredentialResult::Probe { .. })
    });
    match result {
        CredentialResult::Probe {
            request_id,
            result: Err(reason),
        } => {
            assert_eq!(request_id, 1);
            assert!(
                reason.contains("不可用") || reason.contains("系统"),
                "{reason}"
            );
        }
        _ => panic!("expected explicit unavailable result"),
    }
    assert!(worker.send(CredentialCommand::Load {
        request_id: 2,
        host_id: "h".into(),
        reference: reference.clone(),
    }));
    let loaded = wait_credential(&worker, |result| {
        matches!(result, CredentialResult::Loaded { .. })
    });
    assert!(matches!(
        loaded,
        CredentialResult::Loaded { result: Err(_), .. }
    ));
    drop(worker);
    match previous {
        Some(value) => std::env::set_var("TERMPIER_DISABLE_KEYRING", value),
        None => std::env::remove_var("TERMPIER_DISABLE_KEYRING"),
    }
}

fn wait_credential(
    worker: &CredentialWorker,
    mut predicate: impl FnMut(&CredentialResult) -> bool,
) -> CredentialResult {
    let started = std::time::Instant::now();
    loop {
        while let Some(result) = worker.try_recv() {
            if predicate(&result) {
                return result;
            }
        }
        if started.elapsed() > std::time::Duration::from_secs(10) {
            panic!("timed out waiting for credential worker");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn export_and_working_config_never_contain_secret_or_credential_reference() {
    let mut config = ConfigState::default();
    config
        .add_ssh_host(SshHostDraft {
            name: "host-export".into(),
            address: "192.0.2.55".into(),
            port: 2222,
            username: "dev".into(),
            env: EnvTag::Test,
            group_id: None,
        })
        .unwrap();
    config.ssh_hosts[0].auth_method = termpier::model::AuthMethod::Password;
    config.ssh_hosts[0].credential_ref = Some(credential_ref(
        "normal",
        &config.ssh_hosts[0].id,
        "password",
    ));
    config.ssh_hosts[0].favorite = true;
    let prod_tag = config.add_tag("prod").unwrap();
    config.ssh_hosts[0].tags = vec![prod_tag.id];
    let exported = export_safe_config(&config).unwrap();
    assert!(exported.contains("\"format\": \"termpier-safe-export\""));
    assert!(exported.contains("host-export"));
    assert!(!exported.contains("credential_ref"));
    assert!(!exported.contains("keyring:termpier:"));
    let secret = "P01-SECRET-NEVER-IN-EXPORT-9f8e7d";
    assert!(!exported.contains(secret));
    // Non-secret auth preference and metadata are present.
    assert!(exported.contains("\"auth_method\": \"password\""));
    assert!(exported.contains("\"favorite\": true"));
    assert!(exported.contains("\"tags\""));
}
