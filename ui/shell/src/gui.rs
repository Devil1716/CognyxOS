//! Cognyx OS Desktop — Intent-First Autonomous Operating System Shell.
//!
//! Architecture layers surfaced in this desktop:
//!   - Inputs: Text, Voice (Windows Speech Recognition), Quick Goals
//!   - Cognyx Intelligence Layer: Real local LLM via Ollama (config/system/model.toml)
//!   - Orchestration Engine: Goal routing to specialized agents
//!   - Execution Layer (Agentic Runtime): System, Code, Web, Productivity, Analysis, Desktop agents
//!   - Cognyx Kernel Layer: Real host Process, Memory, CPU, Storage/Filesystem, Network, Device telemetry
//!   - Safety & Control: Granular Permissions, Pending Approvals, Transparent Audit Log, Emergency Stop

#![allow(float_literal_f32_fallback)]

use cognyx_agent_kernel::{AuditEntry, GoalRecord};
use cognyx_capability::system_info::{self, SystemOverview};
use cognyx_shell::{AgentKernelAdapter, ApprovalDecision, CognyxShell, TaskView};
use eframe::egui::{
    self, Align, Color32, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect, RichText,
    ScrollArea, Stroke, Ui, Vec2,
};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

const BG_TOP: Color32 = Color32::from_rgb(9, 13, 26);
const BG_BOTTOM: Color32 = Color32::from_rgb(15, 22, 42);
const CARD: Color32 = Color32::from_rgba_premultiplied(20, 28, 52, 232);
const CARD_ELEVATED: Color32 = Color32::from_rgba_premultiplied(27, 38, 68, 244);
const TEXT: Color32 = Color32::from_rgb(238, 242, 255);
const MUTED: Color32 = Color32::from_rgb(148, 163, 194);
const ACCENT: Color32 = Color32::from_rgb(99, 102, 241); // Luminous indigo
const CYAN: Color32 = Color32::from_rgb(56, 189, 248); // Electric cyan
const STROKE: Color32 = Color32::from_rgb(52, 68, 110);
const OK: Color32 = Color32::from_rgb(34, 197, 94);
const WARN: Color32 = Color32::from_rgb(245, 158, 11);
const DANGER: Color32 = Color32::from_rgb(239, 68, 68);

enum UiMsg {
    Submitted(TaskView),
    Updated(TaskView, Option<GoalRecord>),
    Failed(String),
    Telemetry(SystemOverview),
    VoiceResult(Result<String, String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum KernelTab {
    Processes,
    MemoryCpu,
    StorageFiles,
    Network,
    Devices,
}

pub fn run(
    runtime: tokio::runtime::Runtime,
    shell: Arc<CognyxShell<AgentKernelAdapter>>,
    host_id: String,
    workspace_id: String,
    initial_goal: Option<String>,
) -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 740.0])
            .with_min_inner_size([960.0, 620.0])
            .with_title("Cognyx OS"),
        centered: true,
        ..Default::default()
    };

    eframe::run_native(
        "Cognyx OS",
        options,
        Box::new(move |cc| {
            Ok(Box::new(CognyxDesktop::new(
                cc,
                runtime,
                shell,
                host_id,
                workspace_id,
                initial_goal,
            )))
        }),
    )
}

struct CognyxDesktop {
    runtime: tokio::runtime::Runtime,
    shell: Arc<CognyxShell<AgentKernelAdapter>>,
    host_id: String,
    workspace_id: String,
    command: String,
    busy: bool,
    voice_listening: bool,
    status: String,
    tasks: Vec<TaskView>,
    goal_records: std::collections::HashMap<String, GoalRecord>,
    selected_task_id: Option<String>,
    overview: Option<SystemOverview>,
    telemetry_loading: bool,
    last_telemetry: Instant,
    show_agents_win: bool,
    show_kernel_win: bool,
    show_safety_win: bool,
    kernel_tab: KernelTab,
    tx: Sender<UiMsg>,
    rx: Receiver<UiMsg>,
    last_poll: Instant,
}

