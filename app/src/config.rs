use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::PathBuf;

/// Application configuration read from %APPDATA%\Clicky\config.toml.
/// Falls back to a build-time embedded default that the user must customize.
#[derive(Debug, Deserialize, Clone)]
pub struct ClickyConfig {
    /// Base URL of the Cloudflare Worker proxy (e.g., "https://clicky-proxy.example.workers.dev")
    pub worker_base_url: String,

    /// Shared secret sent as X-Clicky-Auth header to authenticate with the worker
    pub worker_auth_token: String,

    /// PostHog project API key. If absent or empty, analytics are disabled.
    pub posthog_project_key: Option<String>,

    /// Transcription provider settings
    #[serde(default)]
    pub transcription: TranscriptionConfig,
}

#[derive(Debug, Deserialize, Clone)]
pub struct TranscriptionConfig {
    /// Provider name: "assemblyai" (default and only option for now)
    #[serde(default = "default_transcription_provider")]
    pub provider: String,

    /// Contextual key terms for better recognition accuracy
    #[serde(default)]
    pub keyterms: Vec<String>,
}

impl Default for TranscriptionConfig {
    fn default() -> Self {
        Self {
            provider: default_transcription_provider(),
            keyterms: vec!["clicky".into(), "claude".into()],
        }
    }
}

fn default_transcription_provider() -> String {
    "assemblyai".to_string()
}

/// The default config template embedded at build time.
/// Users must copy this to %APPDATA%\Clicky\config.toml and fill in real values.
const DEFAULT_CONFIG_TEMPLATE: &str = include_str!("../resources/config.default.toml");

impl ClickyConfig {
    /// Load the configuration from %APPDATA%\Clicky\config.toml.
    /// If the file doesn't exist, create the template and return an error
    /// instructing the user to fill it in.
    pub fn load() -> Result<Self> {
        let config_directory = Self::config_directory()?;
        let config_file_path = config_directory.join("config.toml");

        if !config_file_path.exists() {
            std::fs::create_dir_all(&config_directory)
                .context("Failed to create config directory")?;
            std::fs::write(&config_file_path, DEFAULT_CONFIG_TEMPLATE)
                .context("Failed to write default config template")?;
            bail!(
                "No configuration found. A template has been created at:\n  {}\n\n\
                 Please edit it with your worker URL and auth token, then restart Clicky.",
                config_file_path.display()
            );
        }

        let config_file_contents = std::fs::read_to_string(&config_file_path)
            .with_context(|| format!("Failed to read {}", config_file_path.display()))?;

        let config: ClickyConfig = toml::from_str(&config_file_contents)
            .with_context(|| format!("Failed to parse {}", config_file_path.display()))?;

        config.validate()?;
        Ok(config)
    }

    /// Returns the path to %APPDATA%\Clicky (or ~/.config/clicky on non-Windows for dev).
    fn config_directory() -> Result<PathBuf> {
        #[cfg(windows)]
        {
            let appdata = std::env::var("APPDATA")
                .context("APPDATA environment variable not set")?;
            Ok(PathBuf::from(appdata).join("Clicky"))
        }
        #[cfg(not(windows))]
        {
            // For development on macOS/Linux
            let home = std::env::var("HOME").context("HOME environment variable not set")?;
            Ok(PathBuf::from(home).join(".config").join("clicky"))
        }
    }

    /// Validates that the config has real values, not the placeholder defaults.
    fn validate(&self) -> Result<()> {
        if self.worker_base_url.contains("REPLACE_ME")
            || self.worker_base_url.contains("your-worker-name")
            || self.worker_base_url.contains("your-subdomain")
        {
            bail!(
                "worker_base_url is still set to the placeholder value.\n\
                 Please edit your config.toml with the real Cloudflare Worker URL."
            );
        }

        if self.worker_auth_token == "REPLACE_ME" || self.worker_auth_token.is_empty() {
            bail!(
                "worker_auth_token is not set.\n\
                 Please edit your config.toml with the shared secret matching your worker's \
                 CLICKY_CLIENT_TOKEN."
            );
        }

        Ok(())
    }

    /// The full URL for the /chat endpoint.
    pub fn chat_url(&self) -> String {
        format!("{}/chat", self.worker_base_url.trim_end_matches('/'))
    }

    /// The full URL for the /tts endpoint.
    pub fn tts_url(&self) -> String {
        format!("{}/tts", self.worker_base_url.trim_end_matches('/'))
    }

    /// The full URL for the /transcribe-token endpoint.
    pub fn transcribe_token_url(&self) -> String {
        format!("{}/transcribe-token", self.worker_base_url.trim_end_matches('/'))
    }

    /// Whether analytics are enabled (posthog_project_key is set and non-empty).
    pub fn analytics_enabled(&self) -> bool {
        self.posthog_project_key
            .as_ref()
            .map(|key| !key.is_empty())
            .unwrap_or(false)
    }
}
