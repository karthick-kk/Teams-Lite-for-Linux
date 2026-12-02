#include "tray.h"
#include "include/cef_task.h"
#include <libayatana-appindicator/app-indicator.h>
#include <gtk/gtk.h>
#include <cstdio>
#include <functional>
#include <filesystem>
#include <fstream>
#include <unistd.h>

static AppIndicator* g_indicator = nullptr;
static GtkWidget* g_menu = nullptr;
static CefRefPtr<CefBrowser> g_browser;
static CefRefPtr<CefWindow> g_window;
static bool g_quit_requested = false;
static TflConfig g_config;
static ThemeChangeCallback g_theme_callback;
static RestartCallback g_restart_callback;
static AutoRecordCallback g_auto_record_callback;
static SpeakerIdentificationCallback g_speaker_id_callback;
static RecordingsCallback g_recordings_callback;

// Helper to run a lambda on CEF's UI thread
class CefLambdaTask : public CefTask {
public:
    explicit CefLambdaTask(std::function<void()> fn) : fn_(std::move(fn)) {}
    void Execute() override { fn_(); }
private:
    std::function<void()> fn_;
    IMPLEMENT_REFCOUNTING(CefLambdaTask);
};

static void on_show_activate(GtkMenuItem*, gpointer) {
    CefRefPtr<CefWindow> win = g_window;
    if (win) {
        CefPostTask(TID_UI, new CefLambdaTask([win]() {
            win->Show();
            win->Activate();
        }));
    }
}

static void on_quit_activate(GtkMenuItem*, gpointer) {
    g_quit_requested = true;
    CefRefPtr<CefWindow> win = g_window;
    if (win) {
        CefPostTask(TID_UI, new CefLambdaTask([win]() {
            win->Close();
        }));
    }
}

static void on_theme_activate(GtkCheckMenuItem* item, gpointer data) {
    if (!gtk_check_menu_item_get_active(item)) return;

    const char* theme_name = static_cast<const char*>(data);
    std::string theme = theme_name ? theme_name : "none";

    fprintf(stderr, "[tfl] Theme selected: %s\n", theme.c_str());

    // Save to config
    g_config.theme = theme;
    save_theme(g_config, theme);

    // Apply via callback on CEF UI thread
    if (g_theme_callback) {
        ThemeChangeCallback cb = g_theme_callback;
        CefPostTask(TID_UI, new CefLambdaTask([cb, theme]() {
            cb(theme);
        }));
    }
}

// Some GTK themes / libayatana-appindicator don't reliably render
// GtkCheckMenuItem's checkmark, so we encode the active state in the label
// text itself with a "✓ " prefix. The base label is stored on the widget at
// creation time; toggling re-applies it with or without the prefix.
#define TFL_CHECK_PREFIX "✓ "  // U+2713 + space

static GtkWidget* tfl_check_item(const char* base_label, bool active) {
    GtkWidget* item = gtk_check_menu_item_new_with_label(base_label);
    g_object_set_data_full(G_OBJECT(item), "tfl-base-label",
                           g_strdup(base_label), g_free);
    // Set the real toggle state before any "toggled" handler is connected, so
    // init doesn't fire callbacks. The label prefix mirrors it visually.
    gtk_check_menu_item_set_active(GTK_CHECK_MENU_ITEM(item), active ? TRUE : FALSE);
    if (active) {
        char buf[128];
        g_snprintf(buf, sizeof(buf), "%s%s", TFL_CHECK_PREFIX, base_label);
        gtk_menu_item_set_label(GTK_MENU_ITEM(item), buf);
    }
    return item;
}

static void tfl_update_check_label(GtkMenuItem* item) {
    const char* base = (const char*)g_object_get_data(G_OBJECT(item), "tfl-base-label");
    if (!base) return;
    bool enabled = gtk_check_menu_item_get_active(GTK_CHECK_MENU_ITEM(item));
    char buf[128];
    g_snprintf(buf, sizeof(buf), "%s%s", enabled ? TFL_CHECK_PREFIX : "", base);
    gtk_menu_item_set_label(item, buf);
}

static void on_vaapi_toggled(GtkCheckMenuItem* item, gpointer) {
    bool enabled = gtk_check_menu_item_get_active(item);
    fprintf(stderr, "[tfl] VAAPI toggled: %s\n", enabled ? "on" : "off");
    tfl_update_check_label(GTK_MENU_ITEM(item));

    g_config.vaapi = enabled;
    save_vaapi(g_config, enabled);

    // Re-exec the process so new command-line flags take effect
    if (g_restart_callback) {
        RestartCallback cb = g_restart_callback;
        CefPostTask(TID_UI, new CefLambdaTask([cb]() {
            cb();
        }));
    }
}

