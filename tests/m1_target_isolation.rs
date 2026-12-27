//! M1-02 focused tests: strongly typed identifiers and unified target snapshots.
//!
//! The tests treat identifiers, snapshots and the generation registry as
//! product-core models: no test reads an "active tab" or a display label to
//! decide what a snapshot points at. Two workspaces with the same visible name
//! remain distinct identities, and only a snapshot whose generation is still
//! current is accepted.

use std::collections::HashSet;
use std::str::FromStr;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::json;
use termpier::m1::ids::{
    ChannelId, ConnectionGeneration, HostProfileId, IdError, LocalSessionId, OperationId,
    RequestId, WorkspaceId, MAX_ID_LEN,
};
use termpier::m1::target::{GenerationRegistry, RegistryError, TargetOutcome, TargetSnapshot};

fn generation(value: u64) -> ConnectionGeneration {
    ConnectionGeneration::new(value).expect("test generation must be non-zero")
}

fn request_id(value: u64) -> RequestId {
    RequestId::new(value).expect("test request id must be non-zero")
}

fn workspace(value: &str) -> WorkspaceId {
    WorkspaceId::new(value).expect("test workspace id must be a valid token")
}

fn json_roundtrip<T>(value: &T) -> T
where
    T: Serialize + DeserializeOwned,
{
    let encoded = serde_json::to_string(value).expect("serialize identifier");
    serde_json::from_str(&encoded).expect("deserialize identifier")
}

#[test]
fn string_identifiers_reject_empty_and_malformed_tokens() {
    macro_rules! check_token_rules {
        ($ty:ty, $kind:literal) => {{
            assert_eq!(<$ty>::new("").unwrap_err(), IdError::Empty { kind: $kind });
            assert_eq!(
                <$ty>::new(" \t\n ").unwrap_err(),
                IdError::Empty { kind: $kind }
            );
            assert_eq!(
                <$ty>::new(" leading").unwrap_err(),
                IdError::SurroundingWhitespace { kind: $kind }
            );
            assert_eq!(
                <$ty>::new("trailing ").unwrap_err(),
                IdError::SurroundingWhitespace { kind: $kind }
            );
            assert_eq!(
                <$ty>::new("in ner").unwrap_err(),
                IdError::InvalidCharacter { kind: $kind }
            );
            assert_eq!(
                <$ty>::new("line\nbreak").unwrap_err(),
                IdError::InvalidCharacter { kind: $kind }
            );
            assert_eq!(
                <$ty>::new("nul\0byte").unwrap_err(),
                IdError::InvalidCharacter { kind: $kind }
            );
            assert!(<$ty>::new("a".repeat(MAX_ID_LEN)).is_ok());
            assert_eq!(
                <$ty>::new("a".repeat(MAX_ID_LEN + 1)).unwrap_err(),
                IdError::TooLong { kind: $kind }
            );

            let id = <$ty>::new("opaque-0123_ABC").unwrap();
            assert_eq!(id.as_str(), "opaque-0123_ABC");
            assert_eq!(id.to_string(), "opaque-0123_ABC");
            let borrowed: &str = id.as_ref();
            assert_eq!(borrowed, "opaque-0123_ABC");
            assert_eq!(<$ty>::from_str("opaque-0123_ABC").unwrap(), id);
            assert_eq!(
                <$ty>::try_from(String::from("opaque-0123_ABC")).unwrap(),
                id
            );
            assert_eq!(<$ty>::try_from("opaque-0123_ABC").unwrap(), id);
            assert_eq!(id.clone().into_string(), "opaque-0123_ABC");
            assert!(matches!(<$ty>::from_str(""), Err(IdError::Empty { .. })));
        }};
    }

    check_token_rules!(HostProfileId, "host profile id");
    check_token_rules!(WorkspaceId, "workspace id");
    check_token_rules!(ChannelId, "channel id");
    check_token_rules!(LocalSessionId, "local session id");
    check_token_rules!(OperationId, "operation id");

    assert_eq!(
        WorkspaceId::new(" ").unwrap_err().kind(),
        "workspace id",
        "errors keep the identifier kind for diagnostics"
    );
    assert_eq!(
        IdError::Zero { kind: "request id" }.to_string(),
        "the request id must be non-zero"
    );
    assert_eq!(
        IdError::Empty {
            kind: "workspace id"
        }
        .to_string(),
        "the workspace id must not be empty"
    );

    // Identifiers are compared exactly: no trimming, case folding or Unicode
    // normalization silently aliases two different tokens.
    assert_ne!(workspace("ws-a"), workspace("WS-A"));
    assert_ne!(workspace("ws-a"), workspace("ws-a_"));
    assert_eq!(workspace("ws-a"), workspace("ws-a"));
    assert!(WorkspaceId::new(" ws-a").is_err());
}

