//! Conversion helpers from foundation / wire event names into core AgentEventKind.

use cognyx_agent_core::AgentEventKind;

/// Map a foundation (or other) wire event type string into the shared enum.
pub fn foundation_event_to_kind(event_type: &str) -> AgentEventKind {
    AgentEventKind::from_wire(event_type)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_foundation_types_map() {
        assert_eq!(
            foundation_event_to_kind("agent.spawned"),
            AgentEventKind::AgentSpawned
        );
        assert_eq!(
            foundation_event_to_kind("unknown.custom"),
            AgentEventKind::Unknown
        );
    }
}