impl CognyxDesktop {
    fn new(
        cc: &eframe::CreationContext<'_>,
        runtime: tokio::runtime::Runtime,
        shell: Arc<CognyxShell<AgentKernelAdapter>>,
        host_id: String,
        workspace_id: String,
        initial_goal: Option<String>,
    ) -> Self {
        apply_theme(&cc.egui_ctx);
        let (tx, rx) = mpsc::channel();
        let mut desktop = Self {
            runtime,
            shell,
            host_id,
            workspace_id,
            command: String::new(),
            busy: false,
            voice_listening: false,
            status: "Ready — set a goal, not a sequence of steps.".into(),
            tasks: Vec::new(),
            goal_records: std::collections::HashMap::new(),
            selected_task_id: None,
            overview: None,
            telemetry_loading: false,
            last_telemetry: Instant::now() - Duration::from_secs(60),
            show_agents_win: true,
            show_kernel_win: true,
            show_safety_win: false,
            kernel_tab: KernelTab::Processes,
            tx,
            rx,
            last_poll: Instant::now(),
        };
        desktop.refresh_telemetry();
        if let Some(goal) = initial_goal {
            desktop.submit_goal(goal);
        }
        desktop
    }

    fn kernel_server(&self) -> Arc<cognyx_agent_kernel::AgentKernelServer> {
        self.shell.kernel().server()
    }

    fn refresh_telemetry(&mut self) {
        if self.telemetry_loading {
            return;
        }
        self.telemetry_loading = true;
        self.last_telemetry = Instant::now();
        let tx = self.tx.clone();
        self.runtime.spawn_blocking(move || {
            let snap = system_info::collect_overview(15);
            let _ = tx.send(UiMsg::Telemetry(snap));
        });
    }

    fn start_voice_input(&mut self) {
        if self.voice_listening {
            return;
        }
        self.voice_listening = true;
        self.status = "Listening for voice goal (6s)...".into();
        let tx = self.tx.clone();
        self.runtime.spawn_blocking(move || {
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x08000000;
                let script = r#"
Add-Type -AssemblyName System.Speech
$rec = New-Object System.Speech.Recognition.SpeechRecognitionEngine
$rec.LoadGrammar((New-Object System.Speech.Recognition.DictationGrammar))
$rec.SetInputToDefaultAudioDevice()
$res = $rec.Recognize([TimeSpan]::FromSeconds(6))
if ($res -ne $null) { Write-Output $res.Text } else { Write-Output '' }
"#;
                let out = std::process::Command::new("powershell")
                    .args(["-NoProfile", "-NonInteractive", "-Command", script])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output();
                match out {
                    Ok(o) if o.status.success() => {
                        let text = String::from_utf8_lossy(&o.stdout).trim().to_string();
                        if text.is_empty() {
                            let _ = tx.send(UiMsg::VoiceResult(Err("No speech detected.".into())));
                        } else {
                            let _ = tx.send(UiMsg::VoiceResult(Ok(text)));
                        }
                    }
                    Ok(o) => {
                        let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                        let _ = tx.send(UiMsg::VoiceResult(Err(format!("Voice input unavailable: {err}"))));
                    }
                    Err(e) => {
                        let _ = tx.send(UiMsg::VoiceResult(Err(format!("Voice input error: {e}"))));
                    }
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = tx.send(UiMsg::VoiceResult(Err("Voice dictation requires Windows Speech Recognition.".into())));
            }
        });
    }

    fn submit_goal(&mut self, prompt: String) {
        let prompt = prompt.trim().to_string();
        if prompt.is_empty() {
            return;
        }
        self.busy = true;
        self.status = format!("Intelligence Layer reasoning on: {prompt}");
        let shell = Arc::clone(&self.shell);
        let tx = self.tx.clone();
        self.runtime.spawn(async move {
            match shell.submit_intent(&prompt).await {
                Ok(task) => {
                    let _ = tx.send(UiMsg::Submitted(task));
                }
                Err(e) => {
                    let _ = tx.send(UiMsg::Failed(e.to_string()));
                }
            }
        });
    }

