//! Live demo: structured intent → plan → sandboxed execute → verify.
//!
//!   cargo run -p cognyx-agent-foundation --example demo

use cognyx_agent_foundation::{
    BaseAgent, CapabilityAdapter, FilesystemReadTool, FilesystemWriteTool, MemoryStore,
    OllamaProvider, Orchestrator, Planner, Step, TaskState,
};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

fn main() {
    println!("╔══════════════════════════════════════════╗");
    println!("║   CognyxOS — Agent Foundation (PR #3)    ║");
    println!("║   Rust OS path: structured capabilities  ║");
    println!("╚══════════════════════════════════════════╝\n");

    let workspace = tempfile::tempdir().expect("workspace");
    let root = workspace.path();
    println!("1. Workspace (sandboxed root)\n   {}\n", root.display());

    // --- Plan ---------------------------------------------------------------
    let steps = vec![
        Step::new(
            "write_note",
            "filesystem.write",
            vec![FilesystemWriteTool::CAPABILITY_ID.into()],
            json!({"path": "notes/hello.txt", "content": "Hello CognyxOS — agent foundation"}),
            vec![],
        ),
        Step::new(
            "read_back",
            "filesystem.read",
            vec![FilesystemReadTool::CAPABILITY_ID.into()],
            json!({"path": "notes/hello.txt"}),
            vec!["write_note".into()],
        ),
    ];

    println!("2. Structured steps (Planner input)");
    for s in &steps {
        println!(
            "   • {}  kind={}  depends_on={:?}",
            s.label, s.kind, s.depends_on
        );
    }

    let mut caps = HashSet::new();
    caps.insert(FilesystemReadTool::CAPABILITY_ID.to_string());
    caps.insert(FilesystemWriteTool::CAPABILITY_ID.to_string());
    caps.insert("chat".to_string());

    let graph = Planner::new()
        .build_graph(&steps, &caps)
        .expect("valid plan");
    println!("\n3. TaskGraph ready nodes (before execution)");
    for t in graph.ready_tasks() {
        println!("   → {} [{}]", t.task_id, t.kind);
    }

    // Parent dir for write (tool does not auto-create directories)
    std::fs::create_dir_all(root.join("notes")).unwrap();

    // --- Capabilities -------------------------------------------------------
    let client: cognyx_agent_foundation::JsonClient =
        Box::new(|_, _, _, _| Ok(json!({"response": "(unused in this demo)", "done": true})));
    let provider = Arc::new(OllamaProvider::with_client("cognyx-local", client));
    let read = Arc::new(FilesystemReadTool::new(root, None, None).unwrap());
    let write = Arc::new(FilesystemWriteTool::new(root, None, None).unwrap());
    let adapter = Arc::new(CapabilityAdapter::new(provider, read).with_write(write));

    let mut adapters = HashMap::new();
    adapters.insert(FilesystemReadTool::CAPABILITY_ID.into(), adapter.clone());
    adapters.insert(FilesystemWriteTool::CAPABILITY_ID.into(), adapter.clone());
    adapters.insert("chat".into(), adapter.clone());

    // --- Agent lifecycle + orchestrated run ---------------------------------
    let memory = Arc::new(MemoryStore::default());
    let agent = BaseAgent::new(
        "demo-organize-note",
        None,
        None,
        None,
        None,
        Some(memory),
    )
    .unwrap();
    agent.initialize(agent.run_id()).unwrap();
    println!("\n4. Agent");
    println!("   id={}  state={:?}", agent.agent_id(), agent.state());

    println!("\n5. Orchestrator.run_graph (write → read)");
    Orchestrator::new(adapters).run_graph(&graph);

    for t in graph.tasks() {
        let mark = match t.state {
            TaskState::Completed => "✓",
            TaskState::Failed => "✗",
            _ => "·",
        };
        println!("   {} {} → {:?}", mark, t.task_id, t.state);
    }

    // Drive lifecycle to Completed for display (orchestrator path)
    let _ = agent.start_planning(agent.run_id());
    let _ = agent.begin_reasoning(agent.run_id());
    let _ = agent.begin_execution(agent.run_id());
    let _ = agent.begin_observation(agent.run_id());
    let _ = agent.return_to_idle(agent.run_id());
    let _ = agent.complete(agent.run_id());

    // --- Verify on disk -----------------------------------------------------
    let on_disk = std::fs::read_to_string(root.join("notes/hello.txt")).unwrap();
    println!("\n6. Verification (real file, not mocked)");
    println!("   path: notes/hello.txt");
    println!("   content: {on_disk:?}");
    println!("   agent state: {:?}", agent.state());

    println!("\nDone. Phase 13.5 NL Golden path is separate; this is the");
    println!("structured capability foundation used by the Rust OS kernel bridge.");
}
