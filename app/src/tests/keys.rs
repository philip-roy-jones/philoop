use super::*;
use std::sync::mpsc::{channel, Receiver, Sender};

fn intercept(d: &mut Desktop) -> (Sender<session::Update>, Receiver<session::Update>) {
    let (tx, rx) = channel();
    let own = std::mem::replace(&mut d.app.control.as_mut().unwrap().events, rx);
    (tx, own)
}
fn resume(d: &mut Desktop, own: Receiver<session::Update>) {
    d.app.control.as_mut().unwrap().events = own;
}
fn report(d: &mut Desktop, stand_in: &Sender<session::Update>, missed: u64) {
    let control = d.app.control.as_ref().unwrap();
    stand_in
        .send(session::Update {
            generation: control.generation,
            serial: control.received,
            playback_epoch: Some(control.epoch()),
            status: json!({"playing":true,"realtime":true,"pending":0,"missed":missed}),
            ..Default::default()
        })
        .unwrap();
    d.app.receive();
}

#[test]
fn each_playback_counts_only_its_own_dropouts() {
    let mut d = Desktop::open("0", Output::Manual);
    d.space();
    d.wait(|a| a.playing());
    d.pull(128);
    let (stand_in, own) = intercept(&mut d);
    report(&mut d, &stand_in, 0);
    assert_eq!(d.app.status, "Playing");
    report(&mut d, &stand_in, 1);
    assert_eq!(d.app.status, "Playing · 1 dropout");
    d.space();
    assert!(!d.app.playing());
    resume(&mut d, own);
    let (stand_in, own) = intercept(&mut d);
    d.space();
    d.wait(|a| a.playing());
    report(&mut d, &stand_in, 1);
    assert_eq!(d.app.status, "Playing");
    report(&mut d, &stand_in, 2);
    assert_eq!(d.app.status, "Playing · 1 dropout");
    d.space();
    assert!(!d.app.playing());
    d.space();
    d.wait(|a| a.playing());
    report(&mut d, &stand_in, 2);
    assert_eq!(d.app.status, "Playing");
    d.space();
    resume(&mut d, own);
}

#[test]
fn lost_output_pauses_at_the_cursor_and_play_continues_the_same_song() {
    let mut d = Desktop::open("basic", Output::Manual);
    let audio = d.prefix(256);
    d.space();
    compare(&d.pull(128), &audio[..128]);
    d.wait(|a| a.position == 128);
    let (stand_in, own) = intercept(&mut d);
    let control = d.app.control.as_ref().unwrap();
    stand_in
        .send(session::Update {
            generation: control.generation,
            serial: control.received,
            playback_epoch: Some(control.epoch()),
            status: json!({"failed":true,"playing":false,"starting":false,"pending":0}),
            ..Default::default()
        })
        .unwrap();
    d.app.receive();
    assert_eq!(d.app.position, 128);
    assert!(d.app.playing());
    resume(&mut d, own);
    d.app.control.as_ref().unwrap().lose_output_for_test();
    d.wait(|a| !a.playing());
    assert_eq!(d.app.position, 128);
    d.space();
    compare(&d.pull(128), &audio[128..]);
    d.space();
    assert_eq!(d.app.position, 0);
}

#[test]
fn play_while_the_device_is_missing_can_be_retried_without_reloading() {
    let mut d = Desktop::open("basic", Output::Manual);
    let audio = d.prefix(256);
    d.space();
    compare(&d.pull(128), &audio[..128]);
    d.wait(|a| a.position == 128);
    let control = d.app.control.as_ref().unwrap();
    let generation = control.generation;
    control.output_available_for_test(false);
    control.lose_output_for_test();
    d.wait(|a| !a.playing());
    d.space();
    d.wait(|a| !a.playing() && a.status.contains("press Play to retry"));
    d.check();
    assert_eq!(d.app.position, 128);
    let control = d.app.control.as_ref().unwrap();
    assert_eq!(control.generation, generation);
    control.output_available_for_test(true);
    d.space();
    compare(&d.pull(128), &audio[128..]);
}

