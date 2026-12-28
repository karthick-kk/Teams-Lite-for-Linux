#pragma once

#include "include/cef_browser.h"
#include "include/views/cef_browser_view.h"
#include "include/views/cef_browser_view_delegate.h"
#include "include/views/cef_window.h"
#include "include/views/cef_window_delegate.h"
#include "config.h"
#include "client.h"
#include "tray.h"
#include <vector>
#include <string>
#include <functional>

// Window delegate — controls the app window (no tabs, no address bar)
class TflWindowDelegate : public CefWindowDelegate {
public:
    TflWindowDelegate(CefRefPtr<CefBrowserView> browser_view,
                      const TflConfig& config,
                      CefRefPtr<TflClient> client = nullptr,
                      const std::vector<std::string>& themes = {},
                      std::function<void()> on_restart = nullptr,
                      AutoRecordCallback on_auto_record = nullptr,
                      SpeakerIdentificationCallback on_speaker_identification = nullptr,
                      RecordingsCallback on_recordings = nullptr);

    // CefWindowDelegate
    void OnWindowCreated(CefRefPtr<CefWindow> window) override;
    void OnWindowDestroyed(CefRefPtr<CefWindow> window) override;
    bool CanClose(CefRefPtr<CefWindow> window) override;
    CefRect GetInitialBounds(CefRefPtr<CefWindow> window) override;
    bool IsFrameless(CefRefPtr<CefWindow> window) override { return true; }
    bool GetLinuxWindowProperties(CefRefPtr<CefWindow> window,
                                  CefLinuxWindowProperties& properties) override;

private:
    CefRefPtr<CefBrowserView> browser_view_;
    TflConfig config_;
    CefRefPtr<TflClient> client_;
    std::vector<std::string> themes_;
    std::function<void()> on_restart_;
    AutoRecordCallback on_auto_record_;
    SpeakerIdentificationCallback on_speaker_identification_;
    RecordingsCallback on_recordings_;

    IMPLEMENT_REFCOUNTING(TflWindowDelegate);
    DISALLOW_COPY_AND_ASSIGN(TflWindowDelegate);
};

// BrowserView delegate — minimal, just creates the window when the view is ready
class TflBrowserViewDelegate : public CefBrowserViewDelegate {
public:
    explicit TflBrowserViewDelegate(const TflConfig& config);

    // Called when a popup BrowserView is created (e.g. OAuth popups, or the
    // Document Picture-in-Picture meeting window). Returning false lets CEF
    // create a default CefWindow; we return true and parent the view ourselves
    // so OAuth popups get the full TFL window+tray, while the Document-PiP
    // compact window gets a lightweight frameless always-on-top window.
    bool OnPopupBrowserViewCreated(CefRefPtr<CefBrowserView> browser_view,
                                   CefRefPtr<CefBrowserView> popup_browser_view,
                                   bool is_devtools) override;

    // --- Document Picture-in-Picture ---
    // Microsoft Teams renders its compact "meeting pop-out" window via the
    // Document Picture-in-Picture API (documentPictureInPicture.requestWindow()).
    // CEF surfaces that as a popup with disposition CEF_WOD_NEW_PICTURE_IN_PICTURE
    // and creates a default window for it; these hooks configure that window.
    // Returning true makes the PiP window frameless (Teams' content supplies its
    // own drag regions and controls).
    bool UseFramelessWindowForPictureInPicture(
        CefRefPtr<CefBrowserView> browser_view) override { return true; }

    // Let Teams move/resize the compact window via JS (moveTo/resizeTo) without
    // requiring a fresh user gesture — the PiP window is repositioned on open.
    bool AllowMoveForPictureInPicture(
        CefRefPtr<CefBrowserView> browser_view) override { return true; }

    // Teams opens the compact window on navigation/tab-switch, not from a direct
    // user click, so allow it without user activation.
    bool AllowPictureInPictureWithoutUserActivation(
        CefRefPtr<CefBrowserView> browser_view) override { return true; }

private:
    TflConfig config_;

    IMPLEMENT_REFCOUNTING(TflBrowserViewDelegate);
    DISALLOW_COPY_AND_ASSIGN(TflBrowserViewDelegate);
};