    fn drain_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                UiMsg::Submitted(task) => {
                    self.selected_task_id = Some(task.task_id.clone());
                    upsert_task(&mut self.tasks, task);
                }
                UiMsg::Updated(task, rec) => {
                    let done = matches!(task.status.as_str(), "completed" | "failed" | "cancelled");
                    if let Some(r) = rec {
                        self.goal_records.insert(task.task_id.clone(), r);
                    }
                    if done {
                        self.busy = false;
                        self.status = if task.status == "completed" {
                            "Goal completed.".into()
                        } else {
                            task.error.clone().unwrap_or_else(|| format!("Goal {}", task.status))
                        };
                    }
                    upsert_task(&mut self.tasks, task);
                }
                UiMsg::Failed(err) => {
                    self.busy = false;
                    self.status = err;
                }
                UiMsg::Telemetry(snap) => {
                    self.overview = Some(snap);
                    self.telemetry_loading = false;
                }
                UiMsg::VoiceResult(res) => {
                    self.voice_listening = false;
                    match res {
                        Ok(spoken) => {
                            self.command = spoken.clone();
                            self.submit_goal(spoken);
                        }
                        Err(e) => {
                            self.status = e;
                        }
                    }
                }
            }
        }
    }

    fn poll_tasks(&mut self) {
        if self.last_poll.elapsed() < Duration::from_millis(250) {
            return;
        }
        self.last_poll = Instant::now();
        let active: Vec<String> = self
            .tasks
            .iter()
            .filter(|t| matches!(t.status.as_str(), "running" | "pending" | "waiting" | "recovering"))
            .map(|t| t.task_id.clone())
            .collect();
        for id in active {
            let shell = Arc::clone(&self.shell);
            let tx = self.tx.clone();
            self.runtime.spawn(async move {
                if let Ok(task) = shell.inspect_task(&id).await {
                    let rec = shell.kernel().server().goal_record(&id);
                    let _ = tx.send(UiMsg::Updated(task, rec));
                }
            });
        }
    }
}

impl eframe::App for CognyxDesktop {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_messages();
        self.poll_tasks();
        if self.last_telemetry.elapsed() > Duration::from_secs(12) {
            self.refresh_telemetry();
        }
        if self.busy || self.voice_listening || self.telemetry_loading {
            ctx.request_repaint_after(Duration::from_millis(120));
        } else {
            ctx.request_repaint_after(Duration::from_secs(1));
        }

        paint_desktop_bg(ctx);
        let server = self.kernel_server();
        let estop = server.is_emergency_stopped();

