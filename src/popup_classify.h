#pragma once

// Pure-logic popup classification for TflClient::OnBeforePopup.
//
// Kept CEF-free (only <string>) so it can be unit-tested by
// tests/popup-classify-test.cc without linking CEF. The CEF-specific knowledge
// (which disposition value means "document picture-in-picture") lives in
// client.cc, which passes a plain bool here.
//
// Background: Microsoft Teams renders its compact "meeting pop-out" window via
// the Document Picture-in-Picture API (documentPictureInPicture.requestWindow()).
// In CEF that surfaces as a popup with disposition CEF_WOD_NEW_PICTURE_IN_PICTURE
// whose URL is about:blank. Before this logic existed, OnBeforePopup treated
// about:blank as a non-Teams URL, handed it to xdg-open, and cancelled the
// popup — so navigating away from an active meeting made the meeting view
// vanish while call audio kept playing. classify_popup() ensures the PiP popup
// (and OAuth popups) are kept in-app.

#include <string>

namespace tfl {

enum class PopupAction {
    AllowInApp,    // let CEF create the popup inside TFL
    OpenExternal,  // hand to the system browser and cancel
};

// Classify a popup request.
//   is_document_pip  — true when the opener requested a Document
//                      Picture-in-Picture window (CEF_WOD_NEW_PICTURE_IN_PICTURE).
//   target_url       — the popup's target URL.
//   teams_domain     — true when target_url is a Microsoft/Teams origin
//                      (OAuth/login/Teams), computed by is_teams_domain().
inline PopupAction classify_popup(bool is_document_pip,
                                  const std::string& target_url,
                                  bool teams_domain) {
    if (is_document_pip) {
        return PopupAction::AllowInApp;
    }
    // The Document-PiP window loads about:blank (Teams moves its call controls
    // into it). about:blank is not a Teams domain, so without this check it
    // would be routed to the system browser and the popup cancelled. This also
    // covers CEF builds that don't surface the dedicated disposition.
    if (target_url == "about:blank" || target_url.empty()) {
        return PopupAction::AllowInApp;
    }
    if (teams_domain) {
        return PopupAction::AllowInApp;
    }
    return PopupAction::OpenExternal;
}

}  // namespace tfl
