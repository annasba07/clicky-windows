use thiserror::Error;

#[derive(Error, Debug)]
pub enum ClickyError {
    #[error("Configuration error: {0}")]
    Config(String),

    #[error("Audio capture error: {0}")]
    AudioCapture(String),

    #[error("Transcription error: {0}")]
    Transcription(String),

    #[error("Claude API error: {0}")]
    ClaudeApi(String),

    #[error("TTS error: {0}")]
    TextToSpeech(String),

    #[error("Screen capture error: {0}")]
    ScreenCapture(String),

    #[error("System tray error: {0}")]
    Tray(String),

    #[error("Hotkey hook error: {0}")]
    Hotkey(String),

    #[error("Network error: {0}")]
    Network(#[from] reqwest::Error),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}
