//! M0-R01: two separate PAM challenges followed by an actual terminal exchange.
//! Opt-in only. The launcher supplies a disposable localhost endpoint, pins its
//! host key and passes the two synthetic answers over stdin, never argv.
use std::io::BufRead;
use std::time::{Duration, Instant};
use termpier::model::AuthMethod;
use termpier::ssh::{SshCommand, SshEvent, SshStatus, SshWorker};
use termpier::store::Profile;
use zeroize::Zeroizing;

#[test]
#[ignore = "requires the isolated OpenSSH fixture in tests/fixtures/run_m2_keyboard.ps1"]
fn two_distinct_pam_rounds_then_terminal_io() {
    let port: u16 = std::env::var("TERMPIER_KI_TEST_PORT")
        .unwrap()
        .parse()
        .unwrap();
    let fingerprint = std::env::var("TERMPIER_KI_TEST_HOSTKEY").unwrap();
    assert!(port > 1024 && fingerprint.starts_with("SHA256:"));
    let mut stdin = std::io::stdin().lock();
    let mut answers = [Zeroizing::new(String::new()), Zeroizing::new(String::new())];
    for token in &mut answers {
        stdin.read_line(token).unwrap();
        let length = token.trim_end().len();
        token.truncate(length);
        assert!(token.len() == 48 && token.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    assert!(answers[0] != answers[1]);
    let dir = tempfile::tempdir().unwrap();
    let worker = SshWorker::spawn(&dir.path().join("normal/termpier.sqlite3"), Profile::Normal);
    const HOST: &str = "m2-ki-loopback";
    assert!(worker.send(SshCommand::Connect {
        host_id: HOST.into(),
        generation: 1,
        host: "127.0.0.1".into(),
        port,
        username: "tpki".into(),
        password: Zeroizing::new(String::new()),
        auth_method: AuthMethod::KeyboardInteractive,
        identity_file: None,
        save_credential_ref: None,
        keepalive_secs: 0,
        initial_terminal_id: "t1".into(),
        request_id: 1,
        cols: 80,
        rows: 24,
    }));

    let mut trusted = false;
    let mut rounds = Vec::new();
    let mut opened = false;
    let mut output = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(25);
    loop {
        assert!(
            Instant::now() < deadline,
            "timeout after {} challenges, terminal={opened}",
            rounds.len()
        );
        let Some(event) = worker.try_recv() else {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        };
        match event {
            SshEvent::HostKeyPrompt {
                host_id,
                generation,
                prompt_id,
                host,
                port: actual_port,
                fingerprint: key,
                changed,
                ..
            } => {
                assert!(!trusted && !changed && host_id == HOST && generation == 1);
                assert!(host == "127.0.0.1" && actual_port == port && key == fingerprint);
                assert!(worker.send(SshCommand::HostKeyDecision {
                    host_id,
                    generation,
                    prompt_id,
                    accept: true,
                }));
                trusted = true;
            }
            SshEvent::KeyboardInteractivePrompt {
                host_id,
                generation,
                prompt_id,
                prompts,
                ..
            } => {
                assert!(trusted && !opened && host_id == HOST && generation == 1);
                assert!(rounds.len() < 2 && !rounds.contains(&prompt_id));
                assert_eq!(prompts.len(), 1, "one question per authentication round");
                assert!(!prompts[0].0.trim().is_empty() && !prompts[0].1);
                let token = std::mem::take(&mut answers[rounds.len()]);
                rounds.push(prompt_id);
                assert!(worker.send(SshCommand::KeyboardInteractiveRespond {
                    host_id,
                    generation,
                    prompt_id,
                    responses: Some(vec![token]),
                }));
                println!("round={} nonempty=1 echo=false", rounds.len());
            }
            SshEvent::Status {
                status: SshStatus::Failed { kind, .. },
                ..
            }
            | SshEvent::TerminalOpenFailed { kind, .. } => panic!("SSH failure {kind:?}"),
            SshEvent::Status {
                status: SshStatus::Connected,
                ..
            } => assert_eq!(rounds.len(), 2),
            SshEvent::TerminalOpened {
                host_id,
                generation,
                terminal_id,
                initial,
                request_id,
            } => {
                assert_eq!(rounds.len(), 2);
                assert!(!opened && initial && request_id == 1 && terminal_id == "t1");
                assert!(host_id == HOST && generation == 1);
                opened = true;
                assert!(worker.send(SshCommand::Input {
                    host_id,
                    generation,
                    terminal_id,
                    request_id: 2,
                    data: b"tpki-ping\n".to_vec(),
                }));
            }
            SshEvent::Output {
                host_id,
                generation,
                terminal_id,
                data,
                ..
            } => {
                assert!(opened && host_id == HOST && generation == 1 && terminal_id == "t1");
                output.extend_from_slice(&data);
                assert!(output.len() <= 8192);
                // Different from the input, so a PTY echo cannot satisfy this check.
                if output
                    .windows(b"TPKI_CHANNEL_OK".len())
                    .any(|w| w == b"TPKI_CHANNEL_OK")
                {
                    break;
                }
            }
            SshEvent::CredentialSaved { .. } => panic!("one-time answer persisted"),
            SshEvent::Disconnected { .. } | SshEvent::TerminalExited { .. } => {
                panic!("closed before reply")
            }
            _ => {}
        }
    }
    println!("host_key=pinned effective_rounds=2 terminal=opened channel_reply=ok");
    worker.send(SshCommand::Disconnect {
        host_id: HOST.into(),
        generation: 1,
    });
}
