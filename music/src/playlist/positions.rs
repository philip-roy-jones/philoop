//! Node positions in the routing graph.
use super::*;

pub(super) fn check_position(position: [f32; 2]) -> Result<()> {
    ensure!(
        position.into_iter().all(|n| n.abs() <= 1_000_000.),
        "Graph coordinates must be between -1000000 and 1000000"
    );
    Ok(())
}

pub(super) fn validate(list: &Playlist, tracks: &BTreeMap<String, Track>) -> Result<()> {
    for (id, pos) in &list.graph_positions {
        ensure!(
            id == "backing" || tracks.contains_key(id),
            "Unknown routing graph node {id}"
        );
        check_position(*pos)?;
    }
    Ok(())
}

impl Playlist {
    /// Set or clear a node's canvas coordinates independently of the audio routing.
    pub fn graph_position_edits(
        &self,
        score: &Value,
        id: &str,
        position: Option<[f32; 2]>,
    ) -> Result<Vec<Value>> {
        let id = master_key(id);
        if let Some(pattern) = id.strip_prefix("midi/") {
            let clip = self.pattern(pattern)?;
            if let Some(pos) = position {
                check_position(pos)?;
            }
            return Ok(if clip.graph_position == position {
                vec![]
            } else {
                vec![put(
                    json!(["playlist", "patterns", pattern, "graph_position"]),
                    position.map(|pos| json!(pos)),
                )]
            });
        }
        ensure!(
            id == "backing" || score["tracks"].get(id).is_some(),
            "Unknown routing graph node {id}"
        );
        if let Some(pos) = position {
            check_position(pos)?;
        }
        if self.graph_positions.get(id) == position.as_ref() {
            return Ok(vec![]);
        }
        let root = json!(["playlist", "graph_positions"]);
        let edit = if self.graph_positions.is_empty() {
            put(root, Some(json!({id:position})))
        } else if position.is_none() && self.graph_positions.len() == 1 {
            put(root, None)
        } else {
            put(
                json!(["playlist", "graph_positions", id]),
                position.map(|pos| json!(pos)),
            )
        };
        Ok(vec![edit])
    }
}