static void on_screen_share_audio_toggled(GtkCheckMenuItem* item, gpointer) {
    bool enabled = gtk_check_menu_item_get_active(item);
    fprintf(stderr, "[tfl] Screen share audio toggled: %s\n", enabled ? "on" : "off");
    tfl_update_check_label(GTK_MENU_ITEM(item));

    g_config.screen_share_audio = enabled;
    save_screen_share_audio(g_config, enabled);

    // Reload page so JS injection takes effect
    CefRefPtr<CefBrowser> browser = g_browser;
    if (browser) {
        CefPostTask(TID_UI, new CefLambdaTask([browser]() {
            browser->Reload();
        }));
    }
}

static void on_auto_record_toggled(GtkCheckMenuItem* item, gpointer) {
    bool enabled = gtk_check_menu_item_get_active(item);
    fprintf(stderr, "[tfl] Auto-record toggled: %s\n", enabled ? "on" : "off");

    // First-time consent dialog: when enabling auto-record and the user has
    // not yet acknowledged the consent notice, show a modal GTK dialog.
    // If they decline, revert the toggle and do not enable recording.
    if (enabled && !g_config.auto_record_consent_seen) {
        GtkWidget* dialog = gtk_message_dialog_new(
            nullptr,
            GTK_DIALOG_MODAL,
            GTK_MESSAGE_INFO,
            GTK_BUTTONS_YES_NO,
            "BlackBox — Call Recording Consent");
        gtk_message_dialog_format_secondary_text(
            GTK_MESSAGE_DIALOG(dialog),
            "Auto-record will capture audio from your Teams calls — including "
            "all participants — and transcribe it locally on this machine.\n\n"
            "You are responsible for informing call participants that "
            "recording is in progress, and for complying with all applicable "
            "consent and recording laws in your jurisdiction.\n\n"
            "Do you understand and agree to these terms?");
        gtk_window_set_title(GTK_WINDOW(dialog), "BlackBox Consent");
        gint response = gtk_dialog_run(GTK_DIALOG(dialog));
        gtk_widget_destroy(dialog);

        if (response != GTK_RESPONSE_YES) {
            // User declined — revert the toggle.
            g_signal_handlers_block_by_func(item,
                (gpointer)on_auto_record_toggled, nullptr);
            gtk_check_menu_item_set_active(item, FALSE);
            g_signal_handlers_unblock_by_func(item,
                (gpointer)on_auto_record_toggled, nullptr);
            tfl_update_check_label(GTK_MENU_ITEM(item));
            fprintf(stderr, "[tfl] Auto-record consent declined — not enabled\n");
            return;
        }

        // Consent accepted — persist the flag so it never shows again.
        g_config.auto_record_consent_seen = true;
        save_consent_seen(g_config, true);
        fprintf(stderr, "[tfl] Auto-record consent accepted\n");
    }

    tfl_update_check_label(GTK_MENU_ITEM(item));

    g_config.auto_record = enabled;
    save_auto_record(g_config, enabled);

    if (g_auto_record_callback) {
        AutoRecordCallback cb = g_auto_record_callback;
        CefPostTask(TID_UI, new CefLambdaTask([cb, enabled]() {
            cb(enabled);
        }));
    }
}

static void on_speaker_identification_toggled(GtkCheckMenuItem* item, gpointer) {
    bool enabled = gtk_check_menu_item_get_active(item);
    fprintf(stderr, "[tfl] Speaker identification toggled: %s\n", enabled ? "on" : "off");
    tfl_update_check_label(GTK_MENU_ITEM(item));

    g_config.speaker_identification = enabled;
    save_speaker_identification(g_config, enabled);

    if (g_speaker_id_callback) {
        SpeakerIdentificationCallback cb = g_speaker_id_callback;
        CefPostTask(TID_UI, new CefLambdaTask([cb, enabled]() {
            cb(enabled);
        }));
    }
}

static void on_recordings_activate(GtkMenuItem*, gpointer) {
    fprintf(stderr, "[tfl] Recordings menu activated\n");
    if (g_recordings_callback) {
        RecordingsCallback cb = g_recordings_callback;
        CefPostTask(TID_UI, new CefLambdaTask([cb]() {
            cb();
        }));
    }
}

