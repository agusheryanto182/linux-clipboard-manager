use std::sync::mpsc::sync_channel;
use std::thread;
use std::time::Duration;

use linux_clipboard_manager::clipboard::x11::{ClipboardCommand, ClipboardControl, X11EventWaker};
use mio::{Events, Poll, Token};

#[test]
fn mio_waker_releases_waiting_event_loop() {
    let mut poll = Poll::new().unwrap();
    let token = Token(17);
    let waker = X11EventWaker::new(poll.registry(), token).unwrap();
    let thread_waker = waker.clone();
    let wake_thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(10));
        thread_waker.wake().unwrap();
    });
    let mut events = Events::with_capacity(8);

    poll.poll(&mut events, Some(Duration::from_secs(1)))
        .unwrap();
    wake_thread.join().unwrap();

    assert!(events.iter().any(|event| event.token() == token));
}

#[test]
fn pause_waits_for_x11_owner_acknowledgement() {
    let poll = Poll::new().unwrap();
    let waker = X11EventWaker::new(poll.registry(), Token(23)).unwrap();
    let (sender, receiver) = sync_channel(2);
    let control = ClipboardControl::new(sender, waker);
    let pause = thread::spawn(move || control.pause_and_wait(Duration::from_secs(1)));

    match receiver.recv_timeout(Duration::from_secs(1)).unwrap() {
        ClipboardCommand::PauseWithAck(reply) => reply.send(()).unwrap(),
        _ => panic!("expected a pause command with acknowledgement"),
    }
    assert!(pause.join().unwrap().is_ok());
}
