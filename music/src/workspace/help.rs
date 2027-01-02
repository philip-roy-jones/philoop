use serde_json::{json, Value};

fn signatures(rows: &[(&str, &str, &str)]) -> Value {
    let mut out = json!({});
    for (commands, path, fields) in rows {
        let (optional, required): (Vec<_>, Vec<_>) =
            fields.split_whitespace().partition(|s| s.ends_with('?'));
        let optional: Vec<_> = optional.iter().map(|s| s.trim_end_matches('?')).collect();
        for op in commands.split_whitespace() {
            out[op] = json!({"path":path,"required":required,"optional":optional});
        }
    }
    out
}

pub(super) fn commands() -> Value {
    let cold = signatures(&[
        (
            "create",
            "new workspace",
            "rate? project? score? files? playable? shared?",
        ),
        ("inspect", "workspace", "expected? actor?"),
        ("token", "workspace", ""),
        ("changes", "workspace", "since"),
        ("recover", "workspace", "expected name out"),
        (
            "edit",
            "workspace",
            "expected actor edits gesture? files? playable? checked?",
        ),
        (
            "undo redo",
            "workspace",
            "expected actor checked? global? playable?",
        ),
        ("preview_revert", "workspace", "expected target"),
        ("revert", "workspace", "expected actor target checked"),
        ("listen", "workspace", "expected start stop"),
        (
            "export",
            "workspace",
            "expected out region? start? stop? tail?",
        ),
        (
            "preview",
            "workspace",
            "expected region? start? stop? edits? targets? store? base? fresh? retain?",
        ),
        (
            "render",
            "workspace",
            "expected out? region? start? stop? tail? edits? store? base? fresh? targets? retain?",
        ),
        ("play_graph", "workspace", "expected targets? edits?"),
        (
            "prepare_mix",
            "workspace",
            "expected out region? start? stop? edits?",
        ),
        ("mix_route", "workspace", "expected bank visits"),
        ("mix_sync", "workspace", "expected bank"),
        ("mix_graph", "unused", "controls"),
        ("arrange", "unused", "project score"),
        ("apply_edits", "unused", "score edits"),
        ("beat_frame", "unused", "score rate beat"),
        ("span", "unused", "score rate frames interval"),
        ("route", "unused", "score rate frames visits"),
        ("retime", "unused", "score rate frames interval new_span"),
        ("calibrate", "unused", "reference recorded windows max_lag"),
        ("passes", "unused", "report take region alignment?"),
        ("punch", "unused", "report take region visit? alignment?"),
        ("import_notes", "unused", "events instrument prefix?"),
        ("read_midi", "SMF", "rate"),
        ("import_midi", "SMF", "rate instrument track? prefix?"),
        ("export_midi", "new SMF", "rate events"),
        ("note_events", "unused", "score rate frames instrument"),
        ("capture", "trusted Philoop audio executable", "plan"),
        (
            "performance_project monitor_project backing_slices",
            "unused",
            "report source? backing?",
        ),
        ("compare_phrases", "unused", "clips target? match?"),
        ("analyze", "unused", "audio rate"),
        ("analyze_wav", "WAV", ""),
        ("compare_wav", "left WAV", "right"),
    ]);
    let session = signatures(&[
        ("open", "workspace", "actor expected"),
        (
            "status snapshot poll capture timing levels stop prepare_audition",
            "open session",
            "",
        ),
        ("object", "open session", "kind id"),
        ("prepare", "open session", "output?"),
        (
            "play seek",
            "open session",
            "epoch jump? visits? repeat? visit? frame?",
        ),
        ("repeat", "open session", "epoch repeat"),
        ("pull", "open session", "frames"),
        ("audition_wav", "open session", "epoch path"),
        ("audition_note", "open session", "epoch track note"),
        ("commit audition", "open session", "version gesture edits"),
        ("cancel", "open session", "version"),
        ("undo redo", "open session", "version gesture? target?"),
        ("operation_id", "open session", "gesture"),
        ("receipt", "open session", "id? gesture?"),
    ]);
    let follow = signatures(&[
        (
            "open",
            "workspace",
            "expected range quantum? fade? bounded?",
        ),
        ("play", "open follower", "repeat?"),
        ("stop retry events status", "open follower", ""),
        ("seek", "open follower", "frame"),
        ("pull try_pull", "open follower", "frames"),
    ]);
    json!({"cold":cold,"session":session,"follow":follow,
        "usage":[
            "With score.playlist, any numbered Playlist lane can hold MIDI, audio and automation clips. An optional row from 1 to 500 places a clip independently of the source list. playlist.rows maps a lane number to its optional name, color, mute and solo. Clips on a muted lane are silent. During a solo only the soloed lanes play, even muted ones. playlist.order lists instrument and audio IDs once each, plus direct automation IDs such as drums/gain or backing/pan for Master and independent curve IDs such as /1. playlist.picker numbers cards in the picker, highest on top. A card is midi:<pattern>, audio:<track>, automation:<row> or clip:<audio clip> for a recording its track does not hold. An edit that adds a clip numbers its card above the others. Cards without a number stay in their first order underneath. playlist.curves stores independent automation by numeric string ID. Its lanes hold normalized values from 0 to 1, with optional targets keyed by owner/parameter. Direct lanes in playlist.automation use parameter units. A lane holds non-overlapping clips with tick, length and source points in clip ticks, or one curve in song ticks. Playback skips muted and empty clips and holds values across gaps. Empty or unlinked rows stay editable and have no effect on playback. Without an order, read source tracks in expanded group order and skip buses. Unlisted curves follow their source, with bus and Master curves at the end. Every score track except backing (Master) has a kind (instrument, audio or bus), a name and a position among siblings in its display group. The Routing graph shows MIDI patterns as midi/<pattern>, audio sources, bus nodes and Master. Mixer inserts are bus nodes identified by track ID. Names may repeat. To connect to an existing node, use its ID. A new_insert name creates a fresh bus and connects it in one edit. MIDI patterns own their outputs and pre_outputs, shared by linked placements. New MIDI clips in the Playlist start unassigned. Select any rack instrument in the piano roll sidebar to edit its notes. Instruments with no notes in this clip appear dimmed. The first note assigns the primary instrument for all linked placements. A MIDI clip can use several shared rack instruments, each with its own notes. All parts follow the pattern's output cables. Without explicit pattern outputs, the instruments keep their existing connections. An unmuted placement switches routing for the instruments with notes at its start. Overlapping placements on one instrument must agree on routing. Press F7 to open the MIDI clip editor and F6 to focus the Instrument rack in the piano roll. Save MIDI graph coordinates in the pattern's graph_position and all other nodes in playlist.graph_positions as [x,y]. An instrument track holds one instrument, its Sampler in playlist.samplers or its PACT instrument in instruments under the track's ID. MIDI patterns in playlist.patterns stay in the picker independently of clips in playlist.placements. Only placements play and extend the song, at 960 ticks per beat. Removing the last placement keeps the notes, color, name, cables and optional primary instrument in pattern.track. Edit an unplaced pattern using midi/<pattern>. Placing it transfers the primary to the placement. Remove every placement before deleting the pattern. Before assignment the placement requires a row and omits track. The clip is silent and its default output is Master. Pattern events play the placement's primary instrument. The parts field maps additional instrument track IDs to note maps. Note IDs may repeat between instruments. Every rack instrument is available to every clip. Linked copies share notes and routing. An extra part cannot use the primary instrument of any linked placement. Audio clips are score clips on audio tracks. Bus tracks hold no clips. Each track except Master can connect to any number of buses and Master (backing). Its outputs map holds linear gains by destination and pre_outputs lists the pre-fader cables. The default is one unity connection to Master. An empty map disconnects the track. Each input sums its connections. Loops are refused. Mute silences all connections. Solo keeps each soloed track's path and what feeds it. Edit the source notes, never generated @pattern/ rows.",
            "Optional score.meter [beats, unit] groups quarter-note beats into bars for display, the end of the song and new clips. It defaults to [4,4]. It never moves events, but like FL Studio a new meter moves the end to one of its bar lines. PACT plugins hear it as their time signature.",
            "philoop_music::project(path, request) takes one JSON object with op. Use . for unused paths. New outputs must be absent.",
            "Session and Playback expose the stateful session and follow commands in Rust.",
            "Create takes no frames. A song ends on the bar line after its last note, MIDI clip or audio clip, and never before the end of a base project that makes sound. Render requires out for native WAV or store for Batch.",
            "Expected is a workspace token.",
            "Use the captured epoch for transport and the current version for edits. Like a DAW, play and seek start at once: effects start fresh and instruments strike the notes that sound there. A play or seek with jump moves a playing mix, as at the loop point. Frames are zero-based. Stops are exclusive.",
            "For session recovery open as the original actor. Before commit use operation_id with gesture. After a lost reply query receipt by that id or by gesture. Null means no durable receipt yet. Poll and inspect before retrying.",
            "Cold edits sharing actor and gesture consecutively form one global Undo step. Session commit gestures must be unique per actor."
        ],
        "limits":{"preview_frames":1000000,"pull_frames":1000000,"visits":65536,"changes_page":100,"session_pending":128,"follow_events":256}
    })
}
