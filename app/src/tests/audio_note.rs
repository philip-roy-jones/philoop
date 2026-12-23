use super::pages::{click, open, saved};
use super::*;
use philoop::note::Note;

fn helper() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let name = format!("philoop-output{}", std::env::consts::EXE_SUFFIX);
    above(&exe, &name).unwrap_or_else(|| {
        panic!(
            "Build the workspace first. Missing {name} above {}",
            exe.display()
        )
    })
}

fn above(exe: &std::path::Path, name: &str) -> Option<PathBuf> {
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

#[test]
fn the_helper_is_found_from_either_cargo_layout() {
    let target = tempfile::tempdir().unwrap();
    let release = target.path().join("release");
    let name = format!("philoop-output{}", std::env::consts::EXE_SUFFIX);
    let tests = [
        release.join("deps/philoop-0123"),
        release.join("build/philoop/0123/out/philoop-0123"),
    ];
    for test in &tests {
        std::fs::create_dir_all(test.parent().unwrap()).unwrap();
    }
    std::fs::write(release.join(&name), b"").unwrap();
    for test in &tests {
        assert_eq!(above(test, &name), Some(release.join(&name)));
    }
}

fn hum(path: &std::path::Path) {
    let mut wav = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 2,
            sample_rate: 48000,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )
    .unwrap();
    for i in 0..96000 {
        let x = (i as f32 * 220. * std::f32::consts::TAU / 48000.).sin() * 0.5;
        wav.write_sample(x).unwrap();
        wav.write_sample(x * 0.25).unwrap();
    }
    wav.finalize().unwrap();
}

fn take(d: &mut Desktop, control: &str, i: usize) -> usize {
    let length = |a: &Studio| a.agent.notes().get(i).map_or(0, |n| n.note.samples.len());
    let before = length(&d.app);
    click(d, control);
    assert!(d.app.ctx.memory(|m| m.focused()).is_none());
    d.wait(|a| {
        a.agent
            .notes()
            .get(i)
            .is_some_and(|n| n.bars().len() > before / 2400 + 2)
    });
    click(d, &format!("note-right-{i}"));
    d.wait(|a| a.agent.notes().get(i).is_some_and(|n| !n.recording()));
    let after = length(&d.app);
    assert!(after > before);
    after - before
}

fn text_at(d: &mut Desktop, s: &str) -> Pos2 {
    d.frame_output(vec![], false)
        .shapes
        .into_iter()
        .find_map(|shape| match shape.shape {
            Shape::Text(t) if t.galley.text() == s => Some(t.pos + t.galley.size() / 2.),
            _ => None,
        })
        .unwrap_or_else(|| panic!("Missing {s}"))
}

fn open_session() -> Desktop {
    let mut d = open();
    d.app.create_session(String::new(), None);
    d.frame(vec![]);
    d
}

#[test]
fn audio_notes_record_continue_play_and_survive_a_refused_send() {
    let mut d = open_session();
    let source = d.dir.path().join("hum.wav");
    hum(&source);
    let expected = Note::read(&source).unwrap();
    d.app.agent.input = assistant::Input::Rehearsal {
        helper: helper(),
        source: source.clone(),
    };
    let first = take(&mut d, "record-note", 0);
    let more = take(&mut d, "note-continue-0", 0);
    let second = take(&mut d, "record-note", 1);
    let notes: Vec<Note> = d.app.agent.notes().iter().map(|n| n.note.clone()).collect();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0].samples[..first], expected.samples[..first]);
    assert_eq!(notes[0].samples[first..], expected.samples[..more]);
    assert_eq!(notes[1].samples, expected.samples[..second]);
    eprintln!("Recorded {first} + {more} and {second} mono frames");
    click(&mut d, "note-left-1");
    assert!(d.app.playing_file());
    let heard = d.pull(4800);
    for (frame, s) in heard.iter().zip(&notes[1].samples) {
        assert_eq!(*frame, [*s as f32 / 32768.; 2]);
    }
    click(&mut d, "note-left-1");
    assert!(!d.app.playing());
    send_audio_only(&mut d, &[&notes[0], &notes[1]]);
    let folder = d.app.agent.notes()[0].file.parent().unwrap().to_owned();
    let kept = d.app.agent.notes()[1].file.clone();
    click(&mut d, "note-right-0");
    assert_eq!(d.app.agent.notes().len(), 1);
    assert!(!folder.exists() && kept.exists());
}

