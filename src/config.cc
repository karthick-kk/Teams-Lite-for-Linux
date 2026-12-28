#include "config.h"
#include <cstdlib>
#include <cstdio>
#include <filesystem>
#include <fstream>
#include <string>
#include <algorithm>
#include <sys/file.h>
#include <unistd.h>
#include <fcntl.h>
#include <sstream>

namespace fs = std::filesystem;

// Trim whitespace from both ends
static std::string trim(const std::string& s) {
    auto start = s.find_first_not_of(" \t\r\n");
    if (start == std::string::npos) return "";
    auto end = s.find_last_not_of(" \t\r\n");
    return s.substr(start, end - start + 1);
}

// Parse a simple INI-style config file (key = value, # comments)
static void parse_config_file(const std::string& path, TflConfig& cfg) {
    std::ifstream file(path);
    if (!file.is_open()) return;

    std::string line;
    while (std::getline(file, line)) {
        line = trim(line);
        if (line.empty() || line[0] == '#' || line[0] == ';') continue;

        auto eq = line.find('=');
        if (eq == std::string::npos) continue;

        std::string key = trim(line.substr(0, eq));
        std::string val = trim(line.substr(eq + 1));

        // Strip quotes
        if (val.size() >= 2 && val.front() == '"' && val.back() == '"') {
            val = val.substr(1, val.size() - 2);
        }

        if (key == "url") cfg.url = val;
        else if (key == "user_agent") cfg.user_agent = val;
        else if (key == "width") cfg.width = std::atoi(val.c_str());
        else if (key == "height") cfg.height = std::atoi(val.c_str());
        else if (key == "dev_tools") cfg.enable_dev_tools = (val == "true" || val == "1");
        else if (key == "start_minimized") cfg.minimized_to_tray = (val == "true" || val == "1");
        else if (key == "close_to_tray") cfg.close_to_tray = (val == "true" || val == "1");
        else if (key == "x") cfg.x = std::atoi(val.c_str());
        else if (key == "y") cfg.y = std::atoi(val.c_str());
        else if (key == "idle_timeout") cfg.idle_timeout = std::atoi(val.c_str());
        else if (key == "theme") cfg.theme = val;
        else if (key == "vaapi") cfg.vaapi = (val == "true" || val == "1");
        else if (key == "screen_share_audio") cfg.screen_share_audio = (val == "true" || val == "1");
        else if (key == "auto_record") cfg.auto_record = (val == "true" || val == "1");
        else if (key == "auto_record_consent_seen") cfg.auto_record_consent_seen = (val == "true" || val == "1");
        else if (key == "recording_dir") cfg.recording_dir = val;
        else if (key == "speaker_identification") cfg.speaker_identification = (val == "true" || val == "1");
        else if (key == "llm_endpoint") cfg.llm_endpoint = val;
        else if (key == "llm_api_key") cfg.llm_api_key = val;
        else if (key == "llm_model") cfg.llm_model = val;
    }
}

// Write default config file if it doesn't exist
static void write_default_config(const std::string& path) {
    std::ofstream file(path);
    if (!file.is_open()) return;

    file << "# tfl — Teams Lite for Linux configuration\n"
         << "# See https://github.com/karthick-kk/Teams-Lite-for-Linux for documentation\n"
         << "\n"
         << "# Teams URL\n"
         << "# url = https://teams.cloud.microsoft\n"
         << "\n"
         << "# Window size\n"
         << "# width = 1280\n"
         << "# height = 800\n"
         << "\n"
         << "# Start minimized to tray\n"
         << "# start_minimized = false\n"
         << "\n"
         << "# Close to tray (X button hides instead of quitting)\n"
         << "# close_to_tray = true\n"
         << "\n"
         << "# Enable developer tools (F12)\n"
         << "# dev_tools = false\n"
         << "\n"
         << "# Idle timeout in seconds before reporting \"Away\" status\n"
         << "# Set to 0 to use native Teams presence\n"
         << "# idle_timeout = 300\n"
         << "\n"
         << "# Theme (none = Teams default, yaru-dark, yaru-light)\n"
         << "# theme = none\n"
         << "\n"
         << "# Hardware video decode (VAAPI)\n"
         << "# Disable if incoming screen share is not visible\n"
         << "# vaapi = true\n"
         << "\n"
         << "# Share system audio during screen sharing (opt-in; default off to prevent echo)\n"
         << "# screen_share_audio = false\n";
}