#[test]
fn numeric_identifiers_reject_zero_and_validate_parsing() {
    assert_eq!(
        ConnectionGeneration::new(0).unwrap_err(),
        IdError::Zero {
            kind: "connection generation"
        }
    );
    assert_eq!(
        RequestId::new(0).unwrap_err(),
        IdError::Zero { kind: "request id" }
    );
    assert_eq!(
        ConnectionGeneration::new(0).unwrap_err().to_string(),
        "the connection generation must be non-zero"
    );

    let gen_seven = generation(7);
    assert_eq!(gen_seven.get(), 7);
    assert_eq!(gen_seven.to_string(), "7");
    assert_eq!(ConnectionGeneration::from_str("7").unwrap(), gen_seven);
    assert_eq!(ConnectionGeneration::try_from(7_u64).unwrap(), gen_seven);
    assert_eq!(
        ConnectionGeneration::from_str("0").unwrap_err(),
        IdError::Zero {
            kind: "connection generation"
        }
    );
    assert_eq!(
        ConnectionGeneration::from_str("-1").unwrap_err(),
        IdError::InvalidNumber {
            kind: "connection generation",
            input: "-1".to_string()
        }
    );
    assert_eq!(
        ConnectionGeneration::from_str("seven").unwrap_err(),
        IdError::InvalidNumber {
            kind: "connection generation",
            input: "seven".to_string()
        }
    );
    assert_eq!(gen_seven.checked_next(), Some(generation(8)));
    assert_eq!(ConnectionGeneration::FIRST.get(), 1);
    assert_eq!(ConnectionGeneration::MAX.get(), u64::MAX);
    assert_eq!(ConnectionGeneration::MAX.checked_next(), None);

    let request = request_id(42);
    assert_eq!(request.get(), 42);
    assert_eq!(request.to_string(), "42");
    assert_eq!(RequestId::from_str("42").unwrap(), request);
    assert_eq!(request.checked_next(), Some(request_id(43)));
    assert_eq!(request_id(u64::MAX).checked_next(), None);
    assert!(RequestId::from_str("0").is_err());
    assert!(RequestId::from_str("4.2").is_err());
}

#[test]
fn generated_string_identifiers_are_unique_valid_and_roundtrip() {
    macro_rules! check_generated {
        ($ty:ty, $prefix:literal) => {{
            let mut seen = HashSet::new();
            for _ in 0..256 {
                let id = <$ty>::generate();
                assert!(
                    id.as_str().starts_with(concat!($prefix, "-")),
                    "unexpected prefix: {id}"
                );
                assert!(id.as_str().len() <= MAX_ID_LEN);
                assert_eq!(<$ty>::from_str(id.as_str()).unwrap(), id);
                assert_eq!(
                    json_roundtrip(&id),
                    id,
                    "generated identifiers must survive serialization unchanged"
                );
                assert!(seen.insert(id), "generated identifiers must be unique");
            }
            assert_eq!(seen.len(), 256);
        }};
    }

    check_generated!(HostProfileId, "host");
    check_generated!(WorkspaceId, "ws");
    check_generated!(ChannelId, "chan");
    check_generated!(LocalSessionId, "local");
    check_generated!(OperationId, "op");
}

