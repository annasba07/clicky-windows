use std::sync::Arc;
use tokio::sync::Mutex;

/// Voice interaction state machine — mirrors the macOS CompanionManager's voiceState.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceState {
    /// No interaction in progress. Cursor is idle.
    Idle,
    /// Push-to-talk key is held. Microphone is capturing audio.
    Listening,
    /// Key released, transcript sent to Claude. Waiting for response.
    Processing,
    /// Claude response streaming. TTS playing or about to play.
    Responding,
}

impl std::fmt::Display for VoiceState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VoiceState::Idle => write!(formatter, "idle"),
            VoiceState::Listening => write!(formatter, "listening"),
            VoiceState::Processing => write!(formatter, "processing"),
            VoiceState::Responding => write!(formatter, "responding"),
        }
    }
}

/// The selected Claude model for the chat API.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudeModel {
    Sonnet,
    Opus,
}

impl ClaudeModel {
    /// The model identifier string sent to the Anthropic API.
    pub fn api_model_id(&self) -> &'static str {
        match self {
            ClaudeModel::Sonnet => "claude-sonnet-4-6",
            ClaudeModel::Opus => "claude-opus-4-6",
        }
    }
}

impl Default for ClaudeModel {
    fn default() -> Self {
        ClaudeModel::Sonnet
    }
}

/// A single conversation exchange (user transcript + assistant response).
/// History entries store text only — images are not re-sent on subsequent turns.
#[derive(Debug, Clone)]
pub struct ConversationExchange {
    pub user_transcript: String,
    pub assistant_response: String,
}

/// The result of parsing a [POINT:x,y:label:screenN] tag from Claude's response.
#[derive(Debug, Clone)]
pub struct PointingParseResult {
    /// The response text with the [POINT:...] tag stripped.
    pub spoken_text: String,
    /// The (x, y) coordinate in screenshot pixel space, or None if [POINT:none].
    pub coordinate: Option<(f64, f64)>,
    /// Short description of the pointed-at element (e.g., "search bar").
    pub element_label: Option<String>,
    /// 1-based screen number, or None to default to the cursor's screen.
    pub screen_number: Option<u32>,
}

/// Maximum number of conversation exchanges to keep in history.
/// Older exchanges are trimmed before building the next API request.
const MAX_CONVERSATION_HISTORY_LENGTH: usize = 10;

/// Central application state, shared across async tasks via Arc<Mutex<_>>.
///
/// This is the Rust equivalent of the macOS CompanionManager. All mutations
/// go through the lock, keeping state transitions atomic and preventing the
/// race conditions identified in the macOS code review.
pub struct CompanionState {
    pub voice_state: VoiceState,
    pub selected_model: ClaudeModel,
    pub conversation_history: Vec<ConversationExchange>,

    /// The current audio power level (0.0–1.0) for waveform visualization.
    pub current_audio_power_level: f32,

    /// Whether the user wants the overlay cursor visible.
    pub show_cursor_overlay: bool,

    /// The last parsed pointing result from Claude's response.
    pub last_pointing_result: Option<PointingParseResult>,

    /// Whether a shutdown has been requested (tray → Quit).
    pub shutdown_requested: bool,
}

impl CompanionState {
    pub fn new() -> Self {
        Self {
            voice_state: VoiceState::Idle,
            selected_model: ClaudeModel::default(),
            conversation_history: Vec::new(),
            current_audio_power_level: 0.0,
            show_cursor_overlay: true,
            last_pointing_result: None,
            shutdown_requested: false,
        }
    }

    /// Append a conversation exchange and trim history to the max length.
    /// Unlike the macOS version (which trims *after* appending, sending 11 entries
    /// on exchange 11), we trim *before* constructing the API request.
    pub fn push_conversation_exchange(&mut self, exchange: ConversationExchange) {
        self.conversation_history.push(exchange);
        if self.conversation_history.len() > MAX_CONVERSATION_HISTORY_LENGTH {
            let overflow_count =
                self.conversation_history.len() - MAX_CONVERSATION_HISTORY_LENGTH;
            self.conversation_history.drain(..overflow_count);
        }
    }
}

/// Thread-safe shared state handle. Clone this to share across tasks.
pub type SharedCompanionState = Arc<Mutex<CompanionState>>;

/// Create a new shared state instance.
pub fn create_shared_companion_state() -> SharedCompanionState {
    Arc::new(Mutex::new(CompanionState::new()))
}
