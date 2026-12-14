use std::time::{Duration, Instant};

use linux_clipboard_manager::clipboard::transfer::{
    CaptureOrderer, IncrReceiver, MAX_ACTIVE_TRANSFERS, MAX_TRANSFER_BYTES, TransferError,
    TransferProgress,
};

#[test]
fn accepts_exact_limit_and_rejects_limit_plus_one() {
    let started_at = Instant::now();
    let mut receiver =
        IncrReceiver::new(1, 1, 10, 7, MAX_TRANSFER_BYTES as u32, started_at).unwrap();
    let exact_limit = vec![b'a'; MAX_TRANSFER_BYTES];
    assert_eq!(
        receiver.push_chunk(7, 8, &exact_limit, started_at),
        Ok(TransferProgress::Continue)
    );
    let completed = receiver.push_chunk(7, 8, b"", started_at).unwrap();
    let TransferProgress::Complete(event) = completed else {
        panic!("expected the exact-limit transfer to complete");
    };
    assert_eq!(event.text.len(), MAX_TRANSFER_BYTES);
    assert!(matches!(
        IncrReceiver::new(1, 1, 10, 7, (MAX_TRANSFER_BYTES + 1) as u32, started_at),
        Err(TransferError::TooLarge { .. })
    ));
}

#[test]
fn times_out_on_idle() {
    let started_at = Instant::now();
    let receiver = IncrReceiver::new(1, 1, 10, 7, 4, started_at).unwrap();

    assert_eq!(
        receiver.check_timeout(started_at + Duration::from_secs(6)),
        Err(TransferError::IdleTimeout)
    );
}

#[test]
fn aborts_after_hard_deadline() {
    let started_at = Instant::now();
    let mut receiver = IncrReceiver::new(1, 1, 10, 7, 8, started_at).unwrap();
    assert_eq!(
        receiver.push_chunk(7, 8, b"a", started_at + Duration::from_secs(4)),
        Ok(TransferProgress::Continue)
    );

    assert_eq!(
        receiver.check_timeout(started_at + Duration::from_secs(31)),
        Err(TransferError::HardTimeout)
    );
}

#[test]
fn cancels_source_owner_death() {
    let mut orderer = CaptureOrderer::default();
    let old_generation = orderer.begin(10, 100).unwrap();
    let new_generation = orderer.begin(20, 200).unwrap();
    assert!(orderer.cancel_owner(10).is_empty());

    let emitted = orderer
        .complete(new_generation, "new owner text".to_owned())
        .unwrap();

    assert_eq!(emitted.len(), 1);
    assert_eq!(emitted[0].generation, new_generation);
    assert_ne!(emitted[0].generation, old_generation);
}

#[test]
fn rejects_wrong_type_or_format() {
    let started_at = Instant::now();
    let mut receiver = IncrReceiver::new(1, 1, 10, 7, 4, started_at).unwrap();

    assert_eq!(
        receiver.push_chunk(8, 8, b"data", started_at),
        Err(TransferError::WrongType {
            expected: 7,
            actual: 8,
        })
    );
    assert_eq!(
        receiver.push_chunk(7, 16, b"data", started_at),
        Err(TransferError::InvalidFormat(16))
    );
}

#[test]
fn valid_utf8_chunks_round_trip() {
    let started_at = Instant::now();
    let mut receiver = IncrReceiver::new(42, 3, 10, 7, 5, started_at).unwrap();
    assert_eq!(
        receiver.push_chunk(7, 8, b"caf", started_at),
        Ok(TransferProgress::Continue)
    );
    assert_eq!(
        receiver.push_chunk(7, 8, b"\xc3\xa9", started_at),
        Ok(TransferProgress::Continue)
    );

    let completed = receiver.push_chunk(7, 8, b"", started_at).unwrap();

    assert_eq!(
        completed,
        TransferProgress::Complete(linux_clipboard_manager::clipboard::transfer::CaptureEvent {
            owner: 42,
            observed_at: 10,
            generation: 3,
            text: "café".to_owned(),
        })
    );
}