#[test]
fn generated_identifiers_stay_unique_across_threads() {
    let handles: Vec<_> = (0..8)
        .map(|_| {
            std::thread::spawn(|| {
                (0..256)
                    .map(|_| WorkspaceId::generate())
                    .collect::<Vec<_>>()
            })
        })
        .collect();

    let mut all = HashSet::new();
    for handle in handles {
        for id in handle.join().expect("generator thread") {
            assert!(all.insert(id), "concurrent generation produced a duplicate");
        }
    }
    assert_eq!(all.len(), 8 * 256);
}

#[test]
fn generated_request_ids_are_unique_and_non_zero() {
    let ids: HashSet<RequestId> = (0..1024).map(|_| RequestId::generate()).collect();
    assert_eq!(ids.len(), 1024);
    assert!(ids.iter().all(|id| id.get() != 0));

    // Decoding a stored maximum value keeps that value instead of regenerating.
    let decoded: RequestId = serde_json::from_str("18446744073709551615").unwrap();
    assert_eq!(decoded, request_id(u64::MAX));
    assert_eq!(
        serde_json::to_string(&decoded).unwrap(),
        "18446744073709551615"
    );
}

#[test]
fn identifiers_roundtrip_as_stable_primitives_and_reject_invalid_json() {
    let host = HostProfileId::new("host-abc").unwrap();
    assert_eq!(serde_json::to_string(&host).unwrap(), "\"host-abc\"");
    assert_eq!(
        serde_json::from_str::<HostProfileId>("\"host-abc\"").unwrap(),
        host
    );
    assert!(serde_json::from_str::<HostProfileId>("\"\"").is_err());
    assert!(serde_json::from_str::<HostProfileId>("\" padded\"").is_err());
    assert!(serde_json::from_str::<HostProfileId>("7").is_err());

    let workspace = workspace("ws-a");
    let channel = ChannelId::new("chan-7").unwrap();
    let local = LocalSessionId::new("local-1").unwrap();
    let operation = OperationId::new("op-3").unwrap();
    assert_eq!(json_roundtrip(&host), host);
    assert_eq!(json_roundtrip(&workspace), workspace);
    assert_eq!(json_roundtrip(&channel), channel);
    assert_eq!(json_roundtrip(&local), local);
    assert_eq!(json_roundtrip(&operation), operation);
    assert_eq!(serde_json::to_string(&channel).unwrap(), "\"chan-7\"");
    assert_eq!(serde_json::to_string(&local).unwrap(), "\"local-1\"");
    assert_eq!(serde_json::to_string(&operation).unwrap(), "\"op-3\"");

    let gen_nine = generation(9);
    assert_eq!(serde_json::to_string(&gen_nine).unwrap(), "9");
    assert_eq!(
        serde_json::from_str::<ConnectionGeneration>("9").unwrap(),
        gen_nine
    );
    assert_eq!(json_roundtrip(&gen_nine), gen_nine);
    assert!(serde_json::from_str::<ConnectionGeneration>("0").is_err());
    assert!(serde_json::from_str::<ConnectionGeneration>("\"9\"").is_err());
    assert!(serde_json::from_str::<ConnectionGeneration>("-1").is_err());
    let error = serde_json::from_str::<ConnectionGeneration>("0").unwrap_err();
    assert!(
        error.to_string().contains("non-zero"),
        "unexpected decode error: {error}"
    );

    let request = request_id(11);
    assert_eq!(serde_json::to_string(&request).unwrap(), "11");
    assert_eq!(serde_json::from_str::<RequestId>("11").unwrap(), request);
    assert_eq!(json_roundtrip(&request), request);
    assert!(serde_json::from_str::<RequestId>("0").is_err());
    assert!(serde_json::from_str::<RequestId>("\"11\"").is_err());
}

