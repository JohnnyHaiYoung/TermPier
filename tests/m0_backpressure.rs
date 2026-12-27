//! M0-04: real Tokio I/O and queues, with a bounded in-memory link instead of SSH.

use std::{io::ErrorKind, pin::pin, time::Duration};

use futures::poll;
use termpier::{
    m0::{GenerationRegistry, TargetOutcome, TargetSnapshot, TerminalProbe},
    monitor::MonitorFastData,
};
use tokio::{
    io::{duplex, AsyncReadExt, AsyncWriteExt, DuplexStream},
    runtime::Handle,
    sync::{mpsc, oneshot, watch},
    task::JoinSet,
    time::timeout,
};

const ROUNDS: u64 = 20;
const SLOTS: usize = 3;
const CHUNK: usize = 17;
const WINDOW: usize = SLOTS * CHUNK;

// Each test owns a current-thread runtime. Dropping a timed-out round drops
// its JoinSet (aborting any remaining workers); success requires actual joins.
async fn rounds(mut run: impl AsyncFnMut(u64)) {
    let metrics = Handle::current().metrics();
    for round in 1..=ROUNDS {
        timeout(Duration::from_secs(5), run(round))
            .await
            .unwrap_or_else(|_| panic!("round {round} timed out"));
        assert_eq!(metrics.num_alive_tasks(), 0, "round {round} leaked a task");
    }
}

fn target(workspace: &str, generation: u64) -> TargetSnapshot {
    TargetSnapshot::new(workspace, generation, 1).unwrap()
}

#[derive(Debug, PartialEq, Eq)]
enum Exit {
    Eof,
    Cancelled,
    Closed,
}

async fn expect_exit(mut worker: JoinSet<Exit>, expected: Exit) {
    assert_eq!(worker.join_next().await.unwrap().unwrap(), expected);
    assert!(worker.is_empty());
}

type Frame = (TargetSnapshot, Vec<u8>);

struct Relay {
    peer: DuplexStream,
    queue: mpsc::Receiver<Frame>,
    cancel: oneshot::Sender<()>,
    worker: JoinSet<Exit>,
}

// Withhold input or fill exactly one window. Signal only after witnessing
// Pending, so the driver never guesses when the worker has stalled.
async fn stalled(target: TargetSnapshot, prefix: &[u8]) -> Relay {
    assert!(prefix.is_empty() || prefix.len() == WINDOW);
    let (mut peer, mut link) = duplex(WINDOW);
    peer.write_all(prefix).await.unwrap();
    let (tx, queue) = mpsc::channel(SLOTS);
    let (cancel, cancelled) = oneshot::channel();
    let (ready, pending) = oneshot::channel();
    let mut worker = JoinSet::new();
    worker.spawn(async move {
        let mut pump = pin!(async {
            let mut buf = [0; CHUNK];
            // Reserve before reading: a saturated queue stops transport reads.
            while let Ok(slot) = tx.reserve().await {
                let n = link.read(&mut buf).await.unwrap();
                if n == 0 {
                    return Exit::Eof;
                }
                slot.send((target.clone(), buf[..n].to_vec()));
            }
            Exit::Closed
        });
        assert!(poll!(&mut pump).is_pending());
        ready.send(()).unwrap();
        tokio::select! {
            biased;
            _ = cancelled => Exit::Cancelled,
            _ = tx.closed() => Exit::Closed,
            exit = pump => exit,
        }
    });
    pending.await.unwrap();
    assert_eq!(queue.len() * CHUNK, prefix.len());
    Relay {
        peer,
        queue,
        cancel,
        worker,
    }
}

#[tokio::test]
async fn full_queue_backpressures_the_peer_then_delivers_every_terminal_byte() {
    rounds(async |round| {
        let input: String = (0..2048)
            .map(|i| format!("{round:02}:{i:04} \x1b[32m栈港🙂\x1b[0m\r\n"))
            .collect();
        let (prefix, rest) = input.as_bytes().split_at(WINDOW);
        let owner = target("A", round);
        let mut relay = stalled(owner.clone(), prefix).await;
        assert_eq!(relay.queue.capacity(), 0);
        // The queue and link now each hold one window; the next byte must wait.
        relay.peer.write_all(&rest[..WINDOW]).await.unwrap();
        let mut write = pin!(async {
            relay.peer.write_all(&rest[WINDOW..]).await.unwrap();
            relay.peer.shutdown().await.unwrap();
        });
        assert!(poll!(&mut write).is_pending());

        let drain = async {
            let mut terminal = TerminalProbe::with_scrollback(4, 40, 8).unwrap();
            let mut offset = 0;
            while let Some((dest, bytes)) = relay.queue.recv().await {
                assert_eq!(dest, owner);
                assert!((1..=CHUNK).contains(&bytes.len()));
                assert_eq!(bytes, input.as_bytes()[offset..offset + bytes.len()]);
                offset += terminal.process(&bytes);
            }
            assert_eq!(offset, input.len());
            assert!(terminal
                .contents()
                .contains(&format!("{round:02}:2047 栈港🙂")));
        };
        tokio::join!(write, drain);
        expect_exit(relay.worker, Exit::Eof).await;
    })
    .await;
}