void tray_init(CefRefPtr<CefBrowser> browser, CefRefPtr<CefWindow> window,
               const TflConfig& config, const std::vector<std::string>& themes,
               ThemeChangeCallback on_theme_change,
               RestartCallback on_restart,
               AutoRecordCallback on_auto_record,
               SpeakerIdentificationCallback on_speaker_identification,
               RecordingsCallback on_recordings) {
    g_browser = browser;
    g_window = window;
    g_config = config;
    g_theme_callback = std::move(on_theme_change);
    g_restart_callback = std::move(on_restart);
    g_auto_record_callback = std::move(on_auto_record);
    g_speaker_id_callback = std::move(on_speaker_identification);
    g_recordings_callback = std::move(on_recordings);

    // Find the source SVG icon
    char exe_path[4096];
    std::string icon_svg_path;
    ssize_t len = readlink("/proc/self/exe", exe_path, sizeof(exe_path) - 1);
    if (len > 0) {
        exe_path[len] = '\0';
        std::string exe_dir = std::filesystem::path(exe_path).parent_path().string();
        for (const auto& candidate : {
            exe_dir + "/tfl.svg",
            exe_dir + "/../data/tfl.svg",
            exe_dir + "/../share/icons/tfl.svg",
            std::string("/usr/share/icons/hicolor/scalable/apps/tfl.svg"),
        }) {
            if (std::filesystem::exists(candidate)) {
                icon_svg_path = std::filesystem::canonical(candidate).string();
                break;
            }
        }
    }

    if (icon_svg_path.empty()) {
        g_indicator = app_indicator_new(
            "tfl-teams-for-linux", "teams-for-linux",
            APP_INDICATOR_CATEGORY_COMMUNICATIONS);
    } else {
        const char* home = std::getenv("HOME");
        const char* xdg_cache = std::getenv("XDG_CACHE_HOME");
        std::string cache_dir = (xdg_cache && xdg_cache[0])
            ? std::string(xdg_cache) + "/tfl"
            : std::string(home ? home : "/tmp") + "/.cache/tfl";

        std::string theme_base = cache_dir + "/tray-icons";
        std::string scalable_dir = theme_base + "/hicolor/scalable/apps";
        std::filesystem::create_directories(scalable_dir);

        std::string dest_svg = scalable_dir + "/tfl.svg";
        std::filesystem::copy_file(icon_svg_path, dest_svg,
            std::filesystem::copy_options::overwrite_existing);

        std::string index_path = theme_base + "/hicolor/index.theme";
        std::ofstream index(index_path);
        if (index.is_open()) {
            index << "[Icon Theme]\n"
                  << "Name=tfl\n"
                  << "Comment=TFL tray icons\n"
                  << "Directories=scalable/apps\n"
                  << "\n"
                  << "[scalable/apps]\n"
                  << "Size=48\n"
                  << "MinSize=16\n"
                  << "MaxSize=256\n"
                  << "Type=Scalable\n"
                  << "Context=Applications\n";
        }

        g_indicator = app_indicator_new(
            "tfl-teams-for-linux", "tfl",
            APP_INDICATOR_CATEGORY_COMMUNICATIONS);
        app_indicator_set_icon_theme_path(g_indicator, theme_base.c_str());
    }

    g_object_ref_sink(g_indicator);
    app_indicator_set_status(g_indicator, APP_INDICATOR_STATUS_ACTIVE);
    app_indicator_set_title(g_indicator, "Teams Lite for Linux");

    g_menu = gtk_menu_new();

    // Show
    GtkWidget* show_item = gtk_menu_item_new_with_label("Show");
    g_signal_connect(show_item, "activate", G_CALLBACK(on_show_activate), nullptr);
    gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), show_item);

    // Separator
    gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), gtk_separator_menu_item_new());

    // Themes submenu
    if (!themes.empty()) {
        GtkWidget* themes_item = gtk_menu_item_new_with_label("Themes");
        GtkWidget* themes_menu = gtk_menu_new();

        GSList* group = nullptr;

        // "Default" option (theme = none)
        // We need stable strings for the callback data — use static storage
        static std::string s_none = "none";
        GtkWidget* default_item = gtk_radio_menu_item_new_with_label(group, "Default");
        group = gtk_radio_menu_item_get_group(GTK_RADIO_MENU_ITEM(default_item));
        if (config.theme == "none" || config.theme.empty()) {
            gtk_check_menu_item_set_active(GTK_CHECK_MENU_ITEM(default_item), TRUE);
        }
        char* none_name = g_strdup("none");
        g_signal_connect_data(default_item, "toggled", G_CALLBACK(on_theme_activate),
            none_name, (GClosureNotify)g_free, (GConnectFlags)0);
        gtk_menu_shell_append(GTK_MENU_SHELL(themes_menu), default_item);

        // Separator in themes submenu
        gtk_menu_shell_append(GTK_MENU_SHELL(themes_menu), gtk_separator_menu_item_new());

        // Theme entries — store names in a static vector for stable pointers
        static std::vector<std::string> s_theme_names;
        s_theme_names = themes;

        for (size_t i = 0; i < s_theme_names.size(); i++) {
            // Make display name: "yaru-dark" -> "Yaru Dark"
            std::string display = s_theme_names[i];
            bool capitalize = true;
            for (size_t j = 0; j < display.size(); j++) {
                if (display[j] == '-') {
                    display[j] = ' ';
                    capitalize = true;
                } else if (capitalize) {
                    display[j] = toupper(display[j]);
                    capitalize = false;
                }
            }

            GtkWidget* item = gtk_radio_menu_item_new_with_label(group, display.c_str());
            group = gtk_radio_menu_item_get_group(GTK_RADIO_MENU_ITEM(item));

            if (config.theme == s_theme_names[i]) {
                gtk_check_menu_item_set_active(GTK_CHECK_MENU_ITEM(item), TRUE);
            }

            char* name = g_strdup(s_theme_names[i].c_str());
            g_signal_connect_data(item, "toggled", G_CALLBACK(on_theme_activate),
                name, (GClosureNotify)g_free, (GConnectFlags)0);
            gtk_menu_shell_append(GTK_MENU_SHELL(themes_menu), item);
        }

        gtk_menu_item_set_submenu(GTK_MENU_ITEM(themes_item), themes_menu);
        gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), themes_item);

        // Separator
        gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), gtk_separator_menu_item_new());
    }

    // VAAPI toggle
    GtkWidget* vaapi_item = tfl_check_item("Hardware Video Decode", config.vaapi);
    g_signal_connect(vaapi_item, "toggled", G_CALLBACK(on_vaapi_toggled), nullptr);
    gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), vaapi_item);

    // Screen share audio toggle
    GtkWidget* ssa_item = tfl_check_item("Screen Share Audio", config.screen_share_audio);
    g_signal_connect(ssa_item, "toggled", G_CALLBACK(on_screen_share_audio_toggled), nullptr);
    gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), ssa_item);

    // Separator before recording section
    gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), gtk_separator_menu_item_new());

    // Auto-record toggle
    GtkWidget* ar_item = tfl_check_item("Auto-record calls", config.auto_record);
    g_signal_connect(ar_item, "toggled", G_CALLBACK(on_auto_record_toggled), nullptr);
    gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), ar_item);

    // Speaker identification toggle
    GtkWidget* si_item = tfl_check_item("Speaker identification", config.speaker_identification);
    g_signal_connect(si_item, "toggled", G_CALLBACK(on_speaker_identification_toggled), nullptr);
    gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), si_item);

    // Recordings menu item (open history dialog)
    GtkWidget* rec_item = gtk_menu_item_new_with_label("Recordings");
    g_signal_connect(rec_item, "activate", G_CALLBACK(on_recordings_activate), nullptr);
    gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), rec_item);

    // Separator
    gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), gtk_separator_menu_item_new());

    // Quit
    GtkWidget* quit_item = gtk_menu_item_new_with_label("Quit");
    g_signal_connect(quit_item, "activate", G_CALLBACK(on_quit_activate), nullptr);
    gtk_menu_shell_append(GTK_MENU_SHELL(g_menu), quit_item);

    gtk_widget_show_all(g_menu);
    app_indicator_set_menu(g_indicator, GTK_MENU(g_menu));

    fprintf(stderr, "[tfl] Tray initialized (themes: %zu available)\n", themes.size());
}

void tray_set_tooltip(const std::string& text) {
    if (g_indicator) {
        app_indicator_set_title(g_indicator, text.c_str());
    }
}

bool tray_quit_requested() {
    return g_quit_requested;
}

void tray_request_quit() {
    g_quit_requested = true;
    CefRefPtr<CefWindow> win = g_window;
    if (win) {
        CefPostTask(TID_UI, new CefLambdaTask([win]() {
            win->Close();
        }));
    }
}

void tray_shutdown() {
    if (g_indicator) {
        g_object_unref(g_indicator);
        g_indicator = nullptr;
    }
    if (g_menu) {
        gtk_widget_destroy(g_menu);
        g_menu = nullptr;
    }
    g_browser = nullptr;
    g_window = nullptr;
    g_theme_callback = nullptr;
    g_restart_callback = nullptr;
    g_auto_record_callback = nullptr;
    g_speaker_id_callback = nullptr;
    g_recordings_callback = nullptr;
    fprintf(stderr, "[tfl] Tray shutdown\n");
}