TflConfig load_config() {
    TflConfig cfg;

    // XDG directories
    const char* home = std::getenv("HOME");
    std::string home_dir = home ? home : "/tmp";

    const char* xdg_cache = std::getenv("XDG_CACHE_HOME");
    cfg.cache_dir = xdg_cache && xdg_cache[0]
        ? std::string(xdg_cache) + "/tfl"
        : home_dir + "/.cache/tfl";

    const char* xdg_config = std::getenv("XDG_CONFIG_HOME");
    cfg.config_dir = xdg_config && xdg_config[0]
        ? std::string(xdg_config) + "/tfl"
        : home_dir + "/.config/tfl";

    fs::create_directories(cfg.cache_dir);
    fs::create_directories(cfg.config_dir);

    // Load config file
    std::string config_path = cfg.config_dir + "/config";
    if (fs::exists(config_path)) {
        parse_config_file(config_path, cfg);
        fprintf(stderr, "[tfl] Config loaded: %s\n", config_path.c_str());
    } else {
        write_default_config(config_path);
        fprintf(stderr, "[tfl] Default config written: %s\n", config_path.c_str());
    }

    // Environment overrides (highest priority)
    if (const char* url = std::getenv("TFL_URL")) cfg.url = url;
    if (const char* w = std::getenv("TFL_WIDTH")) cfg.width = std::atoi(w);
    if (const char* h = std::getenv("TFL_HEIGHT")) cfg.height = std::atoi(h);
    if (std::getenv("TFL_DEV_TOOLS")) cfg.enable_dev_tools = true;
    if (const char* v = std::getenv("TFL_VAAPI")) cfg.vaapi = (std::string(v) == "true" || std::string(v) == "1");
    if (const char* v = std::getenv("TFL_SCREEN_SHARE_AUDIO")) cfg.screen_share_audio = (std::string(v) == "true" || std::string(v) == "1");
    if (const char* v = std::getenv("TFL_AUTO_RECORD")) {
        cfg.auto_record = (std::string(v) == "true" || std::string(v) == "1");
    }
    if (const char* v = std::getenv("TFL_RECORDING_DIR")) {
        cfg.recording_dir = v;
    }
    if (const char* v = std::getenv("TFL_SPEAKER_IDENTIFICATION")) {
        cfg.speaker_identification = (std::string(v) == "true" || std::string(v) == "1");
    }
    if (const char* v = std::getenv("TFL_LLM_ENDPOINT")) cfg.llm_endpoint = v;
    if (const char* v = std::getenv("TFL_LLM_API_KEY")) cfg.llm_api_key = v;
    if (const char* v = std::getenv("TFL_LLM_MODEL")) cfg.llm_model = v;
    if (cfg.recording_dir.empty()) {
        cfg.recording_dir = home_dir + "/Documents/tfl-recordings";
    }
    if (const char* t = std::getenv("TFL_IDLE_TIMEOUT")) cfg.idle_timeout = std::atoi(t);
    if (const char* th = std::getenv("TFL_THEME")) cfg.theme = th;

    // Load saved window state (overrides config width/height)
    std::string state_path = cfg.config_dir + "/window-state";
    if (fs::exists(state_path)) {
        TflConfig state;
        parse_config_file(state_path, state);
        if (state.width > 0) cfg.width = state.width;
        if (state.height > 0) cfg.height = state.height;
        cfg.x = state.x;
        cfg.y = state.y;
    }

    return cfg;
}

