use super::*;

#[test]
fn dropping_on_a_new_audio_card_keeps_it_selected_and_erasing_only_removes_placements() {
    let mut d = super::super::untitled::launch();
    let file = d.dir.path().join("Vox.wav");
    wav(&file, 48000, 0.2);
    click(&mut d, "picker-Audio");
    let old = token(&d);
    click(&mut d, "picker-empty");
    settle(&mut d, &old);
    let id = data(&d).view.tracks[0].id.clone();
    let old = token(&d);
    d.files(Some(at(&d, &format!("picker-empty-{id}"))), &[file], true);
    settle(&mut d, &old);
    assert!(data(&d).view.audio.is_empty());
    assert_eq!(data(&d).playlist.audio_sources[&id].take, "Vox");
    for (row, tick) in [(1, 100.), (3, TICKS + 100.)] {
        let old = token(&d);
        d.tap(spot(&d, row, tick));
        settle(&mut d, &old);
    }
    let clips = data(&d).view.audio.clone();
    assert_eq!(clips.len(), 2);
    assert!(clips.iter().all(|a| a.track == id && a.take == "Vox"));
    let body = at(&d, &format!("audio-{}", clips[0].id));
    double(&mut d, body);
    d.pause();
    let win = Win::AudioClip(id.clone());
    assert_eq!(d.app.editor.windows.focused(), Some(&win));
    d.app.close_window(win);
    front(&mut d);
    for clip in clips {
        let old = token(&d);
        d.right_click(at(&d, &format!("audio-{}", clip.id)));
        settle(&mut d, &old);
    }
    assert!(data(&d).view.audio.is_empty());
    assert_eq!(data(&d).playlist.audio_sources[&id].take, "Vox");
    assert!(at(&d, &format!("picker-source-{id}")).is_finite());
}

fn blank_audio() -> (Desktop, String) {
    let mut d = super::super::untitled::launch();
    let file = d.dir.path().join("Kick.wav");
    wav(&file, 4800, 0.5);
    d.app.probes.wav_path = Some(file);
    click(&mut d, "picker-Audio");
    let old = token(&d);
    click(&mut d, "picker-empty");
    settle(&mut d, &old);
    let id = data(&d).view.tracks[0].id.clone();
    let win = Win::AudioClip(id.clone());
    assert!(!d.app.editor.windows.is_visible(&win));
    assert!(data(&d).playlist.audio_sources.is_empty());
    assert!(data(&d).view.audio.is_empty());
    let old = token(&d);
    pages::double_click(&mut d, &format!("picker-empty-{id}"));
    d.pause();
    assert_eq!(d.app.editor.windows.focused(), Some(&win));
    assert!(d.app.probes.wav_path.is_some());
    assert_eq!(token(&d), old);
    (d, id)
}

#[test]
fn audio_load_controls_and_undo_work_before_placement() {
    let (mut d, id) = blank_audio();
    let old = token(&d);
    click(&mut d, &format!("audio-load-{id}"));
    settle(&mut d, &old);
    assert_eq!(data(&d).playlist.audio_sources[&id].take, "Kick");
    assert!(data(&d).view.audio.is_empty());
    assert!(!data(&d).view.audio_waves[&id].is_empty());
    let old = token(&d);
    let pan = at(&d, &format!("audio-pan-{id}"));
    d.sweep(pan, pan - vec2(0., 30.), Modifiers::NONE);
    settle(&mut d, &old);
    assert!(data(&d).playlist.audio_sources[&id].pan > 0.);
    let old = token(&d);
    click(&mut d, &format!("audio-reverse-{id}"));
    settle(&mut d, &old);
    let prior = data(&d).playlist.audio_sources[&id].clone();
    assert!(prior.reverse);
    let old = token(&d);
    click(&mut d, &format!("audio-reset-{id}"));
    settle(&mut d, &old);
    let reset = &data(&d).playlist.audio_sources[&id];
    assert_eq!(reset.pan, 0.);
    assert!(!reset.reverse);
    undo(&mut d);
    assert_eq!(data(&d).playlist.audio_sources[&id], prior);
    assert!(data(&d).view.audio.is_empty());
    d.app.close_window(Win::AudioClip(id.clone()));
    d.pause();
    pages::double_click(&mut d, &format!("picker-source-{id}"));
    assert_eq!(d.app.editor.windows.focused(), Some(&Win::AudioClip(id)));
}