#[tokio::test]
async fn cancellation_and_close_interrupt_both_idle_reads_and_full_queues() {
    rounds(async |round| {
        for prefix in [&[][..], &[b'x'; WINDOW][..]] {
            for expected in [Exit::Cancelled, Exit::Closed] {
                let mut relay = stalled(target("A", round), prefix).await;
                let mut write = pin!(relay.peer.write_all(&[0; WINDOW + 1]));
                if !prefix.is_empty() {
                    assert!(poll!(&mut write).is_pending());
                }
                if expected == Exit::Cancelled {
                    relay.cancel.send(()).unwrap();
                } else {
                    relay.queue.close();
                }
                // No draining to help the worker exit. Already queued data survives.
                expect_exit(relay.worker, expected).await;
                assert_eq!(write.await.unwrap_err().kind(), ErrorKind::BrokenPipe);
                assert_eq!(relay.queue.sender_strong_count(), 0);
                let mut accepted = Vec::new();
                while let Some((_, bytes)) = relay.queue.recv().await {
                    accepted.extend(bytes);
                }
                assert_eq!(accepted, prefix);
            }
        }
    })
    .await;
}

#[tokio::test]
async fn stalled_terminal_does_not_block_latest_only_monitor_updates() {
    rounds(async |round| {
        let owner = target("A", round);
        let relay = stalled(owner.clone(), &[b'x'; WINDOW]).await;
        let (tx, mut slow) = watch::channel((owner.clone(), MonitorFastData::default()));
        let mut fast = slow.clone();
        for batch in 0..4 {
            for sample in 1..=1024 {
                let data = MonitorFastData {
                    memory_used_kb: batch * 1024 + sample,
                    ..Default::default()
                };
                tx.send((owner.clone(), data)).unwrap();
            }
            fast.changed().await.unwrap();
            assert_eq!(fast.borrow().1.memory_used_kb, (batch + 1) * 1024);
            assert!(!fast.has_changed().unwrap());
        }
        drop(tx);
        slow.changed().await.unwrap();
        assert_eq!(slow.borrow().0, owner);
        assert_eq!(slow.borrow().1.memory_used_kb, 4096);
        assert!(slow.changed().await.is_err());
        assert!(fast.changed().await.is_err());
        assert_eq!(relay.queue.len(), SLOTS);
        relay.cancel.send(()).unwrap();
        expect_exit(relay.worker, Exit::Cancelled).await;
    })
    .await;
}

#[tokio::test]
async fn stalled_link_recovers_and_late_data_cannot_contaminate_a_reconnect() {
    rounds(async |round| {
        let mut registry = GenerationRegistry::default();
        registry.register("A", round).unwrap();
        registry.register("B", round).unwrap();
        let mut old = stalled(target("A", round), &[]).await;
        let mut other = stalled(target("B", round), &[]).await;

        // Link A drops mid-codepoint. Leave its last callback queued until
        // after the replacement connection has written to the new screen.
        old.peer.write_all(b"stale\xe6").await.unwrap();
        drop(old.peer);
        expect_exit(old.worker, Exit::Eof).await;
        assert_eq!(old.queue.len(), 1);
        let next = registry.reconnect("A").unwrap();
        assert_eq!(next, round + 1);
        let mut fresh = stalled(target("A", next), &[]).await;
        let mut a = TerminalProbe::with_default_history(3, 40).unwrap();
        let mut b = TerminalProbe::with_default_history(3, 40).unwrap();
        let mut deliver = |(dest, bytes): Frame| {
            let outcome = registry.validate(&dest);
            if outcome == TargetOutcome::Current {
                match dest.workspace_id.as_str() {
                    "A" => a.process(&bytes),
                    "B" => b.process(&bytes),
                    _ => panic!("unknown destination"),
                };
            }
            outcome
        };
        // Simulate a gap inside UTF-8. B must progress before A resumes.
        fresh.peer.write_all(b"new\xe6").await.unwrap();
        assert_eq!(
            deliver(fresh.queue.recv().await.unwrap()),
            TargetOutcome::Current
        );
        {
            let mut resume = pin!(fresh.queue.recv());
            assert!(poll!(&mut resume).is_pending());
            other.peer.write_all(b"independent").await.unwrap();
            assert_eq!(
                deliver(other.queue.recv().await.unwrap()),
                TargetOutcome::Current
            );
            assert_eq!(
                deliver(old.queue.recv().await.unwrap()),
                TargetOutcome::StaleGeneration {
                    received: round,
                    current: next
                }
            );
            fresh.peer.write_all(b"\xa0\x88").await.unwrap();
            assert_eq!(deliver(resume.await.unwrap()), TargetOutcome::Current);
        }
        assert_eq!(a.contents(), "new栈");
        assert_eq!(b.contents(), "independent");
        assert_eq!(registry.discarded(), 1);
        for mut relay in [fresh, other] {
            drop(relay.peer);
            expect_exit(relay.worker, Exit::Eof).await;
            assert!(relay.queue.recv().await.is_none());
        }
    })
    .await;
}