void save_window_state(const TflConfig& config, int x, int y, int w, int h) {
    std::string path = config.config_dir + "/window-state";
    std::string tmp = path + ".tmp";
    std::ofstream file(tmp);
    if (!file.is_open()) return;
    file << "x = " << x << "\n"
         << "y = " << y << "\n"
         << "width = " << w << "\n"
         << "height = " << h << "\n";
    file.close();
    std::filesystem::rename(tmp, path);
}

static int g_lock_fd = -1;

bool acquire_instance_lock(const std::string& config_dir) {
    std::string lock_path = config_dir + "/tfl.lock";
    g_lock_fd = open(lock_path.c_str(), O_CREAT | O_RDWR | O_CLOEXEC, 0600);
    if (g_lock_fd < 0) return false;

    if (flock(g_lock_fd, LOCK_EX | LOCK_NB) != 0) {
        close(g_lock_fd);
        g_lock_fd = -1;
        return false;  // another instance holds the lock
    }
    return true;
}

void save_theme(const TflConfig& config, const std::string& theme) {
    std::string config_path = config.config_dir + "/config";
    std::string content;

    // Read existing config
    std::ifstream in(config_path);
    if (in.is_open()) {
        std::ostringstream ss;
        ss << in.rdbuf();
        content = ss.str();
        in.close();
    }

    // Replace or append theme line
    bool found = false;
    std::istringstream stream(content);
    std::ostringstream out;
    std::string line;
    while (std::getline(stream, line)) {
        std::string trimmed = trim(line);
        std::string key = trimmed.substr(0, trimmed.find('='));
        if (key == "theme") {
            out << "theme = " << theme << "\n";
            found = true;
        } else if (trimmed.rfind("# theme", 0) == 0) {
            out << "theme = " << theme << "\n";
            found = true;
        } else {
            out << line << "\n";
        }
    }
    if (!found) {
        out << "\ntheme = " << theme << "\n";
    }

    std::string tmp = config_path + ".tmp";
    std::ofstream file(tmp);
    if (file.is_open()) {
        file << out.str();
        file.close();
        std::filesystem::rename(tmp, config_path);
    }
}

void save_vaapi(const TflConfig& config, bool enabled) {
    std::string config_path = config.config_dir + "/config";
    std::string content;

    std::ifstream in(config_path);
    if (in.is_open()) {
        std::ostringstream ss;
        ss << in.rdbuf();
        content = ss.str();
        in.close();
    }

    bool found = false;
    std::istringstream stream(content);
    std::ostringstream out;
    std::string line;
    while (std::getline(stream, line)) {
        std::string trimmed = trim(line);
        std::string key = trimmed.substr(0, trimmed.find('='));
        if (key == "vaapi") {
            out << "vaapi = " << (enabled ? "true" : "false") << "\n";
            found = true;
        } else if (trimmed.rfind("# vaapi", 0) == 0) {
            out << "vaapi = " << (enabled ? "true" : "false") << "\n";
            found = true;
        } else {
            out << line << "\n";
        }
    }
    if (!found) {
        out << "\nvaapi = " << (enabled ? "true" : "false") << "\n";
    }

    std::string tmp = config_path + ".tmp";
    std::ofstream file(tmp);
    if (file.is_open()) {
        file << out.str();
        file.close();
        std::filesystem::rename(tmp, config_path);
    }
}

void save_auto_record(const TflConfig& config, bool enabled) {
    std::string config_path = config.config_dir + "/config";
    std::string content;

    std::ifstream in(config_path);
    if (in.is_open()) {
        std::ostringstream ss;
        ss << in.rdbuf();
        content = ss.str();
        in.close();
    }

    bool found = false;
    std::istringstream stream(content);
    std::ostringstream out;
    std::string line;
    while (std::getline(stream, line)) {
        std::string trimmed = trim(line);
        std::string key = trimmed.substr(0, trimmed.find('='));
        if (key == "auto_record") {
            out << "auto_record = " << (enabled ? "true" : "false") << "\n";
            found = true;
        } else if (trimmed.rfind("# auto_record", 0) == 0) {
            out << "auto_record = " << (enabled ? "true" : "false") << "\n";
            found = true;
        } else {
            out << line << "\n";
        }
    }
    if (!found) {
        out << "\nauto_record = " << (enabled ? "true" : "false") << "\n";
    }

    std::string tmp = config_path + ".tmp";
    std::ofstream file(tmp);
    if (file.is_open()) {
        file << out.str();
        file.close();
        std::filesystem::rename(tmp, config_path);
    }
}

