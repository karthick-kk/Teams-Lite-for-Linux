#include "window.h"
#include "tray.h"
#include "theme.h"
#include "notifications.h"
#include "config.h"
#include <cstdio>

// --- TflPipWindowDelegate ---
//
// Lightweight window delegate for the Document Picture-in-Picture compact
// meeting window. Unlike TflWindowDelegate it does NOT init the system tray
// (the tray is global and must belong to the main window only — re-initializing
// it for a popup clobbers the main window's tray, and OnWindowDestroyed would
// then shut the tray down). It is always-on-top, frameless, and remembers no
// window state. Closing it just hides/destroys the PiP window.
class TflPipWindowDelegate : public CefWindowDelegate {
public:
    explicit TflPipWindowDelegate(CefRefPtr<CefBrowserView> browser_view)
        : browser_view_(browser_view) {}

    void OnWindowCreated(CefRefPtr<CefWindow> window) override {
        window->AddChildView(browser_view_);
        // Compact, always-on-top floating window — the Teams PiP content
        // provides its own controls and drag regions.
        window->SetAlwaysOnTop(true);
        window->Show();
        browser_view_->RequestFocus();
        fprintf(stderr, "[tfl] Picture-in-Picture window created\n");
    }

    void OnWindowDestroyed(CefRefPtr<CefWindow> window) override {
        browser_view_ = nullptr;
        fprintf(stderr, "[tfl] Picture-in-Picture window destroyed\n");
    }

    bool CanClose(CefRefPtr<CefWindow> window) override { return true; }

    bool IsFrameless(CefRefPtr<CefWindow> window) override { return true; }

    CefRect GetInitialBounds(CefRefPtr<CefWindow> window) override {
        // Default compact size; Teams will resize via JS (AllowMoveForPictureInPicture).
        return CefRect(0, 0, 400, 300);
    }

    bool GetLinuxWindowProperties(CefRefPtr<CefWindow> window,
                                  CefLinuxWindowProperties& properties) override {
        // Distinct app id so the compositor treats the PiP window as its own
        // surface (always-on-top, no taskbar grouping confusion with main).
        CefString(&properties.wayland_app_id) = "tfl-pip";
        CefString(&properties.wm_class_class) = "tfl-pip";
        CefString(&properties.wm_class_name) = "tfl-pip";
        return true;
    }

private:
    CefRefPtr<CefBrowserView> browser_view_;

    IMPLEMENT_REFCOUNTING(TflPipWindowDelegate);
    DISALLOW_COPY_AND_ASSIGN(TflPipWindowDelegate);
};

// --- TflWindowDelegate ---

TflWindowDelegate::TflWindowDelegate(CefRefPtr<CefBrowserView> browser_view,
                                     const TflConfig& config,
                                     CefRefPtr<TflClient> client,
                                     const std::vector<std::string>& themes,
                                     std::function<void()> on_restart,
                                     AutoRecordCallback on_auto_record,
                                     SpeakerIdentificationCallback on_speaker_identification,
                                     RecordingsCallback on_recordings)
    : browser_view_(browser_view), config_(config), client_(client),
      themes_(themes), on_restart_(std::move(on_restart)),
      on_auto_record_(std::move(on_auto_record)),
      on_speaker_identification_(std::move(on_speaker_identification)),
      on_recordings_(std::move(on_recordings)) {}

void TflWindowDelegate::OnWindowCreated(CefRefPtr<CefWindow> window) {
    window->AddChildView(browser_view_);
    window->Show();
    browser_view_->RequestFocus();

    // Init tray after browser is ready
    CefRefPtr<CefBrowser> browser = browser_view_->GetBrowser();
    if (browser) {
        CefRefPtr<TflClient> cl = client_;
        auto restart_cb = on_restart_;
        tray_init(browser, window, config_, themes_,
            [cl](const std::string& theme_name) {
                if (cl) cl->ApplyTheme(theme_name);
            },
            restart_cb,
            on_auto_record_,
            on_speaker_identification_,
            on_recordings_);
    }

    // Re-show window when notification is clicked
    CefRefPtr<CefWindow> win = window;
    notifications_set_click_handler([win]() {
        if (win) {
            win->Show();
            win->Activate();
        }
    });

    fprintf(stderr, "[tfl] Window created\n");
}

void TflWindowDelegate::OnWindowDestroyed(CefRefPtr<CefWindow> window) {
    tray_shutdown();
    notifications_set_click_handler(nullptr);
    browser_view_ = nullptr;
    client_ = nullptr;
    fprintf(stderr, "[tfl] Window destroyed\n");
}

bool TflWindowDelegate::CanClose(CefRefPtr<CefWindow> window) {
    if (tray_quit_requested()) {
        CefRect bounds = window->GetBounds();
        save_window_state(config_, bounds.x, bounds.y, bounds.width, bounds.height);
        return true;
    }

    // Close-to-tray: hide window instead of quitting
    if (config_.close_to_tray) {
        window->Hide();
        return false;
    }

    CefRect bounds = window->GetBounds();
    save_window_state(config_, bounds.x, bounds.y, bounds.width, bounds.height);
    tray_shutdown();
    return true;
}

CefRect TflWindowDelegate::GetInitialBounds(CefRefPtr<CefWindow> window) {
    if (config_.x >= 0 && config_.y >= 0) {
        return CefRect(config_.x, config_.y, config_.width, config_.height);
    }
    return CefRect(0, 0, config_.width, config_.height);
}

bool TflWindowDelegate::GetLinuxWindowProperties(
    CefRefPtr<CefWindow> window,
    CefLinuxWindowProperties& properties) {
    CefString(&properties.wayland_app_id) = "tfl";
    CefString(&properties.wm_class_class) = "tfl";
    CefString(&properties.wm_class_name) = "tfl";
    return true;
}

// --- TflBrowserViewDelegate ---

TflBrowserViewDelegate::TflBrowserViewDelegate(const TflConfig& config)
    : config_(config) {}

bool TflBrowserViewDelegate::OnPopupBrowserViewCreated(
    CefRefPtr<CefBrowserView> browser_view,
    CefRefPtr<CefBrowserView> popup_browser_view,
    bool is_devtools) {
    if (is_devtools) {
        // DevTools — default window is fine.
        return false;
    }

    // Distinguish the Document Picture-in-Picture compact meeting window from
    // an OAuth/login popup. The PiP window loads about:blank (Teams populates
    // it by moving DOM nodes in); OAuth popups navigate to a login URL. By the
    // time this callback runs the popup browser exists, so inspect its URL.
    bool is_pip = false;
    if (popup_browser_view) {
        CefRefPtr<CefBrowser> popup_browser = popup_browser_view->GetBrowser();
        if (popup_browser) {
            CefRefPtr<CefFrame> main = popup_browser->GetMainFrame();
            if (main) {
                std::string url = main->GetURL().ToString();
                is_pip = (url == "about:blank" || url.empty());
            }
        }
    }

    if (is_pip) {
        // Compact, frameless, always-on-top, no tray.
        CefWindow::CreateTopLevelWindow(
            new TflPipWindowDelegate(popup_browser_view));
    } else {
        // OAuth / login popups — full TFL window with tray.
        CefWindow::CreateTopLevelWindow(
            new TflWindowDelegate(popup_browser_view, config_));
    }
    return true;
}
