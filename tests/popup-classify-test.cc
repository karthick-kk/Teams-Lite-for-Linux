// Regression test for popup classification in OnBeforePopup.
//
// Builds standalone (no CEF linkage):
//   g++ -std=c++20 -Isrc tests/popup-classify-test.cc -o /tmp/popup-classify-test
//
// Guards the bug where the Document Picture-in-Picture compact meeting window
// (disposition CEF_WOD_NEW_PICTURE_IN_PICTURE, URL about:blank) was treated as
// an external link, handed to xdg-open, and cancelled — causing the Teams
// meeting view to vanish while call audio kept playing. See popup_classify.h.

#include "popup_classify.h"
#include <cassert>
#include <cstdio>
#include <string>

using namespace tfl;

static int failures = 0;

static void check(const char* name, PopupAction got, PopupAction want) {
    if (got != want) {
        fprintf(stderr, "FAIL %s: got %d, want %d\n", name,
                static_cast<int>(got), static_cast<int>(want));
        ++failures;
    } else {
        fprintf(stderr, "ok   %s\n", name);
    }
}

int main() {
    // The bug: Document-PiP must be allowed in-app.
    check("doc-pip about:blank",
          classify_popup(true, "about:blank", false),
          PopupAction::AllowInApp);

    // Document-PiP even if the URL is something unexpected — disposition wins.
    check("doc-pip odd url",
          classify_popup(true, "https://example.com/", false),
          PopupAction::AllowInApp);

    // Fallback path: about:blank without the dedicated disposition (older CEF).
    check("about:blank no disposition",
          classify_popup(false, "about:blank", false),
          PopupAction::AllowInApp);

    // Empty URL: same as about:blank (popup with no committed navigation yet).
    check("empty url",
          classify_popup(false, "", false),
          PopupAction::AllowInApp);

    // OAuth/login popups on Teams domains stay in-app.
    check("oauth login",
          classify_popup(false, "https://login.microsoftonline.com/oauth", true),
          PopupAction::AllowInApp);
    check("teams domain",
          classify_popup(false, "https://teams.microsoft.com/v2/", true),
          PopupAction::AllowInApp);

    // Genuinely external links go to the system browser.
    check("external https",
          classify_popup(false, "https://example.com/", false),
          PopupAction::OpenExternal);
    check("external http",
          classify_popup(false, "http://example.com/", false),
          PopupAction::OpenExternal);

    if (failures) {
        fprintf(stderr, "\n%d test(s) FAILED\n", failures);
        return 1;
    }
    fprintf(stderr, "\nall popup-classify tests passed\n");
    return 0;
}