#[test]
fn target_snapshot_roundtrips_and_rejects_invalid_payloads_on_decode() {
    let workspace_id = workspace("ws-a");
    let snapshot = TargetSnapshot::new(workspace_id.clone(), generation(2), request_id(9));

    assert_eq!(snapshot.workspace_id(), &workspace_id);
    assert_eq!(snapshot.connection_generation(), generation(2));
    assert_eq!(snapshot.request_id(), request_id(9));
    assert_eq!(
        snapshot.clone().into_parts(),
        (workspace_id.clone(), generation(2), request_id(9))
    );
    assert_eq!(snapshot.clone(), snapshot);

    let encoded = serde_json::to_string(&snapshot).unwrap();
    assert_eq!(
        encoded,
        "{\"workspace_id\":\"ws-a\",\"connection_generation\":2,\"request_id\":9}"
    );
    assert_eq!(
        serde_json::from_str::<TargetSnapshot>(&encoded).unwrap(),
        snapshot
    );
    assert_eq!(json_roundtrip(&snapshot), snapshot);
    assert_eq!(
        serde_json::to_value(&snapshot).unwrap(),
        json!({
            "workspace_id": "ws-a",
            "connection_generation": 2,
            "request_id": 9
        })
    );

    // Decoding re-validates every field: JSON cannot smuggle in an invalid snapshot.
    for payload in [
        r#"{"workspace_id":"","connection_generation":2,"request_id":9}"#,
        r#"{"workspace_id":" ","connection_generation":2,"request_id":9}"#,
        r#"{"workspace_id":"ws a","connection_generation":2,"request_id":9}"#,
        r#"{"workspace_id":"ws-a","connection_generation":0,"request_id":9}"#,
        r#"{"workspace_id":"ws-a","connection_generation":2,"request_id":0}"#,
        r#"{"workspace_id":"ws-a","connection_generation":2}"#,
        r#"{"workspace_id":"ws-a","connection_generation":"2","request_id":9}"#,
    ] {
        assert!(
            serde_json::from_str::<TargetSnapshot>(payload).is_err(),
            "payload must be rejected: {payload}"
        );
    }

    assert_eq!(TargetSnapshot::from_raw("ws-a", 2, 9).unwrap(), snapshot);
    assert!(matches!(
        TargetSnapshot::from_raw("", 2, 9),
        Err(IdError::Empty { .. })
    ));
    assert!(matches!(
        TargetSnapshot::from_raw("ws-a", 0, 9),
        Err(IdError::Zero { .. })
    ));
    assert!(matches!(
        TargetSnapshot::from_raw("ws-a", 2, 0),
        Err(IdError::Zero { .. })
    ));
}

#[test]
fn same_named_targets_stay_isolated_across_reconnect() {
    // Two servers may share the same visible name ("production"). The name is a
    // label, not an identity: each profile and each opened workspace gets its
    // own generated identifier.
    let visible_name_a = "production";
    let visible_name_b = "production";
    assert_eq!(visible_name_a, visible_name_b);

    let profile_a = HostProfileId::generate();
    let profile_b = HostProfileId::generate();
    assert_ne!(
        profile_a, profile_b,
        "same-named profiles must still have distinct IDs"
    );

    let workspace_a = WorkspaceId::generate();
    let workspace_b = WorkspaceId::generate();
    assert_ne!(workspace_a, workspace_b);

    // "terminal 1" in A and in B are distinct channels even though both are the
    // first channel of the first generation in their own workspace.
    let channel_a = ChannelId::generate();
    let channel_b = ChannelId::generate();
    assert_ne!(channel_a, channel_b);

    let mut registry = GenerationRegistry::new();
    assert!(registry.is_empty());
    registry
        .register(&workspace_a, ConnectionGeneration::FIRST)
        .unwrap();
    registry
        .register(&workspace_b, ConnectionGeneration::FIRST)
        .unwrap();
    assert_eq!(registry.len(), 2);

    let request = request_id(7);
    let a_v1 = TargetSnapshot::new(workspace_a.clone(), ConnectionGeneration::FIRST, request);
    let b_v1 = TargetSnapshot::new(workspace_b.clone(), ConnectionGeneration::FIRST, request);
    assert_ne!(
        a_v1, b_v1,
        "equal labels and request ids must not collapse two workspaces into one target"
    );
    assert_eq!(registry.validate(&a_v1), TargetOutcome::Current);
    assert_eq!(registry.validate(&b_v1), TargetOutcome::Current);
    assert_eq!(registry.rejected(), 0);

    // Reconnecting A advances only A. B's current snapshot stays valid.
    let a_v2_generation = registry.reconnect(&workspace_a).unwrap();
    assert_eq!(a_v2_generation.get(), 2);
    assert_eq!(registry.current(&workspace_a), Some(a_v2_generation));
    assert_eq!(
        registry.current(&workspace_b),
        Some(ConnectionGeneration::FIRST)
    );
    assert_eq!(
        registry.validate(&a_v1),
        TargetOutcome::StaleGeneration {
            received: ConnectionGeneration::FIRST,
            current: a_v2_generation,
        }
    );
    assert_eq!(registry.validate(&b_v1), TargetOutcome::Current);
    assert_eq!(registry.rejected(), 1);
    assert_eq!(registry.rejected_stale_generation(), 1);
    assert_eq!(registry.rejected_unknown_workspace(), 0);

    let a_v2 = TargetSnapshot::new(workspace_a.clone(), a_v2_generation, request_id(8));
    assert_eq!(registry.validate(&a_v2), TargetOutcome::Current);
    assert!(registry.is_current(&a_v2));
    assert!(!registry.is_current(&a_v1));
    assert_eq!(
        registry.rejected(),
        1,
        "Current results and read-only checks are not rejections"
    );

    // The old snapshot was not mutated by the reconnect; it simply no longer validates.
    assert_eq!(a_v1.connection_generation(), ConnectionGeneration::FIRST);
    assert_eq!(a_v1.workspace_id(), &workspace_a);
    assert_eq!(a_v1.request_id(), request);
}

