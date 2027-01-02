use anyhow::Result;
use philoop_engine::{
    pact::{HostInfo, PactEffect},
    session::{Edit, Effect, Hit, Output, Patch, Session, Source},
};

fn bus(id: u64, parent: Option<u64>) -> Edit {
    Edit::Bus {
        id,
        parent,
        level: [1.; 2],
    }
}

fn hit(bus: u64, len: u64) -> Edit {
    Edit::Put(Hit {
        id: bus,
        bus,
        start: 0,
        stop: len,
        offset: 0,
        fade_in: 0,
        fade_out: 0,
        release: 0,
        level: [1.; 2],
        source: Source::Media(1),
    })
}

fn delayed(id: u64, bypass: bool) -> Result<Edit> {
    let bundle = serde_json::from_slice(include_bytes!("../../tests/fixtures/pact/delay.pact"))?;
    let fx = PactEffect::open(&bundle, 48000, None, None, HostInfo::default(), bypass)?;
    assert_eq!(fx.latency_samples(), if bypass { 0 } else { 137 });
    Ok(Edit::Insert {
        id,
        effect: Box::new(fx),
    })
}

fn signal(n: usize) -> Vec<[f32; 2]> {
    (0..n)
        .map(|i| [(i + 1) as f32 / 1024., -((i + 1) as f32) / 2048.])
        .collect()
}

#[test]
fn tempo_follows_audible_position_through_plugin_lookahead() -> Result<()> {
    let mut s = Session::new(48000, 128, Output::Manual)?;
    let input = signal(1024);
    s.pcm(1, input.clone())?;
    let graph = || Ok::<_, anyhow::Error>(vec![bus(1, None), delayed(1, false)?, hit(1, 1024)]);
    s.submit(0, 1, graph()?)?;
    s.play(0, vec![[0, 1024]], false)?;
    assert_eq!(s.pull(100)?, input[..100]);
    let tempo = philoop_engine::session::Tempo {
        visits: std::sync::Arc::from([[0, 1024]]),
        wrap: None,
        frame: &|f| Ok(f * 2),
    };
    s.revise(1, 2, graph()?, true, Some(tempo))?;
    assert_eq!(s.pull(100)?, input[200..300]);
    assert_eq!((s.status().clock, s.status().position), (200, 300));
    Ok(())
}

#[test]
fn dry_wet_and_parallel_paths_are_aligned_from_the_first_through_last_sample() -> Result<()> {
    for (block, mix) in [(1, 0.), (37, 0.5), (128, 1.), (512, 0.25)] {
        let mut s = Session::new(48000, block, Output::Manual)?;
        let input = signal(411);
        s.pcm(1, input.clone())?;
        s.submit(
            0,
            1,
            vec![
                bus(1, None),
                delayed(1, false)?,
                Edit::Mix {
                    id: 1,
                    mix,
                    ramp: 0,
                },
                hit(1, 411),
                bus(2, None),
                delayed(2, true)?,
                hit(2, 411),
            ],
        )?;
        s.play(0, vec![[0, 411]], false)?;
        let expected = input.iter().map(|x| x.map(|v| v * 2.)).collect::<Vec<_>>();
        assert_eq!(s.pull(1)?, expected[..1]);
        assert_eq!(s.status().position, 1);
        assert_eq!(s.pull(410)?, expected[1..]);
        assert!(!s.status().playing);
        assert_eq!(s.status().clock, 411);
        assert_eq!(s.pull(1)?, [[0.; 2]]);
        s.play(0, vec![[10, 20]], false)?;
        assert_eq!(s.pull(10)?, expected[10..20]);
    }
    Ok(())
}

#[test]
fn switching_a_fully_wet_insert_to_dry_preserves_the_delayed_input() -> Result<()> {
    let input = signal(2048);
    for block in [37, 128] {
        let mut s = Session::new(48000, block, Output::Manual)?;
        s.pcm(1, input.clone())?;
        s.submit(0, 1, vec![bus(1, None), delayed(1, false)?, hit(1, 2048)])?;
        s.play(0, vec![[0, 2048]], false)?;
        assert_eq!(s.pull(301)?, input[..301]);
        for (rev, mix) in [(1, 0.), (2, 1.), (3, 0.5)] {
            s.submit(
                rev,
                rev + 1,
                vec![Edit::Mix {
                    id: 1,
                    mix,
                    ramp: 0,
                }],
            )?;
            let start = 301 * rev as usize;
            assert_eq!(s.pull(301)?, input[start..start + 301]);
        }
    }
    Ok(())
}

struct Gate;
impl Effect for Gate {
    fn tick(&mut self, pos: u64, x: [f32; 2]) -> [f32; 2] {
        if (53..327).contains(&pos) {
            x
        } else {
            [0.; 2]
        }
    }
    fn reset(&mut self) {}
}

#[test]
fn automated_mix_follows_the_output_of_a_delayed_chain_across_loop_turns() -> Result<()> {
    struct Invert([f32; 2]);
    impl Effect for Invert {
        fn latency_samples(&self) -> u32 {
            1
        }
        fn tick(&mut self, _: u64, x: [f32; 2]) -> [f32; 2] {
            std::mem::replace(&mut self.0, x.map(|v| -v))
        }
        fn reset(&mut self) {
            self.0 = [0.; 2];
        }
    }
    let mut s = Session::new(48000, 64, Output::Manual)?;
    let input = signal(512);
    s.pcm(1, input.clone())?;
    let mix = Patch::new(
        serde_json::json!({
            "nodes":{"wet":{"op":"control","value":0.0,"curve":{
                "mode":"step","points":[[0,0.0],[34,1.0],[43,0.0]]
            }}},
            "outputs":["wet"]
        }),
        48000,
        512,
    )?;
    s.submit(
        0,
        1,
        vec![
            bus(1, None),
            Edit::Insert {
                id: 1,
                effect: Box::new(Invert([0.; 2])),
            },
            Edit::MixAutomation {
                id: 1,
                patch: Some(Box::new(mix)),
            },
            bus(2, Some(1)),
            delayed(2, false)?,
            hit(2, 512),
        ],
    )?;
    let mut expected = input[31..48].to_vec();
    for x in &mut expected[3..12] {
        *x = x.map(|v| -v);
    }
    s.play(0, vec![[31, 48]], true)?;
    assert_eq!(s.pull(170)?, expected.repeat(10));
    Ok(())
}