        // Top OS Status Bar
        egui::TopBottomPanel::top("cognyx_top_bar")
            .exact_height(40.0)
            .frame(
                Frame::new()
                    .fill(Color32::from_rgba_unmultiplied(12, 18, 36, 235))
                    .stroke(Stroke::new(1.0, STROKE))
                    .inner_margin(Margin::symmetric(16, 6)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        RichText::new("COGNYX OS")
                            .strong()
                            .size(15.0)
                            .color(TEXT),
                    );
                    ui.add_space(10.0);
                    badge(
                        ui,
                        &format!("Model: {}", server.model_label()),
                        Color32::from_rgb(30, 41, 82),
                        CYAN,
                    );
                    ui.add_space(8.0);
                    if let Some(ov) = &self.overview {
                        badge(
                            ui,
                            &format!("CPU {:.0}%", ov.cpu.load_percent),
                            Color32::from_rgb(24, 34, 62),
                            TEXT,
                        );
                        ui.add_space(4.0);
                        badge(
                            ui,
                            &format!(
                                "RAM {:.1}/{:.1} GB ({:.0}%)",
                                ov.memory.used_mb as f64 / 1024.0,
                                ov.memory.total_mb as f64 / 1024.0,
                                ov.memory.usage_percent
                            ),
                            Color32::from_rgb(24, 34, 62),
                            TEXT,
                        );
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new(clock_label()).size(12.5).color(MUTED));
                        ui.add_space(12.0);
                        if estop {
                            let btn = egui::Button::new(
                                RichText::new("RESUME OS").strong().color(Color32::WHITE).size(12.0),
                            )
                            .fill(OK)
                            .corner_radius(CornerRadius::same(8));
                            if ui.add(btn).clicked() {
                                server.reset_emergency_stop();
                                self.status = "Emergency stop cleared — Cognyx OS active.".into();
                            }
                        } else {
                            let btn = egui::Button::new(
                                RichText::new("EMERGENCY STOP").strong().color(Color32::WHITE).size(12.0),
                            )
                            .fill(DANGER)
                            .corner_radius(CornerRadius::same(8));
                            if ui.add(btn).clicked() {
                                server.trigger_emergency_stop();
                                self.busy = false;
                                self.status = "EMERGENCY STOP ACTIVE — all new agent actions halted.".into();
                            }
                        }
                    });
                });
            });

        // Bottom OS Dock
        egui::TopBottomPanel::bottom("cognyx_dock")
            .exact_height(60.0)
            .frame(Frame::new().fill(Color32::TRANSPARENT).inner_margin(Margin::symmetric(0, 8)))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(18, 25, 48, 240))
                        .stroke(Stroke::new(1.0, STROKE))
                        .corner_radius(CornerRadius::same(16))
                        .inner_margin(Margin::symmetric(14, 7))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                if dock_btn(ui, "Agents (6)", self.show_agents_win).clicked() {
                                    self.show_agents_win = !self.show_agents_win;
                                }
                                if dock_btn(ui, "Kernel Monitor", self.show_kernel_win).clicked() {
                                    self.show_kernel_win = !self.show_kernel_win;
                                    if self.show_kernel_win {
                                        self.refresh_telemetry();
                                    }
                                }
                                if dock_btn(ui, "Safety & Audit", self.show_safety_win).clicked() {
                                    self.show_safety_win = !self.show_safety_win;
                                }
                                ui.separator();
                                ui.label(
                                    RichText::new(format!(
                                        "host: {}  |  ws: {}",
                                        self.host_id,
                                        &self.workspace_id[..self.workspace_id.len().min(12)]
                                    ))
                                    .size(11.5)
                                    .color(MUTED),
                                );
                            });
                        });
                });
            });

        // Central Workspace: Intelligence Layer + Goal Bar + Execution Output
        egui::CentralPanel::default()
            .frame(Frame::new().fill(Color32::TRANSPARENT).inner_margin(Margin::symmetric(24, 18)))
            .show(ctx, |ui| {
                // Header
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new("Cognyx Intelligence Layer")
                            .size(22.0)
                            .strong()
                            .color(TEXT),
                    );
                    ui.label(
                        RichText::new("Set a goal, not a sequence of steps. Intent -> Orchestration -> Agentic Runtime -> Kernel Layer.")
                            .size(12.5)
                            .color(MUTED),
                    );
                });

                ui.add_space(12.0);

                // Goal Command Bar
                Frame::new()
                    .fill(CARD_ELEVATED)
                    .stroke(Stroke::new(1.5, if estop { DANGER } else { ACCENT }))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin::symmetric(16, 12))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let edit = egui::TextEdit::singleline(&mut self.command)
                                .hint_text("Describe your goal (e.g. 'Show memory usage and top running processes' or 'Create notes.txt with Hello Cognyx OS')")
                                .desired_width((ui.available_width() - 210.0).max(240.0))
                                .font(FontId::proportional(14.5))
                                .frame(false);
                            let resp = ui.add(edit);
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                                let goal = std::mem::take(&mut self.command);
                                self.submit_goal(goal);
                            }

                            let voice_label = if self.voice_listening { "Listening..." } else { "Voice" };
                            let voice_btn = egui::Button::new(
                                RichText::new(voice_label).color(TEXT).size(13.0),
                            )
                            .fill(if self.voice_listening { WARN } else { Color32::from_rgb(38, 49, 86) })
                            .corner_radius(CornerRadius::same(8));
                            if ui.add(voice_btn).clicked() {
                                self.start_voice_input();
                            }

                            let run_btn = egui::Button::new(
                                RichText::new(if self.busy { "Running..." } else { "Run Goal" })
                                    .strong()
                                    .color(Color32::WHITE)
                                    .size(13.0),
                            )
                            .fill(ACCENT)
                            .corner_radius(CornerRadius::same(8));
                            if ui.add_enabled(!self.busy && !estop, run_btn).clicked() {
                                let goal = std::mem::take(&mut self.command);
                                self.submit_goal(goal);
                            }
                        });

                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label(RichText::new("Quick goals:").size(11.5).color(MUTED));
                            for (label, prompt) in [
                                ("Memory & CPU", "Show current host memory usage and CPU load"),
                                ("Top Processes", "List the top running processes on this machine"),
                                ("Create File", "Create cognyx-hello.txt containing Hello from Cognyx OS"),
                                ("Network & GPU", "Inspect active network interfaces and GPU hardware devices"),
                            ] {
                                if chip(ui, label).clicked() && !self.busy && !estop {
                                    self.submit_goal(prompt.into());
                                }
                            }
                        });
                    });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if self.busy {
                        ui.spinner();
                    }
                    ui.label(RichText::new(&self.status).size(12.0).color(if estop { DANGER } else { CYAN }));
                });

                ui.add_space(12.0);

                // Goal Execution & Intelligence Output Panel
                Frame::new()
                    .fill(CARD)
                    .stroke(Stroke::new(1.0, STROKE))
                    .corner_radius(CornerRadius::same(14))
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Autonomous Workflow & Results").strong().size(14.0).color(TEXT));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.label(RichText::new(format!("{} goals in session", self.tasks.len())).size(11.5).color(MUTED));
                            });
                        });
                        ui.separator();

                        ScrollArea::vertical().max_height(190.0).show(ui, |ui| {
                            if self.tasks.is_empty() {
                                ui.add_space(16.0);
                                ui.label(
                                    RichText::new("No goals executed yet. Enter a goal above or click a quick goal chip.")
                                        .color(MUTED)
                                        .size(13.0),
                                );
                            }
                            for task in self.tasks.iter().rev() {
                                let rec = self.goal_records.get(&task.task_id);
                                Frame::new()
                                    .fill(Color32::from_rgba_unmultiplied(14, 20, 38, 220))
                                    .stroke(Stroke::new(1.0, STROKE))
                                    .corner_radius(CornerRadius::same(10))
                                    .inner_margin(Margin::same(10))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(&task.prompt).strong().size(13.5).color(TEXT));
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                ui.label(status_text(&task.status));
                                                if let Some(r) = rec {
                                                    badge(ui, &r.routed_agent, Color32::from_rgb(42, 38, 92), CYAN);
                                                }
                                            });
                                        });
                                        if let Some(r) = rec {
                                            if !r.tool_calls.is_empty() {
                                                ui.label(
                                                    RichText::new(format!("Capabilities used: {}", r.tool_calls.join(" -> ")))
                                                        .size(11.5)
                                                        .color(MUTED),
                                                );
                                            }
                                            if let Some(ans) = &r.answer {
                                                ui.add_space(4.0);
                                                ui.label(RichText::new(ans).size(13.0).color(Color32::from_rgb(218, 232, 255)));
                                            }
                                            if let Some(err) = &r.error {
                                                ui.label(RichText::new(err).size(12.0).color(DANGER));
                                            }
                                        } else if let Some(err) = &task.error {
                                            ui.label(RichText::new(err).size(12.0).color(DANGER));
                                        }
                                    });
                                ui.add_space(6.0);
                            }
                        });
                    });
            });

        // Floating OS Window 1: Execution Layer — Agentic Runtime
        if self.show_agents_win {
            egui::Window::new("Execution Layer — Agentic Runtime")
                .default_pos(Pos2::new(20.0, 425.0))
                .default_size(Vec2::new(430.0, 240.0))
                .frame(window_frame())
                .show(ctx, |ui| {
                    let agents = [
                        ("System Agent", "system-agent", "Processes, RAM, CPU, Storage, Network, Devices"),
                        ("Code Agent", "code-agent", "Workspace file creation, reading, and editing"),
                        ("Analysis Agent", "analysis-agent", "Telemetry & workspace analysis and reporting"),
                        ("Productivity Agent", "productivity-agent", "Apps, windows, clipboard, and daily notes"),
                        ("Web Agent", "web-agent", "Browser navigation and web content capture"),
                        ("Desktop Agent", "desktop-agent", "General cross-application orchestration"),
                    ];
                    ScrollArea::vertical().show(ui, |ui| {
                        for (title, id, desc) in agents {
                            Frame::new()
                                .fill(Color32::from_rgb(16, 23, 44))
                                .stroke(Stroke::new(1.0, STROKE))
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(title).strong().color(TEXT).size(13.0));
                                        badge(ui, id, Color32::from_rgb(32, 42, 78), CYAN);
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            ui.label(RichText::new("READY").size(11.5).color(OK));
                                        });
                                    });
                                    ui.label(RichText::new(desc).size(11.5).color(MUTED));
                                });
                            ui.add_space(4.0);
                        }
                    });
                });
        }

        // Floating OS Window 2: Cognyx Kernel Layer (Real Host Telemetry)
        if self.show_kernel_win {
            let mut refresh_clicked = false;
            egui::Window::new("Cognyx Kernel Layer — Host Resources")
                .default_pos(Pos2::new(470.0, 425.0))
                .default_size(Vec2::new(685.0, 240.0))
                .frame(window_frame())
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        for (tab, label) in [
                            (KernelTab::Processes, "Processes"),
                            (KernelTab::MemoryCpu, "Memory & CPU"),
                            (KernelTab::StorageFiles, "Storage"),
                            (KernelTab::Network, "Network"),
                            (KernelTab::Devices, "Devices"),
                        ] {
                            let active = self.kernel_tab == tab;
                            let btn = egui::Button::new(
                                RichText::new(label).size(12.0).color(if active { Color32::WHITE } else { MUTED }),
                            )
                            .fill(if active { ACCENT } else { Color32::from_rgb(24, 34, 62) })
                            .corner_radius(CornerRadius::same(6));
                            if ui.add(btn).clicked() {
                                self.kernel_tab = tab;
                            }
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Refresh").clicked() {
                                refresh_clicked = true;
                            }
                        });
                    });
                    ui.separator();

                    ScrollArea::vertical().show(ui, |ui| {
                        if let Some(ov) = &self.overview {
                            match self.kernel_tab {
                                KernelTab::Processes => {
                                    ui.label(RichText::new("Top Running Host Processes (by RAM)").size(12.0).color(MUTED));
                                    ui.add_space(4.0);
                                    for p in &ov.top_processes {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(format!("PID {:>6}", p.pid)).monospace().size(12.0).color(CYAN));
                                            ui.label(RichText::new(&p.name).size(12.5).color(TEXT));
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                ui.label(RichText::new(format!("{:.1} MB", p.memory_mb)).monospace().size(12.0).color(MUTED));
                                            });
                                        });
                                    }
                                }
                                KernelTab::MemoryCpu => {
                                    ui.label(RichText::new(format!("Host: {} ({})", ov.hostname, ov.os)).size(12.5).color(CYAN));
                                    ui.add_space(6.0);
                                    ui.label(RichText::new(format!("CPU: {}", ov.cpu.name)).strong().color(TEXT));
                                    ui.label(RichText::new(format!("Cores: {} physical / {} logical  |  Load: {:.1}%", ov.cpu.cores, ov.cpu.logical_processors, ov.cpu.load_percent)).color(MUTED));
                                    ui.add_space(8.0);
                                    ui.label(RichText::new(format!(
                                        "Memory: {:.2} GB used / {:.2} GB total ({:.1}%) — {:.2} GB free",
                                        ov.memory.used_mb as f64 / 1024.0,
                                        ov.memory.total_mb as f64 / 1024.0,
                                        ov.memory.usage_percent,
                                        ov.memory.free_mb as f64 / 1024.0
                                    )).strong().color(TEXT));
                                    ui.add(egui::ProgressBar::new((ov.memory.usage_percent / 100.0).clamp(0.0, 1.0)).show_percentage());
                                }
                                KernelTab::StorageFiles => {
                                    for d in &ov.storage {
                                        let pct = if d.total_gb > 0.0 { (d.used_gb / d.total_gb) as f32 } else { 0.0 };
                                        ui.label(RichText::new(format!("Drive {} — {:.1} GB used / {:.1} GB total ({:.1} GB free)", d.name, d.used_gb, d.total_gb, d.free_gb)).color(TEXT));
                                        ui.add(egui::ProgressBar::new(pct.clamp(0.0, 1.0)).show_percentage());
                                        ui.add_space(4.0);
                                    }
                                }
                                KernelTab::Network => {
                                    for n in &ov.network {
                                        ui.label(RichText::new(format!("{} [{}]", n.name, n.status)).strong().color(TEXT));
                                        ui.label(RichText::new(format!("IPv4: {}  |  MAC: {}", n.ipv4.join(", "), n.mac.as_deref().unwrap_or("-"))).size(12.0).color(MUTED));
                                        ui.add_space(4.0);
                                    }
                                }
                                KernelTab::Devices => {
                                    for dev in &ov.devices {
                                        ui.horizontal(|ui| {
                                            badge(ui, &dev.kind, Color32::from_rgb(32, 42, 78), CYAN);
                                            ui.label(RichText::new(&dev.name).color(TEXT).size(12.5));
                                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                                ui.label(RichText::new(&dev.status).size(11.5).color(OK));
                                            });
                                        });
                                    }
                                }
                            }
                        } else {
                            ui.spinner();
                            ui.label(RichText::new("Collecting real host telemetry...").color(MUTED));
                        }
                    });
                });
            if refresh_clicked {
                self.refresh_telemetry();
            }
        }

        // Floating OS Window 3: Safety & Control (Audit Log & Approvals)
        if self.show_safety_win {
            let entries: Vec<AuditEntry> = server.audit_entries();
            let pending = self.shell.pending_approvals();
            egui::Window::new("Safety & Control — Audit Log & Permissions")
                .default_pos(Pos2::new(580.0, 70.0))
                .default_size(Vec2::new(560.0, 340.0))
                .frame(window_frame())
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Emergency Stop:").strong().color(TEXT));
                        ui.label(
                            RichText::new(if estop { "ACTIVE (HALTED)" } else { "Standby (Normal)" })
                                .strong()
                                .color(if estop { DANGER } else { OK }),
                        );
                    });
                    if !pending.is_empty() {
                        ui.separator();
                        ui.label(RichText::new("Pending Approvals").strong().color(WARN));
                        for appr in pending {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("{} — {}", appr.capability, appr.reason)).size(12.0).color(TEXT));
                                if ui.button("Allow").clicked() {
                                    let _ = self.shell.decide_approval(&appr.id, ApprovalDecision::AllowOnce);
                                }
                                if ui.button("Deny").clicked() {
                                    let _ = self.shell.decide_approval(&appr.id, ApprovalDecision::Deny);
                                }
                            });
                        }
                    }
                    ui.separator();
                    ui.label(RichText::new(format!("Transparent Action Audit Log ({})", entries.len())).strong().color(TEXT));
                    ScrollArea::vertical().show(ui, |ui| {
                        if entries.is_empty() {
                            ui.label(RichText::new("No actions recorded yet.").color(MUTED));
                        }
                        for e in entries.iter().rev() {
                            ui.horizontal_wrapped(|ui| {
                                badge(ui, &e.category, Color32::from_rgb(30, 40, 72), CYAN);
                                ui.label(RichText::new(&e.agent_id).size(11.5).color(WARN));
                                ui.label(RichText::new(&e.summary).size(12.0).color(TEXT));
                            });
                        }
                    });
                });
        }
    }
}