void save_consent_seen(const TflConfig& config, bool seen) {
    std::string config_path = config.config_dir + "/config";
    std::string content;

    std::ifstream in(config_path);
    if (in.is_open()) {
        std::ostringstream ss;
        ss << in.rdbuf();
        content = ss.str();
        in.close();
    }

    bool found = false;
    std::istringstream stream(content);
    std::ostringstream out;
    std::string line;
    while (std::getline(stream, line)) {
        std::string trimmed = trim(line);
        std::string key = trimmed.substr(0, trimmed.find('='));
        if (key == "auto_record_consent_seen") {
            out << "auto_record_consent_seen = " << (seen ? "true" : "false") << "\n";
            found = true;
        } else {
            out << line << "\n";
        }
    }
    if (!found) {
        out << "\nauto_record_consent_seen = " << (seen ? "true" : "false") << "\n";
    }

    std::string tmp = config_path + ".tmp";
    std::ofstream file(tmp);
    if (file.is_open()) {
        file << out.str();
        file.close();
        std::filesystem::rename(tmp, config_path);
    }
}

void save_speaker_identification(const TflConfig& config, bool enabled) {
    std::string config_path = config.config_dir + "/config";
    std::string content;
    std::ifstream in(config_path);
    if (in.is_open()) {
        std::ostringstream ss;
        ss << in.rdbuf();
        content = ss.str();
        in.close();
    }

    bool found = false;
    std::istringstream stream(content);
    std::ostringstream out;
    std::string line;
    while (std::getline(stream, line)) {
        std::string trimmed = trim(line);
        std::string key = trimmed.substr(0, trimmed.find('='));
        if (key == "speaker_identification") {
            out << "speaker_identification = " << (enabled ? "true" : "false") << "\n";
            found = true;
        } else if (trimmed.rfind("# speaker_identification", 0) == 0) {
            out << "speaker_identification = " << (enabled ? "true" : "false") << "\n";
            found = true;
        } else {
            out << line << "\n";
        }
    }
    if (!found) {
        out << "\nspeaker_identification = " << (enabled ? "true" : "false") << "\n";
    }

    std::string tmp = config_path + ".tmp";
    std::ofstream file(tmp);
    if (file.is_open()) {
        file << out.str();
        file.close();
        std::filesystem::rename(tmp, config_path);
    }
}

void save_screen_share_audio(const TflConfig& config, bool enabled) {
    std::string config_path = config.config_dir + "/config";
    std::string content;

    std::ifstream in(config_path);
    if (in.is_open()) {
        std::ostringstream ss;
        ss << in.rdbuf();
        content = ss.str();
        in.close();
    }

    bool found = false;
    std::istringstream stream(content);
    std::ostringstream out;
    std::string line;
    while (std::getline(stream, line)) {
        std::string trimmed = trim(line);
        std::string key = trimmed.substr(0, trimmed.find('='));
        if (key == "screen_share_audio") {
            out << "screen_share_audio = " << (enabled ? "true" : "false") << "\n";
            found = true;
        } else if (trimmed.rfind("# screen_share_audio", 0) == 0) {
            out << "screen_share_audio = " << (enabled ? "true" : "false") << "\n";
            found = true;
        } else {
            out << line << "\n";
        }
    }
    if (!found) {
        out << "\nscreen_share_audio = " << (enabled ? "true" : "false") << "\n";
    }

    std::string tmp = config_path + ".tmp";
    std::ofstream file(tmp);
    if (file.is_open()) {
        file << out.str();
        file.close();
        std::filesystem::rename(tmp, config_path);
    }
}