#[test]
fn pasting_cut_audio_follows_source_changes_and_preserves_each_trim_and_lane() {
    let mut d = super::super::untitled::launch();
    let file = d.dir.path().join("Vox.wav");
    wav(&file, 48000, 0.2);
    let old = token(&d);
    d.app.edit(json!({"op":"import","path":file,"row":2}));
    settle(&mut d, &old);
    let track = data(&d).view.audio[0].track.clone();
    let old = token(&d);
    d.app
        .edit(json!({"op":"place_audio","track":track,"start":0,"row":3,"id":"short"}));
    settle(&mut d, &old);
    let old = token(&d);
    d.app.edit(json!({"op":"arrange","edits":[
        {"path":["clips","short","span"],"value":[0,24000]},
        {"path":["clips","short","offset"],"value":4000}
    ]}));
    settle(&mut d, &old);
    front(&mut d);
    d.key(Key::A, Modifiers::COMMAND);
    let old = token(&d);
    d.key(Key::X, Modifiers::COMMAND);
    settle(&mut d, &old);
    assert!(data(&d).view.audio.is_empty());
    assert_eq!(d.app.editor.clipboard.audio_clips.len(), 2);
    let next = d.dir.path().join("Lead.wav");
    wav(&next, 72000, 0.4);
    let old = token(&d);
    d.app
        .edit(json!({"op":"import","track":track,"source":true,"path":next}));
    settle(&mut d, &old);
    let old = token(&d);
    d.app
        .edit(json!({"op":"audio_source","track":track,"speed":2.0,"reverse":true,"pan":0.25}));
    settle(&mut d, &old);
    d.tap(ruler(&d, 2. * TICKS));
    assert!(data(&d).score["takes"]["Lead"].is_string());
    let old = token(&d);
    d.key(Key::V, Modifiers::COMMAND);
    settle(&mut d, &old);
    let song = data(&d);
    assert_eq!(song.view.audio.len(), 2);
    for (row, frames, offset) in [(2, 36000, 71999), (3, 12000, 27999)] {
        let clip = song
            .view
            .audio
            .iter()
            .find(|a| song.score["clips"][&a.id]["row"] == row)
            .unwrap();
        assert_eq!(clip.track, track);
        assert_eq!(clip.take, "Lead");
        assert_eq!(clip.pan, 0.25);
        assert_eq!(clip.speed, -2.);
        assert!(clip.start > 0);
        assert_eq!((clip.end - clip.start, clip.offset), (frames, offset));
    }
    undo(&mut d);
    assert!(data(&d).view.audio.is_empty());
}

#[test]
fn replacing_an_audio_source_in_the_editor_changes_both_placements_in_one_edit() {
    let (mut d, id) = blank_audio();
    let old = token(&d);
    let file = d.app.probes.wav_path.take().unwrap();
    d.files(Some(at(&d, &format!("audio-editor-{id}"))), &[file], true);
    settle(&mut d, &old);
    for start in [0, BAR] {
        let old = token(&d);
        d.app
            .edit(json!({"op":"place_audio","track":id,"start":start,"row":1}));
        settle(&mut d, &old);
    }
    let old = token(&d);
    let file = d.dir.path().join("Clap.wav");
    wav(&file, 9600, 0.3);
    d.app.probes.wav_path = Some(file);
    click(&mut d, &format!("audio-load-{id}"));
    settle(&mut d, &old);
    let check = |d: &Desktop, take: &str, frames: u64| {
        let clips = &data(d).view.audio;
        assert_eq!(clips.len(), 2);
        for (clip, start) in clips.iter().zip([0, BAR]) {
            assert_eq!(clip.take, take);
            assert_eq!([clip.start, clip.end], [start, start + frames]);
        }
    };
    check(&d, "Clap", 9600);
    undo(&mut d);
    check(&d, "Kick", 4800);
}