#[test]
fn rejects_missing_or_short_final_chunk() {
    let started_at = Instant::now();
    let mut receiver = IncrReceiver::new(1, 1, 10, 7, 4, started_at).unwrap();
    assert_eq!(
        receiver.push_chunk(7, 8, b"abc", started_at),
        Ok(TransferProgress::Continue)
    );

    assert_eq!(
        receiver.push_chunk(7, 8, b"", started_at),
        Err(TransferError::Incomplete {
            expected: 4,
            received: 3,
        })
    );
}

#[test]
fn rejects_invalid_utf8_complete_text() {
    let started_at = Instant::now();
    let mut receiver = IncrReceiver::new(1, 1, 10, 7, 1, started_at).unwrap();
    assert_eq!(
        receiver.push_chunk(7, 8, b"\xff", started_at),
        Ok(TransferProgress::Continue)
    );

    assert_eq!(
        receiver.push_chunk(7, 8, b"", started_at),
        Err(TransferError::InvalidUtf8)
    );
}

#[test]
fn ignores_superseded_generation() {
    let mut orderer = CaptureOrderer::default();
    let old_generation = orderer.begin(10, 100).unwrap();
    let new_generation = orderer.begin(20, 200).unwrap();
    orderer.cancel(old_generation).unwrap();

    let emitted = orderer
        .complete(new_generation, "new owner text".to_owned())
        .unwrap();

    assert_eq!(emitted.len(), 1);
    assert_eq!(emitted[0].generation, new_generation);
}

#[test]
fn completed_generations_keep_observed_order() {
    let mut orderer = CaptureOrderer::default();
    let first = orderer.begin(10, 100).unwrap();
    let second = orderer.begin(20, 200).unwrap();

    assert!(
        orderer
            .complete(second, "second".to_owned())
            .unwrap()
            .is_empty()
    );
    let emitted = orderer.complete(first, "first".to_owned()).unwrap();

    assert_eq!(emitted[0].generation, first);
    assert_eq!(emitted[0].text, "first");
    assert_eq!(emitted[1].generation, second);
    assert_eq!(emitted[1].text, "second");
}

#[test]
fn rapid_owner_changes_do_not_wedge_loop() {
    let mut orderer = CaptureOrderer::default();
    let generations: Vec<_> = (0..MAX_ACTIVE_TRANSFERS)
        .map(|owner| orderer.begin(owner as u32, owner as i64).unwrap())
        .collect();
    let last = *generations.last().unwrap();
    orderer.complete(last, "latest".to_owned()).unwrap();
    let mut emitted = Vec::new();
    for generation in generations.iter().take(MAX_ACTIVE_TRANSFERS - 1) {
        emitted.extend(orderer.cancel(*generation).unwrap());
    }

    let next = orderer.begin(99, 99).unwrap();
    emitted.extend(orderer.complete(next, "after burst".to_owned()).unwrap());

    assert_eq!(emitted.len(), 2);
    assert_eq!(emitted[0].generation, last);
    assert_eq!(emitted[0].text, "latest");
    assert_eq!(emitted[1].generation, next);
}

#[test]
fn caps_active_generations_at_eight() {
    let mut orderer = CaptureOrderer::default();
    for owner in 0..MAX_ACTIVE_TRANSFERS {
        orderer.begin(owner as u32, owner as i64).unwrap();
    }

    assert!(matches!(
        orderer.begin(99, 99),
        Err(TransferError::TooManyTransfers {
            max: MAX_ACTIVE_TRANSFERS
        })
    ));
}

#[test]
fn malformed_transfer_does_not_block_next_transfer() {
    let started_at = Instant::now();
    let mut orderer = CaptureOrderer::default();
    let malformed = orderer.begin(10, 100).unwrap();
    let mut receiver = IncrReceiver::new(10, malformed, 100, 7, 2, started_at).unwrap();
    assert!(matches!(
        receiver.push_chunk(8, 8, b"x", started_at),
        Err(TransferError::WrongType { .. })
    ));
    orderer.cancel(malformed).unwrap();
    let next = orderer.begin(20, 200).unwrap();

    let emitted = orderer.complete(next, "valid".to_owned()).unwrap();

    assert_eq!(emitted.len(), 1);
    assert_eq!(emitted[0].generation, next);
    assert_eq!(emitted[0].text, "valid");
}
