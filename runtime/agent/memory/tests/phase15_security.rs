use cognyx_agent_memory::{LongTermMemory, MemoryKind, MemoryPrivacy};
use std::sync::Arc;

#[tokio::test]
async fn secrets_blocked_from_ltm_ingest() {
    let engine = Arc::new(cognyx_agent_memory::ContextEngine::new());
    let ltm = LongTermMemory::new(engine);
    let privacy = MemoryPrivacy {
        owner: "u".into(),
        scope: "task".into(),
        retention_secs: 3600,
        visibility: "private".into(),
        classification: "general".into(),
        consent: true,
    };
    for text in [
        "user password is hunter2",
        "api_key=sk-live-abc",
        "my secret token value",
    ] {
        let err = ltm
            .ingest(MemoryKind::Semantic, text, privacy.clone(), None, None, None)
            .await;
        assert!(err.is_err(), "expected block for: {text}");
    }
}