fn click_at(d: &mut Desktop, at: Pos2) {
    d.motion(at);
    d.button(at, true);
    d.button(at, false);
    d.frame(vec![]);
    d.check();
}

fn error(d: &mut Desktop) -> String {
    let start = Instant::now();
    loop {
        if let Dialog::Error(e) = std::mem::replace(&mut d.app.dialog, Dialog::None) {
            return e;
        }
        d.frame(vec![]);
        assert!(start.elapsed() < Duration::from_secs(30));
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn the_harness_install_dialog_follows_the_catalog() {
    let mut d = open();
    let mut show = |item: &Value| {
        d.app.agent.detected(authoring_bridge::Catalog {
            items: vec![serde_json::from_value(item.clone()).unwrap()],
            node: Some("node".into()),
            npm: Some("npm".into()),
            ..Default::default()
        });
        d.app.dialog = Dialog::Install("test".into());
        d.frame(vec![]);
        texts(&mut d).join("\n")
    };
    let mut item = json!({"id":"test","name":"Test CLI","model":"m","model_name":"M",
        "managed":false,"occupied":false,"package":"","install_url":"https://example.com/guide"});
    let link = show(&item);
    assert!(link.contains("Test CLI setup guide"), "{link}");
    assert!(!link.contains("Copy command") && !link.contains("Antigravity"));

    item["install_command"] = json!("install-test");
    item["login_command"] = json!("test sign-in");
    let manual = show(&item);
    assert!(manual.contains("install-test") && manual.contains("Copy command"));
    assert!(manual.contains("test sign-in") && manual.contains("Test CLI setup guide"));

    item["install_url"] = Value::Null;
    let offline = show(&item);
    assert!(offline.contains("install-test") && !offline.contains("setup guide"));
    item["package"] = json!("@test/cli");
    let npm = show(&item);
    assert!(npm.contains("@test/cli@latest") && !npm.contains("install-test"));
}

fn choose_missing_harness(d: &mut Desktop) {
    d.app.agent.choose(authoring_bridge::Provider {
        id: "codex".into(),
        name: "Codex".into(),
        model: "gpt-6.3-astra".into(),
        model_name: "GPT-6.3 Astra".into(),
        effort: String::new(),
        custom_model: false,
        models: vec![],
        custom_efforts: vec![],
        install_url: None,
        login_command: None,
        install_command: None,
        package: "@openai/codex".into(),
        entry: Some(d.dir.path().join("missing.js").display().to_string()),
        managed: false,
        occupied: false,
    });
}

fn send_audio_only(d: &mut Desktop, expected: &[&Note]) {
    let files: Vec<_> = d.app.agent.notes().iter().map(|n| n.file.clone()).collect();
    let ws = d.workspace();
    let before = philoop::snapshot(&ws, None).unwrap();
    choose_missing_harness(d);
    assert_eq!(d.app.agent.draft(), ("", 0));
    let at = text_at(d, "Send with full access");
    d.motion(at);
    d.button(at, true);
    d.button(at, false);
    assert!(d.app.agent.shown().unwrap().sending);
    assert!(error(d).contains("Choose the harness again"));
    assert!(!d.app.agent.busy());
    assert_eq!(d.app.agent.draft(), ("", 0));
    assert_eq!(d.app.agent.notes().len(), expected.len());
    for (i, note) in d.app.agent.notes().iter().enumerate() {
        assert_eq!(note.file, files[i]);
        assert!(!note.file.starts_with(ws.parent().unwrap()));
        assert_eq!(&note.note, expected[i]);
        assert_eq!(
            std::fs::read(&note.file).unwrap(),
            expected[i].wav().unwrap()
        );
    }
    assert_eq!(
        philoop::snapshot(&ws, None).unwrap()["digest"],
        before["digest"]
    );
    let root = ws.parent().unwrap();
    let path = root.join("request.json");
    click(d, "save-agent-request");
    saved(d);
    let request: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(request["request"], "");
    assert_eq!(
        request["audio_notes"].as_array().unwrap().len(),
        expected.len()
    );
    for (i, note) in expected.iter().enumerate() {
        let name = format!("request.note-{}.wav", i + 1);
        let bytes = std::fs::read(root.join(&name)).unwrap();
        assert_eq!(bytes, note.wav().unwrap());
        assert_eq!(
            request["audio_notes"][i],
            json!({"file":name,"sha256":philoop::hash(&root.join(&name)).unwrap(),
                "seconds":(note.samples.len() as u64 * 1000 / 48000) as f64 / 1000.})
        );
    }
    philoop::harness::verify_request(&ws, &request).unwrap();
    let song = philoop::snapshot(&ws, None).unwrap();
    assert!(song["files"]
        .as_object()
        .unwrap()
        .keys()
        .all(|f| !f.contains(".note-")));
}

fn focus_composer(d: &mut Desktop) {
    let label = if d.app.agent.shown().unwrap().provider.is_some() {
        "Send with full access"
    } else {
        "Send"
    };
    let send = text_at(d, label);
    click_at(d, send - vec2(0., 80.));
}

#[test]
fn enter_sends_only_from_the_focused_composer_and_shift_enter_starts_a_line() {
    let mut d = open_session();
    choose_missing_harness(&mut d);
    d.app.agent.write("Keep the kick");
    d.key(Key::Enter, Modifiers::NONE);
    assert!(!d.app.agent.busy());
    d.app.agent.write("");
    focus_composer(&mut d);
    d.frame(vec![Input::Text("Keep the kick".into())]);
    d.key(Key::Enter, Modifiers::SHIFT);
    assert_eq!(d.app.agent.draft(), ("Keep the kick\n", 0));
    assert!(!d.app.agent.busy());
    d.frame(vec![Input::Text("Soften the snare".into())]);
    d.key(Key::Enter, Modifiers::NONE);
    assert!(d.app.agent.shown().unwrap().sending);
    assert!(error(&mut d).contains("Choose the harness again"));
    assert_eq!(d.app.agent.draft(), ("Keep the kick\nSoften the snare", 0));
}

#[test]
fn enter_can_confirm_composed_text_without_sending() {
    let mut d = open_session();
    focus_composer(&mut d);
    d.frame(vec![
        Input::Ime(ImeEvent::Enabled),
        Input::Ime(ImeEvent::Preedit("音".into())),
    ]);
    d.key(Key::Enter, Modifiers::NONE);
    assert!(matches!(d.app.dialog, Dialog::None));
    d.frame(vec![Input::Ime(ImeEvent::Commit("音".into()))]);
    assert_eq!(d.app.agent.draft(), ("音", 0));
    d.key(Key::Enter, Modifiers::NONE);
    assert!(matches!(d.app.dialog, Dialog::Harness));
}

#[test]
fn send_runs_a_checked_message_at_once_and_a_refused_run_returns_it() {
    let mut d = open_session();
    let drums = d.app.agent.shown_mut().unwrap();
    drums.post(&json!({"harness":"Test","model":"Local",
        "stdin":json!({"request":"Tighten the kick"}).to_string(),"listening":{}}));
    drums.started();
    let first = drums.id;
    d.app.create_session("Chorus".into(), None);
    let second = d.app.agent.shown().unwrap().id;
    focus_composer(&mut d);
    d.frame(vec![Input::Text("Widen the chorus".into())]);
    assert_eq!(d.app.agent.draft(), ("Widen the chorus", 0));
    choose_missing_harness(&mut d);
    let send = text_at(&mut d, "Send with full access");
    d.motion(send);
    d.button(send, true);
    d.button(send, false);
    assert!(d.app.agent.shown().unwrap().sending);
    assert!(!d.app.agent.delete_session(second));
    assert!(error(&mut d).contains("Choose the harness again"));
    assert!(!d.app.agent.shown().unwrap().busy());
    assert!(d.app.agent.session_mut(first).unwrap().running());
    assert_eq!(d.app.agent.draft(), ("Widen the chorus", 0));
    let checked = || {
        let mut ev = Event::default();
        ev.session = Some(second);
        ev.reviewed = true;
        ev.review = Some(
            json!({"id":"gone","harness":"Codex","model":"GPT-6.3 Astra",
            "cwd":"","argv":[],"stdin":json!({"request":"Widen the chorus"}).to_string(),
            "listening":{"rate":48000,"spans":[[0,48000]],"seconds":15}}),
        );
        ev
    };
    d.app.agent.shown_mut().unwrap().sending = true;
    d.app.show_session(first);
    d.app.event(checked());
    d.app.show_session(second);
    assert_eq!(d.app.agent.draft(), ("", 2));
    assert!(error(&mut d).contains("Send the message again"));
    assert!(d.app.agent.session_mut(first).unwrap().running());
    assert_eq!(d.app.agent.draft(), ("Widen the chorus", 0));
    d.app.agent.shown_mut().unwrap().sending = true;
    d.app.stop_for_close();
    d.app.event(checked());
    assert!(!d.app.bridge.unsettled());
    d.frame(vec![]);
    assert_eq!(d.app.agent.draft(), ("Widen the chorus", 0));
    assert!(matches!(d.app.dialog, Dialog::None));
}

fn files(d: &mut Desktop, at: Option<Pos2>, paths: &[PathBuf], dropped: bool) -> FullOutput {
    d.files(at, paths, dropped)
}

fn shows(output: &FullOutput, s: &str) -> bool {
    output
        .shapes
        .iter()
        .any(|shape| matches!(&shape.shape, Shape::Text(t) if t.galley.text() == s))
}

#[test]
fn audio_files_attach_by_picker_or_drop_and_keep_their_order_on_send() {
    let mut d = open_session();
    let root = d.dir.path().to_owned();
    let groove = root.join("Groove.wav");
    let tail = root.join("Tail.wav");
    hum(&groove);
    let full = Note::read(&groove).unwrap();
    let mut short = full.clone();
    short.samples.truncate(4800);
    std::fs::write(&tail, short.wav().unwrap()).unwrap();
    let pane = d.app.editor.browser.rect.center();
    d.app.show_pane(crate::editor::Pane::PianoRoll);
    d.frame(vec![]);
    let roll = d.app.editor.bottom_rect.center();
    let names = |d: &Desktop| -> Vec<Option<String>> {
        d.app.agent.notes().iter().map(|n| n.name.clone()).collect()
    };
    d.app.probes.wav_path = Some(groove.clone());
    click(&mut d, "attach-note");
    assert_eq!(names(&d), [Some("Groove.wav".into())]);
    let hint = "Drop audio to attach it to your message";
    assert!(shows(
        &files(&mut d, Some(pane), std::slice::from_ref(&tail), false),
        hint
    ));
    assert!(!shows(
        &files(&mut d, Some(roll), std::slice::from_ref(&tail), false),
        hint
    ));
    files(&mut d, Some(roll), std::slice::from_ref(&tail), true);
    assert_eq!(d.app.agent.notes().len(), 1);
    saved(&mut d);
    files(&mut d, Some(pane), &[tail.clone(), groove.clone()], true);
    files(&mut d, None, std::slice::from_ref(&tail), true);
    assert_eq!(
        names(&d),
        ["Groove.wav", "Tail.wav", "Groove.wav", "Tail.wav"].map(|n| Some(n.into()))
    );
    let mp3 = root.join("Idea.mp3");
    std::fs::write(&mp3, b"ID3").unwrap();
    files(&mut d, Some(pane), std::slice::from_ref(&mp3), true);
    assert!(matches!(&d.app.dialog, Dialog::Error(e) if e.contains("Idea.mp3")));
    d.app.dialog = Dialog::None;
    assert_eq!(std::fs::read(&mp3).unwrap(), b"ID3");
    assert_eq!(d.app.agent.notes().len(), 4);
    send_audio_only(&mut d, &[&full, &short, &full, &short]);
}

#[test]
fn replies_show_their_markdown_formatted() {
    let mut d = open_session();
    let session = d.app.agent.shown_mut().unwrap();
    session.post(&json!({"harness":"Codex","model":"GPT-6.3 Astra",
        "stdin":json!({"request":"Round the bass"}).to_string(),"listening":{}}));
    session.started();
    session.finished(assistant::Finished {
        reply: Some("I set **Bass Synth** to `900 Hz`.\n\n- Softer attack".into()),
        success: Some(true),
        ..Default::default()
    });
    let texts = texts(&mut d);
    assert!(
        texts.iter().any(|t| t == "I set Bass Synth to 900 Hz."),
        "{texts:?}"
    );
    assert!(texts.iter().any(|t| t == "Softer attack"), "{texts:?}");
    assert!(texts.iter().all(|t| !t.contains("**") && !t.contains('`')));

    let shapes = d.frame_output(vec![], false).shapes;
    let in_bubble = |text: &str| {
        shapes.iter().any(|label| {
            let Shape::Text(t) = &label.shape else {
                return false;
            };
            if t.galley.text() != text {
                return false;
            }
            let center = t.visual_bounding_rect().center();
            shapes.iter().any(|background| {
                matches!(&background.shape, Shape::Rect(r)
                    if r.corner_radius != CornerRadius::ZERO && r.rect.contains(center))
            })
        })
    };
    assert!(in_bubble("Round the bass"));
    assert!(!in_bubble("I set Bass Synth to 900 Hz."));
}

#[test]
fn replies_stream_in_while_the_harness_works() {
    let mut d = open_session();
    let session = d.app.agent.shown_mut().unwrap();
    session.post(&json!({"harness":"Gemini","model":"Gemini 3.8 Flash",
        "stdin":json!({"request":"Widen the chorus"}).to_string(),"listening":{}}));
    session.started();
    let step = Some("Listening to the song".into());
    session.streamed(Some("I'll hear the **chorus** first.".into()), None, step);
    let partial = texts(&mut d);
    assert!(
        partial.contains(&"I'll hear the chorus first.".into()),
        "{partial:?}"
    );
    assert!(partial.contains(&"Listening to the song…".into()));
    d.app.agent.shown_mut().unwrap().streamed(
        Some("I'll hear the chorus first.\n\nIt".into()),
        None,
        None,
    );
    assert!(texts(&mut d).contains(&"It".into()));
    d.app
        .agent
        .shown_mut()
        .unwrap()
        .finished(assistant::Finished {
            reply: Some("I'll hear the chorus first.\n\nIt is wider.".into()),
            success: Some(true),
            ..Default::default()
        });
    let done = texts(&mut d);
    assert!(done.contains(&"It is wider.".into()), "{done:?}");
    assert!(!done.iter().any(|t| t.contains("Listening") || t == "It"));
}

#[test]
fn concurrent_sessions_keep_replies_and_stop_with_their_own_requests() {
    let mut d = open_session();
    let start = |d: &mut Desktop, text: &str| {
        let session = d.app.agent.shown_mut().unwrap();
        session.post(&json!({"harness":"Test","model":"Local",
            "stdin":json!({"request":text}).to_string(),"listening":{}}));
        session.started();
        session.id
    };
    let update = |id, text: &str, success: Option<bool>| {
        let mut ev = Event::default();
        ev.session = Some(id);
        ev.reply = Some(text.into());
        ev.finished = success.is_some();
        ev.success = success;
        ev
    };
    let drums = start(&mut d, "Tighten the kick");
    d.app.agent.write("Keep the snare dry");
    let path = d.dir.path().join("Idea.wav");
    hum(&path);
    d.app.attach(vec![path]);
    let file = d.app.agent.notes()[0].file.clone();
    d.app.create_session("Bass".into(), None);
    let bass = start(&mut d, "Round the bass");
    assert!(d.app.agent.notes().is_empty());
    assert!(!d.app.agent.delete_session(drums));
    assert!(!d.app.agent.delete_session(bass));
    d.app.event(update(drums, "Checking the kick.", None));
    d.app.event(update(bass, "Checking the bass.", None));
    let visible = texts(&mut d);
    assert!(visible.contains(&"Checking the bass.".into()));
    assert!(!visible.contains(&"Checking the kick.".into()));

    let stop = text_at(&mut d, "Stop harness");
    click_at(&mut d, stop);
    d.wait(|a| !a.bridge.unsettled());
    d.app.event(update(bass, "Checking the bass.", Some(false)));
    assert!(texts(&mut d).contains(&"Stopped before finishing.".into()));
    assert!(!d.app.agent.shown().unwrap().busy());
    assert!(d.app.switch_blocked() && d.app.close_pending());
    d.app.save_song(None);
    d.app.save_requested();
    assert!(error(&mut d).contains("agent"));
    let workspace = d.workspace();
    d.app.new_song();
    assert!(error(&mut d).contains("agent"));
    assert_eq!(d.workspace(), workspace);
    click(&mut d, &format!("browser-session-{drums}"));
    assert!(texts(&mut d).contains(&"Checking the kick.".into()));
    assert_eq!(d.app.agent.draft(), ("Keep the snare dry", 2));
    assert_eq!(d.app.agent.notes()[0].file, file);
    click(&mut d, &format!("browser-session-{bass}"));
    d.app
        .event(update(drums, "The kick is tighter.", Some(true)));
    assert!(d.app.agent.session_mut(drums).unwrap().unread);
    assert!(!texts(&mut d).contains(&"The kick is tighter.".into()));
    click(&mut d, &format!("browser-session-{drums}"));
    assert!(texts(&mut d).contains(&"The kick is tighter.".into()));
    assert!(!d.app.agent.shown().unwrap().unread);
    assert!(!d.app.agent.busy() && !d.app.close_pending());
}