#[test]
fn removing_mix_automation_reveals_the_in_progress_manual_ramp() -> Result<()> {
    let mut s = Session::new(48000, 4, Output::Manual)?;
    s.pcm(1, vec![[1.; 2]; 10])?;
    s.submit(
        0,
        1,
        vec![
            bus(1, None),
            Edit::Insert {
                id: 1,
                effect: Box::new(Gate),
            },
            hit(1, 10),
        ],
    )?;
    s.play(0, vec![[0, 10]], false)?;
    assert_eq!(s.pull(1)?, [[0.; 2]]);
    let mix = Patch::new(
        serde_json::json!({"nodes":{"wet":{"op":"control","value":0.25}},"outputs":["wet"]}),
        48000,
        10,
    )?;
    s.submit(
        1,
        2,
        vec![
            Edit::Mix {
                id: 1,
                mix: 0.,
                ramp: 8,
            },
            Edit::MixAutomation {
                id: 1,
                patch: Some(Box::new(mix)),
            },
        ],
    )?;
    assert_eq!(s.pull(4)?, [[0.75; 2]; 4]);
    s.submit(2, 3, vec![Edit::MixAutomation { id: 1, patch: None }])?;
    assert_eq!(s.pull(5)?, [0.625, 0.75, 0.875, 1., 1.].map(|v| [v; 2]));
    Ok(())
}

#[test]
fn chained_inserts_align_fanout_sends_local_hits_and_downstream_automation() -> Result<()> {
    let mut s = Session::new(48000, 64, Output::Manual)?;
    let input = signal(513);
    s.pcm(1, input.clone())?;
    s.submit(
        0,
        1,
        vec![
            bus(1, None),
            delayed(1, false)?,
            bus(2, Some(1)),
            Edit::Insert {
                id: 2,
                effect: Box::new(Gate),
            },
            hit(2, 513),
            bus(3, Some(2)),
            delayed(3, false)?,
            bus(4, Some(2)),
            bus(5, None),
            Edit::Sends {
                id: 5,
                sends: Some(vec![(3, 0.25), (4, 0.75)]),
            },
            hit(5, 513),
        ],
    )?;
    s.play(0, vec![[0, 513]], false)?;
    let expected = input
        .iter()
        .enumerate()
        .map(|(i, x)| {
            if (53..327).contains(&i) {
                x.map(|v| v * 2.)
            } else {
                [0.; 2]
            }
        })
        .collect::<Vec<_>>();
    assert_eq!(s.pull(513)?, expected);
    Ok(())
}

#[test]
fn short_loops_disjoint_visits_and_bypass_keep_the_requested_timeline() -> Result<()> {
    let mut s = Session::new(48000, 31, Output::Manual)?;
    let input = signal(512);
    s.pcm(1, input.clone())?;
    s.submit(0, 1, vec![bus(1, None), delayed(1, false)?, hit(1, 512)])?;
    s.play(0, vec![[31, 48]], true)?;
    assert_eq!(s.pull(170)?, input[31..48].repeat(10));
    assert_eq!(s.status().iteration, 10);
    s.play(0, vec![[31, 48]], false)?;
    assert_eq!(s.pull(8)?, input[31..39]);
    s.set_repeat(0, true)?;
    assert_eq!(s.pull(26)?, [&input[39..48], &input[31..48]].concat());
    s.play_song_from(0, [48, 512], true, 31)?;
    assert_eq!(s.pull(8)?, input[31..39]);
    s.set_wrap(0, 51)?;
    assert_eq!(s.pull(30)?, [&input[39..51], &input[..18]].concat());
    s.play(0, vec![[15, 42], [201, 214]], false)?;
    assert_eq!(s.pull(40)?, [&input[15..42], &input[201..214]].concat());
    s.submit(1, 2, vec![Edit::Bypass { id: 1 }])?;
    s.play(0, vec![[10, 30]], false)?;
    assert_eq!(s.pull(20)?, input[10..30]);
    Ok(())
}

#[test]
fn excessive_latency_is_rejected_before_playback_without_losing_the_graph() -> Result<()> {
    struct Excessive;
    impl Effect for Excessive {
        fn latency_samples(&self) -> u32 {
            u32::MAX
        }
        fn tick(&mut self, _: u64, x: [f32; 2]) -> [f32; 2] {
            x
        }
        fn reset(&mut self) {}
    }
    let mut s = Session::new(48000, 128, Output::Manual)?;
    s.pcm(1, signal(16))?;
    s.submit(0, 1, vec![bus(1, None), hit(1, 16)])?;
    assert!(s
        .submit(
            1,
            2,
            vec![Edit::Insert {
                id: 1,
                effect: Box::new(Excessive)
            }]
        )
        .unwrap_err()
        .to_string()
        .contains("latency"));
    s.play(0, vec![[0, 16]], false)?;
    assert_eq!(s.pull(16)?, signal(16));
    Ok(())
}
