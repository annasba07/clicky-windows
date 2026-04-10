pub mod assemblyai;

/// Events produced by a transcription session.
#[derive(Debug, Clone)]
pub enum TranscriptionEvent {
    /// A partial (non-final) transcript update. Text may change on subsequent updates.
    PartialTranscript(String),

    /// The final transcript for this push-to-talk session. Transcription is complete.
    FinalTranscript(String),

    /// An error occurred during transcription.
    Error(String),

    /// The session is ready to receive audio data.
    SessionReady,
}
