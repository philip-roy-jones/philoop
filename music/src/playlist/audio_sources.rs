use super::*;

/// The sound behind an audio picker card. Only placements have a song span.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioSource {
    pub take: String,
    pub frames: u64,
    pub rate: u32,
    #[serde(default = "one_f64")]
    pub gain: f64,
    #[serde(default)]
    pub pan: f64,
    #[serde(default = "one_f64")]
    pub speed: f64,
    #[serde(default)]
    pub reverse: bool,
}

impl AudioSource {
    pub fn new(take: String, frames: u64, rate: u32) -> Self {
        Self {
            take,
            frames,
            rate,
            gain: 1.,
            pan: 0.,
            speed: 1.,
            reverse: false,
        }
    }

    pub(super) fn validate(&self) -> Result<()> {
        ensure!(
            self.frames > 0 && (1..=384_000).contains(&self.rate),
            "Invalid audio source length or sample rate"
        );
        ensure!(
            (0.0..=64.0).contains(&self.gain),
            "Audio gain must be between 0 and 64"
        );
        ensure!(
            (-1.0..=1.0).contains(&self.pan),
            "Audio pan must be between -1 and 1"
        );
        ensure!(
            (0.125..=8.).contains(&self.speed),
            "Audio speed must be between 0.125 and 8"
        );
        Ok(())
    }

    pub fn length(&self, song_rate: u32) -> u64 {
        sampler_frames_at(self.frames, self.speed, self.rate, song_rate)
    }

    /// The renderer reads signed speed and a native-frame offset from each clip.
    fn playback(&self, clip: &mut Value, offset: u64) {
        let row = clip.as_object_mut().unwrap();
        row.insert("take".into(), json!(self.take));
        for (key, value, keep) in [
            ("gain", json!(self.gain), self.gain != 1.),
            ("pan", json!(self.pan), self.pan != 0.),
            (
                "speed",
                json!(if self.reverse {
                    -self.speed
                } else {
                    self.speed
                }),
                self.reverse || self.speed != 1.,
            ),
            ("reverse", json!(true), self.reverse),
            ("offset", json!(offset), offset != 0),
        ] {
            if keep {
                row.insert(key.into(), value);
            } else {
                row.remove(key);
            }
        }
    }

    fn full_offset(&self) -> u64 {
        if self.reverse {
            self.frames.saturating_sub(1)
        } else {
            0
        }
    }

    /// A reverse offset points at the last included frame. Convert the
    /// exclusive end of the trimmed interval to the new take's sample rate.
    fn resample_offset(&self, offset: u64, old_rate: u32) -> u64 {
        let last = u64::from(self.reverse);
        let edge = u128::from(offset) + u128::from(last);
        let divisor = u128::from(old_rate);
        let scaled = (edge * u128::from(self.rate) + divisor / 2) / divisor;
        u64::try_from(scaled)
            .unwrap_or(u64::MAX)
            .saturating_sub(last)
    }

    fn update_placement(
        &self,
        old: &Self,
        score: &Value,
        clock: &Clock,
        clip: &mut Value,
    ) -> Result<()> {
        let [start, end] = clock.span(score, &clip["span"])?;
        let len = end - start;
        let new_len = self.refresh_placement(old, clip, len, clock.rate())?;
        if new_len != len {
            let end = start.checked_add(new_len).context("Audio clip too long")?;
            clip["span"] = clock.retime(score, &clip["span"], [start, end])?;
        }
        Ok(())
    }