#[test]
fn unknown_workspaces_and_stale_generations_are_rejected_and_counted() {
    let known = workspace("ws-known");
    let unknown = workspace("ws-unknown");
    let mut registry = GenerationRegistry::default();
    assert!(registry.is_empty());

    let unknown_target =
        TargetSnapshot::new(unknown.clone(), ConnectionGeneration::FIRST, request_id(1));
    assert!(!registry.is_current(&unknown_target));
    assert_eq!(
        registry.validate(&unknown_target),
        TargetOutcome::UnknownWorkspace
    );
    assert_eq!(
        registry.validate(&unknown_target),
        TargetOutcome::UnknownWorkspace
    );
    assert_eq!(registry.rejected(), 2);
    assert_eq!(registry.rejected_unknown_workspace(), 2);
    assert_eq!(registry.rejected_stale_generation(), 0);
    assert!(
        registry.is_empty(),
        "validation must not register a workspace"
    );
    assert_eq!(registry.current(&unknown), None);

    assert_eq!(
        registry.reconnect(&unknown),
        Err(RegistryError::UnknownWorkspace)
    );
    assert_eq!(
        registry.rejected(),
        2,
        "a failed reconnect is not a snapshot rejection"
    );
    assert!(registry.is_empty());

    registry
        .register(&known, ConnectionGeneration::FIRST)
        .unwrap();
    let current_v1 = TargetSnapshot::new(known.clone(), generation(1), request_id(2));
    assert_eq!(registry.validate(&current_v1), TargetOutcome::Current);
    assert_eq!(registry.rejected(), 2);

    assert_eq!(registry.reconnect(&known), Ok(generation(2)));
    assert_eq!(registry.reconnect(&known), Ok(generation(3)));

    let stale_v1 = current_v1.clone();
    let stale_v2 = TargetSnapshot::new(known.clone(), generation(2), request_id(3));
    let future_v4 = TargetSnapshot::new(known.clone(), generation(4), request_id(4));
    assert_eq!(
        registry.validate(&stale_v1),
        TargetOutcome::StaleGeneration {
            received: generation(1),
            current: generation(3),
        }
    );
    assert_eq!(
        registry.validate(&stale_v2),
        TargetOutcome::StaleGeneration {
            received: generation(2),
            current: generation(3),
        }
    );
    assert_eq!(
        registry.validate(&future_v4),
        TargetOutcome::StaleGeneration {
            received: generation(4),
            current: generation(3),
        }
    );
    assert_eq!(registry.rejected(), 5);
    assert_eq!(registry.rejected_unknown_workspace(), 2);
    assert_eq!(registry.rejected_stale_generation(), 3);
    assert!(!TargetOutcome::UnknownWorkspace.is_current());
    assert!(TargetOutcome::Current.is_current());

    // A read-only check never changes the rejection count.
    assert!(!registry.is_current(&stale_v2));
    assert_eq!(registry.rejected(), 5);

    let current_v3 = TargetSnapshot::new(known.clone(), generation(3), request_id(5));
    assert_eq!(registry.validate(&current_v3), TargetOutcome::Current);
    assert_eq!(registry.rejected(), 5);
    assert_eq!(registry.current(&known), Some(generation(3)));

    // Another request id in the current generation is still current: request ids
    // correlate callbacks and are not connection generations.
    let another_request = TargetSnapshot::new(known.clone(), generation(3), request_id(6));
    assert_eq!(registry.validate(&another_request), TargetOutcome::Current);
    assert_eq!(registry.rejected(), 5);
}