fn window_frame() -> Frame {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, STROKE))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(12))
}

fn badge(ui: &mut Ui, text: &str, fill: Color32, fg: Color32) {
    Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(6))
        .inner_margin(Margin::symmetric(7, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(11.5).color(fg));
        });
}

fn chip(ui: &mut Ui, label: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(label).size(11.5).color(TEXT))
            .fill(Color32::from_rgb(30, 42, 76))
            .stroke(Stroke::new(1.0, STROKE))
            .corner_radius(CornerRadius::same(12)),
    )
}

fn dock_btn(ui: &mut Ui, label: &str, active: bool) -> egui::Response {
    ui.add(
        egui::Button::new(
            RichText::new(label)
                .size(12.5)
                .strong()
                .color(if active { Color32::WHITE } else { MUTED }),
        )
        .fill(if active { ACCENT } else { Color32::from_rgb(28, 38, 68) })
        .corner_radius(CornerRadius::same(10)),
    )
}

fn apply_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(TEXT);
    visuals.panel_fill = BG_TOP;
    visuals.window_fill = CARD;
    visuals.window_stroke = Stroke::new(1.0, STROKE);
    visuals.window_corner_radius = CornerRadius::same(12);
    ctx.set_visuals(visuals);
}

fn paint_desktop_bg(ctx: &egui::Context) {
    let screen = ctx.screen_rect();
    let painter = ctx.layer_painter(egui::LayerId::background());
    painter.rect_filled(screen, 0.0, BG_TOP);
    // Subtle luminous indigo & cyan glow like the Cognyx OS diagram
    painter.circle_filled(
        Pos2::new(screen.center().x, screen.top() + 180.0),
        380.0,
        Color32::from_rgba_unmultiplied(99, 102, 241, 22),
    );
    painter.circle_filled(
        Pos2::new(screen.right() - 220.0, screen.bottom() - 160.0),
        320.0,
        Color32::from_rgba_unmultiplied(56, 189, 248, 16),
    );
    painter.rect_filled(
        Rect::from_min_max(Pos2::new(screen.left(), screen.center().y), screen.max),
        0.0,
        Color32::from_rgba_unmultiplied(BG_BOTTOM.r(), BG_BOTTOM.g(), BG_BOTTOM.b(), 110),
    );
}

fn upsert_task(tasks: &mut Vec<TaskView>, task: TaskView) {
    if let Some(existing) = tasks.iter_mut().find(|t| t.task_id == task.task_id) {
        *existing = task;
    } else {
        tasks.push(task);
    }
}

fn clock_label() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    // IST is UTC+5:30 = +19800s
    let ist = secs + 19_800;
    let h = (ist / 3600) % 24;
    let m = (ist / 60) % 60;
    format!("{h:02}:{m:02} IST")
}

fn status_text(status: &str) -> RichText {
    let color = match status {
        "completed" => OK,
        "failed" | "cancelled" => DANGER,
        "running" | "pending" => WARN,
        _ => MUTED,
    };
    RichText::new(status.to_uppercase()).size(11.5).strong().color(color)
}
