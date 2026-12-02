#pragma once

#include <string>

struct TflConfig {
    std::string url = "https://teams.cloud.microsoft";
    std::string user_agent = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/151.0.0.0 Safari/537.36";
    std::string cache_dir;   // XDG_CACHE_HOME/tfl
    std::string config_dir;  // XDG_CONFIG_HOME/tfl
    int width = 1280;
    int height = 800;
    int x = -1;  // -1 = auto center
    int y = -1;
    bool enable_dev_tools = false;
    bool minimized_to_tray = false;
    bool close_to_tray = true;  // X button hides to tray instead of quitting
    int idle_timeout = 300;
    std::string theme = "none";      // theme name or "none" for Teams default
    bool vaapi = true;               // VAAPI hardware video decode (disable to troubleshoot screen share)
    bool screen_share_audio = false; // Share system audio during screen share (opt-in; default off to prevent echo)
    bool auto_record = false;              // Auto-record Teams calls
    bool auto_record_consent_seen = false;  // Has the user accepted the recording consent dialog?
    std::string recording_dir;             // Default: ~/Documents/tfl-recordings (empty = auto)
    bool speaker_identification = true;  // Post-call speaker diarization (default on)
    std::string llm_endpoint;             // OpenAI-compatible base URL (empty = summarize disabled)
    std::string llm_api_key;              // Bearer token for the endpoint
    std::string llm_model;                // Model name to request
};

TflConfig load_config();

// Save window state (size + position) to config dir
void save_window_state(const TflConfig& config, int x, int y, int w, int h);

// Try to acquire single-instance lock. Returns true if we're the only instance.
// Save theme selection to config file
void save_theme(const TflConfig& config, const std::string& theme);

// Save VAAPI toggle to config file
void save_vaapi(const TflConfig& config, bool enabled);

// Save screen share audio toggle to config file
void save_screen_share_audio(const TflConfig& config, bool enabled);

// Save auto-record toggle to config file
void save_auto_record(const TflConfig& config, bool enabled);

// Save auto-record consent-seen flag to config file
void save_consent_seen(const TflConfig& config, bool seen);

// Save speaker identification toggle to config file
void save_speaker_identification(const TflConfig& config, bool enabled);

bool acquire_instance_lock(const std::string& config_dir);