    /// Apply a source change to a placed or copied clip, preserving its trim.
    /// The caller positions the returned length in project frames.
    pub fn refresh_placement(
        &self,
        old: &Self,
        clip: &mut Value,
        len: u64,
        rate: u32,
    ) -> Result<u64> {
        self.validate()?;
        old.validate()?;
        ensure!(
            clip.is_object() && rate > 0 && len > 0,
            "Invalid audio placement"
        );
        let offset = clip["offset"].as_u64().unwrap_or(0);
        let whole = len == old.length(rate) && offset == old.full_offset();
        let (new_len, new_offset) = if whole {
            (self.length(rate), self.full_offset())
        } else {
            let native = (len as f64 * old.rate as f64 * old.speed / rate as f64).round() as u64;
            let width = native.saturating_sub(1);
            let offset = match (old.reverse, self.reverse) {
                (false, true) => offset.saturating_add(width),
                (true, false) => offset.saturating_sub(width),
                _ => offset,
            };
            let offset = self.resample_offset(offset, old.rate);
            let len = if old.speed == self.speed {
                len
            } else {
                ((len as f64 * old.speed / self.speed).round() as u64).max(1)
            };
            (len, offset.min(self.frames - 1))
        };
        self.playback(clip, new_offset);
        if new_len != len {
            let mut free = new_len;
            for key in ["fade_in", "fade_out"] {
                if let Some(n) = clip[key].as_u64() {
                    let fade = n.min(free);
                    let fade = if fade == 1 { 0 } else { fade };
                    clip[key] = json!(fade);
                    free -= fade;
                }
            }
        }
        Ok(new_len)
    }
}

#[test]
fn trimmed_offsets_follow_source_time_across_sample_rates_and_reversal() -> Result<()> {
    for from_reverse in [false, true] {
        let mut old = AudioSource::new("old".into(), 48000, 48000);
        old.reverse = from_reverse;
        let start = if from_reverse { 35999 } else { 24000 };
        for to_reverse in [false, true] {
            let mut new = AudioSource::new("new".into(), 24000, 24000);
            new.reverse = to_reverse;
            let mut clip = json!({"take":"old","offset":start});
            assert_eq!(new.refresh_placement(&old, &mut clip, 12000, 48000)?, 12000);
            assert_eq!(clip["offset"], if to_reverse { 17999 } else { 12000 });
            assert_eq!(old.refresh_placement(&new, &mut clip, 12000, 48000)?, 12000);
            assert_eq!(clip["offset"], start);
        }
    }
    Ok(())
}

impl Playlist {
    /// The source and all its placements are changed in a single reversible edit.
    /// Other takes on the same audio track remain independent.
    pub fn audio_source_edits(
        &self,
        score: &Value,
        clock: &Clock,
        track: &str,
        source: &AudioSource,
    ) -> Result<Vec<Value>> {
        ensure!(
            track_row(score, track).is_ok_and(|t| t.kind == Kind::Audio),
            "Audio clips go on audio tracks"
        );
        source.validate()?;
        let mut edits = vec![];
        if let Some(old) = self.audio_sources.get(track) {
            if old == source {
                return Ok(edits);
            }
            for (id, clip) in crate::arrange::rows(score, "clips")? {
                if clip["track"] == track && clip["take"] == old.take {
                    let mut next = clip.clone();
                    source.update_placement(old, score, clock, &mut next)?;
                    if next != *clip {
                        edits.push(json!({"path":["clips",id],"value":next}));
                    }
                }
            }
        }
        edits.push(if self.audio_sources.is_empty() {
            json!({"path":["playlist","audio_sources"],"value":{track:source}})
        } else {
            json!({"path":["playlist","audio_sources",track],"value":source})
        });
        Ok(edits)
    }

    pub fn place_audio_edits(
        &self,
        score: &Value,
        song_rate: u32,
        track: &str,
        id: Option<&str>,
        start: u64,
        row: Option<u16>,
    ) -> Result<(String, Vec<Value>)> {
        validate_clip_row(row)?;
        let source = self
            .audio_sources
            .get(track)
            .context("Load audio before placing this clip")?;
        source.validate()?;
        let id = id
            .map(str::to_owned)
            .unwrap_or_else(|| slug_id(track, "clip", |k| score["clips"].get(k).is_some()));
        let end = start
            .checked_add(source.length(song_rate))
            .context("Audio clip too long")?;
        let mut edits =
            self.audio_clip_edits(score, &id, track, &source.take, json!([start, end]))?;
        let clip = &mut edits[0]["value"];
        source.playback(clip, source.full_offset());
        if let Some(row) = row {
            clip["row"] = json!(row);
        }
        Ok((id, edits))
    }
}