#[test]
fn idle_output_reconnects_without_cancelling_a_mixer_gesture() {
    let mut d = Desktop::open("basic", Output::Manual);
    d.grab();
    d.ride("backing", 0.5);
    let control = d.app.control.as_ref().unwrap();
    let generation = control.generation;
    let epoch = control.epoch();
    control.lose_output_for_test();
    d.wait(|a| {
        a.control
            .as_ref()
            .unwrap()
            .inspect(move |s| s.stop_handle().epoch() != epoch && s.pull(1).is_ok())
    });
    d.app.receive();
    d.check();
    assert_eq!(d.app.control.as_ref().unwrap().generation, generation);
    assert!(!d.app.playing() && !d.app.reloading);
    assert_eq!(d.app.gesture.as_ref().unwrap().held().1, 0.5);
    d.let_go("backing", 0.5);
    d.saved();
    assert_eq!(d.app.song.as_ref().unwrap().tracks[0].gain, 0.5);
}

#[test]
fn a_delayed_edit_confirmation_keeps_the_next_space_press_a_stop() {
    let mut d = Desktop::open("0", Output::Manual);
    let (stand_in, own) = intercept(&mut d);
    let token = pages::token(&d);
    assert!(d
        .app
        .edit(json!({"op":"notes","clip":"keys.1","remove":["hit"]})));
    d.app.show_release();
    let confirmation = loop {
        let update = own.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(update.error.is_none(), "{:?}", update.error);
        if update.status["token"] != token {
            break update;
        }
    };
    assert!(confirmation.external);
    assert_eq!(confirmation.playback_epoch, None);
    d.app.set_range(Some([30_000, 34_096]));
    d.space();
    assert_eq!(d.pull(128)[0][1], 49. / 1024.);
    let control = d.app.control.as_ref().unwrap();
    let epoch = control.epoch();
    assert!(confirmation.serial < control.play_serial);
    stand_in.send(confirmation).unwrap();
    d.app.receive();
    assert!(d.app.playing());
    assert_eq!(d.app.control.as_ref().unwrap().epoch(), epoch);
    resume(&mut d, own);
    d.saved();
    d.space();
    assert!(!d.app.playing());
    assert_eq!(d.pull(128), [[0.; 2]; 128]);
}

#[test]
fn a_delayed_plugin_error_does_not_stop_a_later_play_request() {
    let mut d = Desktop::open("basic", Output::Manual);
    let (stand_in, own) = intercept(&mut d);
    let control = d.app.control.as_ref().unwrap();
    let failure = session::Update {
        generation: control.generation,
        serial: control.sent,
        playback_error: Some((control.epoch(), "Plugin failed".into())),
        status: json!({"playing":false,"pending":0}),
        ..Default::default()
    };
    d.space();
    stand_in.send(failure).unwrap();
    d.app.receive();
    assert!(d.app.dialog == Dialog::Error("Plugin failed".into()));
    d.app.dialog = Dialog::None;
    assert!(d.app.playing());
    resume(&mut d, own);
    assert!(d.pull(128)[0][0] > 0.);
}

#[test]
fn delayed_output_loss_cannot_pause_a_later_play_request() {
    let mut d = Desktop::open("basic", Output::Manual);
    let (stand_in, own) = intercept(&mut d);
    let control = d.app.control.as_ref().unwrap();
    let loss = session::Update {
        generation: control.generation,
        serial: control.sent,
        output_lost: Some(control.epoch()),
        status: json!({"playing":false,"pending":0}),
        ..Default::default()
    };
    d.space();
    stand_in.send(loss).unwrap();
    d.app.receive();
    d.check();
    assert!(d.app.playing());
    resume(&mut d, own);
    assert!(d.pull(128)[0][0] > 0.);
}