#[test]
fn registry_refuses_duplicate_registration_and_exhausted_generations() {
    let a = workspace("ws-a");
    let mut registry = GenerationRegistry::new();
    registry.register(&a, generation(5)).unwrap();
    assert_eq!(registry.current(&a), Some(generation(5)));
    assert!(registry.contains(&a));

    // Registering again cannot roll the workspace back to an older generation.
    assert_eq!(
        registry.register(&a, generation(1)),
        Err(RegistryError::AlreadyRegistered)
    );
    assert_eq!(
        registry.register(&a, generation(5)),
        Err(RegistryError::AlreadyRegistered)
    );
    assert_eq!(registry.current(&a), Some(generation(5)));
    assert_eq!(registry.len(), 1);
    assert_eq!(
        registry.rejected(),
        0,
        "failed registration is not a snapshot rejection"
    );
    assert_eq!(
        registry.validate(&TargetSnapshot::new(
            a.clone(),
            generation(1),
            request_id(1)
        )),
        TargetOutcome::StaleGeneration {
            received: generation(1),
            current: generation(5),
        }
    );
    assert_eq!(
        registry.validate(&TargetSnapshot::new(
            a.clone(),
            generation(5),
            request_id(2)
        )),
        TargetOutcome::Current
    );
    assert_eq!(registry.rejected_stale_generation(), 1);
    assert_eq!(registry.rejected(), 1);

    // unregister closes the workspace and allows a clean future registration.
    assert_eq!(registry.unregister(&a), Some(generation(5)));
    assert_eq!(registry.unregister(&a), None);
    assert!(registry.is_empty());
    assert_eq!(registry.reconnect(&a), Err(RegistryError::UnknownWorkspace));
    assert_eq!(
        registry.validate(&TargetSnapshot::new(
            a.clone(),
            generation(5),
            request_id(3)
        )),
        TargetOutcome::UnknownWorkspace
    );
    assert_eq!(registry.rejected_unknown_workspace(), 1);
    registry.register(&a, ConnectionGeneration::FIRST).unwrap();
    assert_eq!(
        registry.validate(&TargetSnapshot::new(
            a.clone(),
            ConnectionGeneration::FIRST,
            request_id(4)
        )),
        TargetOutcome::Current
    );

    // A generation at u64::MAX cannot advance and stays intact.
    let b = workspace("ws-b");
    registry.register(&b, ConnectionGeneration::MAX).unwrap();
    assert_eq!(
        registry.reconnect(&b),
        Err(RegistryError::GenerationExhausted)
    );
    assert_eq!(registry.current(&b), Some(ConnectionGeneration::MAX));
    assert_eq!(
        registry.validate(&TargetSnapshot::new(
            b.clone(),
            ConnectionGeneration::MAX,
            request_id(5)
        )),
        TargetOutcome::Current
    );
    assert_eq!(
        registry.register(&b, ConnectionGeneration::MAX),
        Err(RegistryError::AlreadyRegistered)
    );
}
