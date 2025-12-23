use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use gpui::SharedString;
use lsp::LanguageServerId;

const MAX_EVENTS: usize = 100;

#[derive(Clone, Debug, Hash, Eq, PartialEq)]
pub struct ProgressToken {
    pub server_id: LanguageServerId,
    pub token: String,
}

#[derive(Clone, Debug)]
pub struct ActiveProgress {
    pub title: String,
    pub message: Option<String>,
    pub percentage: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum LspState {
    #[default]
    Ready,
    Indexing { message: Option<String>, percentage: Option<u32> },
    Error { message: String },
}

impl LspState {
    pub fn display_text(&self) -> SharedString {
        match self {
            LspState::Ready => SharedString::from("LSP Ready"),
            LspState::Indexing { message, percentage } => {
                let mut text = String::from("Indexing");
                if let Some(pct) = percentage {
                    text.push_str(&format!(" {}%", pct));
                }
                if let Some(msg) = message {
                    text.push_str(&format!(" — {}", msg));
                }
                SharedString::from(text)
            }
            LspState::Error { message } => {
                SharedString::from(format!("LSP Error: {}", message))
            }
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, LspState::Ready)
    }
}

#[derive(Clone, Debug)]
pub enum LspEventKind {
    Progress { title: String, message: Option<String>, percentage: Option<u32> },
    ProgressEnd { message: Option<String> },
    Message { level: MessageLevel, text: String },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MessageLevel {
    Error,
    Warning,
    Info,
    Log,
}

impl MessageLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            MessageLevel::Error => "error",
            MessageLevel::Warning => "warn",
            MessageLevel::Info => "info",
            MessageLevel::Log => "log",
        }
    }
}

#[derive(Clone, Debug)]
pub struct LspEvent {
    pub timestamp: Instant,
    pub kind: LspEventKind,
}

impl LspEvent {
    pub fn progress(title: String, message: Option<String>, percentage: Option<u32>) -> Self {
        Self {
            timestamp: Instant::now(),
            kind: LspEventKind::Progress { title, message, percentage },
        }
    }

    pub fn progress_end(message: Option<String>) -> Self {
        Self {
            timestamp: Instant::now(),
            kind: LspEventKind::ProgressEnd { message },
        }
    }

    pub fn message(level: MessageLevel, text: String) -> Self {
        Self {
            timestamp: Instant::now(),
            kind: LspEventKind::Message { level, text },
        }
    }

    pub fn display_text(&self) -> String {
        match &self.kind {
            LspEventKind::Progress { title, message, percentage } => {
                let mut text = title.clone();
                if let Some(pct) = percentage {
                    text.push_str(&format!(" ({}%)", pct));
                }
                if let Some(msg) = message {
                    text.push_str(&format!(": {}", msg));
                }
                text
            }
            LspEventKind::ProgressEnd { message } => {
                message.clone().unwrap_or_else(|| "Done".to_string())
            }
            LspEventKind::Message { level, text } => {
                format!("[{}] {}", level.as_str(), text)
            }
        }
    }

    pub fn age(&self) -> Duration {
        self.timestamp.elapsed()
    }
}

#[derive(Clone, Default)]
pub struct LspStatus {
    active_progress: HashMap<ProgressToken, ActiveProgress>,
    events: VecDeque<LspEvent>,
    last_error: Option<String>,
}

impl LspStatus {
    pub fn new() -> Self {
        Self {
            active_progress: HashMap::new(),
            events: VecDeque::new(),
            last_error: None,
        }
    }

    pub fn state(&self) -> LspState {
        if let Some(ref error) = self.last_error {
            return LspState::Error { message: error.clone() };
        }

        if let Some(progress) = self.active_progress.values().next() {
            return LspState::Indexing {
                message: progress.message.clone().or_else(|| Some(progress.title.clone())),
                percentage: progress.percentage,
            };
        }

        LspState::Ready
    }

    pub fn begin_progress(
        &mut self,
        token: ProgressToken,
        title: String,
        message: Option<String>,
        percentage: Option<u32>,
    ) {
        self.last_error = None;
        self.active_progress.insert(
            token,
            ActiveProgress {
                title: title.clone(),
                message: message.clone(),
                percentage,
            },
        );
        self.add_event(LspEvent::progress(title, message, percentage));
    }

    pub fn report_progress(
        &mut self,
        token: &ProgressToken,
        message: Option<String>,
        percentage: Option<u32>,
    ) {
        if let Some(progress) = self.active_progress.get_mut(token) {
            if message.is_some() {
                progress.message = message.clone();
            }
            if percentage.is_some() {
                progress.percentage = percentage;
            }
        }
        if let Some(progress) = self.active_progress.get(token) {
            self.add_event(LspEvent::progress(
                progress.title.clone(),
                message.or_else(|| progress.message.clone()),
                percentage.or(progress.percentage),
            ));
        }
    }

    pub fn end_progress(&mut self, token: &ProgressToken, message: Option<String>) {
        self.active_progress.remove(token);
        self.add_event(LspEvent::progress_end(message));
    }

    pub fn add_message(&mut self, level: MessageLevel, text: String) {
        if level == MessageLevel::Error {
            self.last_error = Some(text.clone());
        }
        self.add_event(LspEvent::message(level, text));
    }

    pub fn clear_error(&mut self) {
        self.last_error = None;
    }

    fn add_event(&mut self, event: LspEvent) {
        self.events.push_front(event);
        while self.events.len() > MAX_EVENTS {
            self.events.pop_back();
        }
    }

    pub fn events(&self) -> impl Iterator<Item = &LspEvent> {
        self.events.iter()
    }

    pub fn recent_events(&self, count: usize) -> Vec<&LspEvent> {
        self.events.iter().take(count).collect()
    }
}
