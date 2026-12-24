//! Disk persistence for turns and world state snapshots.

use crate::turn::Turn;
use crate::world_state::WorldState;
use std::fs;
use std::path::{Path, PathBuf};

pub fn turns_dir(base: &Path) -> PathBuf {
    base.join("turns")
}

pub fn world_state_dir(base: &Path) -> PathBuf {
    base.join("world_state")
}

pub fn persist_turn(base: &Path, turn: &Turn) -> std::io::Result<()> {
    let dir = turns_dir(base);
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{}.json", turn.turn_id));
    let body = serde_json::to_string_pretty(turn)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(path, body)
}

pub fn load_turn(base: &Path, turn_id: &str) -> Option<Turn> {
    let path = turns_dir(base).join(format!("{turn_id}.json"));
    let content = fs::read_to_string(path).ok()?;
    serde_json::from_str(&content).ok()
}

pub fn persist_world_state(base: &Path, session_id: &str, state: &WorldState) -> std::io::Result<()> {
    let dir = world_state_dir(base);
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{session_id}.json"));
    let body = serde_json::to_string_pretty(state)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(path, body)
}

pub fn load_world_state(base: &Path, session_id: &str) -> Option<WorldState> {
    let path = world_state_dir(base).join(format!("{session_id}.json"));
    let content = fs::read_to_string(path).ok()?;
    serde_json::from_str(&content).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::{Turn, TurnState};

    #[test]
    fn turn_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let mut turn = Turn::new("s", "a", "obj");
        turn.start();
        turn.state = TurnState::WaitingForApproval;
        persist_turn(dir.path(), &turn).unwrap();
        let loaded = load_turn(dir.path(), &turn.turn_id).unwrap();
        assert_eq!(loaded.state, TurnState::WaitingForApproval);
    }
}
