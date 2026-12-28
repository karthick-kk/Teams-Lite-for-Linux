#include "client.h"
#include "tray.h"
#include "idle.h"
#include "notifications.h"
#include "theme.h"
#include "sidecar.h"
#include "popup_classify.h"
#include "injected/call-detector.h"
#include "injected/overlay.h"
#include "injected/history.h"
#include "injected/settings.h"
#include "include/cef_app.h"
#include "include/cef_urlrequest.h"
#include "include/cef_parser.h"
#include "include/views/cef_browser_view.h"
#include <cstdio>
#include <cstdlib>
#include <fstream>
#include <sstream>
#include <vector>
#include <unistd.h>
#include <sys/wait.h>
#include <filesystem>
#include "include/wrapper/cef_message_router.h"
#include "injected/sidecar-ipc.h"

// Extract hostname from URL (e.g. "https://foo.bar.com/path?q=1" -> "foo.bar.com")
static std::string get_hostname(const std::string& url) {
    auto scheme_end = url.find("://");
    if (scheme_end == std::string::npos) return "";
    auto host_start = scheme_end + 3;
    auto host_end = url.find_first_of(":/?#", host_start);
    if (host_end == std::string::npos) host_end = url.size();
    return url.substr(host_start, host_end - host_start);
}

static bool ends_with(const std::string& str, const std::string& suffix) {
    if (suffix.size() > str.size()) return false;
    return str.compare(str.size() - suffix.size(), suffix.size(), suffix) == 0;
}

// Safely open URL in default browser without shell injection
static void open_url_external(const std::string& url) {
    pid_t pid = fork();
    if (pid == 0) {
        // Child process — close inherited file descriptors and exec
        setsid();
        int maxfd = static_cast<int>(sysconf(_SC_OPEN_MAX));
        if (maxfd < 0) maxfd = 256;
        for (int fd = 3; fd < maxfd; ++fd) close(fd);
        execlp("xdg-open", "xdg-open", url.c_str(), nullptr);
        _exit(1);  // exec failed
    }
    // Parent: reap child to avoid zombies
    int status;
    waitpid(pid, &status, WNOHANG);
}

// Escape string for use in JavaScript single-quoted string
static std::string escape_for_js_string(const std::string& s) {
    std::string escaped;
    for (char c : s) {
        if (c == '\\') escaped += "\\\\";
        else if (c == '\'') escaped += "\\'";
        else if (c == '\n') escaped += "\\n";
        else if (c == '\r') escaped += "\\r";
        else if (c == '\t') escaped += "\\t";
        else escaped += c;
    }
    return escaped;
}

static bool domain_matches(const std::string& host, const std::string& domain) {
    return host == domain || ends_with(host, "." + domain);
}

static bool is_teams_domain(const std::string& url) {
    std::string host = get_hostname(url);
    return domain_matches(host, "teams.cloud.microsoft") ||
           domain_matches(host, "teams.microsoft.com") ||
           domain_matches(host, "teams.live.com") ||
           domain_matches(host, "teams.cdn.office.net") ||
           domain_matches(host, ".office.com") ||
           domain_matches(host, "login.microsoftonline.com") ||
           domain_matches(host, "login.live.com") ||
           domain_matches(host, "login.microsoft.com") ||
           domain_matches(host, "microsoftonline.com") ||
           domain_matches(host, ".msftauth.net") ||
           domain_matches(host, ".msauth.net") ||
           domain_matches(host, ".microsoft.com") ||
           domain_matches(host, ".live.com") ||
           domain_matches(host, ".office365.com") ||
           domain_matches(host, ".sharepoint.com") ||
           domain_matches(host, ".onmicrosoft.com");
}

// Outcome of classifying a popup request in OnBeforePopup.
// (Definition lives in popup_classify.h so it can be unit-tested without CEF.)
using tfl::PopupAction;

// Classify a popup by disposition + target URL. Thin CEF-aware wrapper around
// the pure tfl::classify_popup in popup_classify.h: translates the CEF
// disposition enum into the bool the pure function expects.
//
// - Document Picture-in-Picture: disposition CEF_WOD_NEW_PICTURE_IN_PICTURE.
//   Microsoft Teams renders its compact "meeting pop-out" here; the window
//   loads about:blank and Teams moves its call controls into it. This must be
//   allowed in-app — cancelling it (the old behavior, because about:blank
//   fails is_teams_domain) makes the meeting view vanish while call audio
//   continues in the main page.
// - about:blank opened by a Teams page: treated as PiP too (the disposition
//   is the primary signal, but about:blank is a safe fallback for CEF builds
//   that don't surface the dedicated disposition).
// - Teams-domain popups (OAuth/login): allowed in-app.
// - Everything else: opened in the default browser.
inline PopupAction classify_popup(cef_window_open_disposition_t disposition,
                                  const std::string& target_url) {
    bool is_document_pip = (disposition == CEF_WOD_NEW_PICTURE_IN_PICTURE);
    return tfl::classify_popup(is_document_pip, target_url, is_teams_domain(target_url));
}

// Handler for JS->C++ notification messages via cefQuery
class NotificationHandler : public CefMessageRouterBrowserSide::Handler {
public:
    bool OnQuery(CefRefPtr<CefBrowser> browser,
                 CefRefPtr<CefFrame> frame,
                 int64_t query_id,
                 const CefString& request,
                 bool persistent,
                 CefRefPtr<Callback> callback) override {
        std::string req = request.ToString();
        
        // Parse simple JSON: {"type":"notification","title":"...","body":"..."}
        if (req.find("\"type\":\"notification\"") == std::string::npos) {
            return false;  // not our message
        }
        
        auto extract = [&req](const std::string& key) -> std::string {
            std::string search = "\"" + key + "\":\"";
            auto pos = req.find(search);
            if (pos == std::string::npos) return "";
            pos += search.size();
            size_t end = pos;
            while (end < req.size()) {
                if (req[end] == '\\' && end + 1 < req.size()) {
                    end += 2;
                    continue;
                }
                if (req[end] == '"') break;
                ++end;
            }
            if (end >= req.size()) return "";
            std::string val = req.substr(pos, end - pos);
            // Unescape basic JSON escapes
            std::string result;
            for (size_t i = 0; i < val.size(); i++) {
                if (val[i] == '\\' && i + 1 < val.size()) {
                    char next = val[i + 1];
                    if (next == 'n') { result += '\n'; i++; }
                    else if (next == 'r') { result += '\r'; i++; }
                    else if (next == 't') { result += '\t'; i++; }
                    else if (next == '"') { result += '"'; i++; }
                    else if (next == '\\') { result += '\\'; i++; }
                    else result += val[i];
                } else {
                    result += val[i];
                }
            }
            return result;
        };
        
        std::string title = extract("title");
        std::string body = extract("body");
        
        // Truncate long messages
        const size_t max_body = 100;
        if (body.size() > max_body) {
            body = body.substr(0, max_body - 3) + "...";
        }
        
        // If body is empty, use title as body (some notifications are title-only)
        if (body.empty() && !title.empty()) {
            body = title;
            title = "Microsoft Teams";
        }
        
        if (!title.empty()) {
            notifications_show(title, body);
            fprintf(stderr, "[tfl] Rich notification: %s: %s\n", title.c_str(), body.c_str());
        }
        
        callback->Success("");
        return true;
    }
};

static NotificationHandler g_notification_handler;

// Handler for JS->C++ sidecar port requests via cefQuery
class SidecarPortHandler : public CefMessageRouterBrowserSide::Handler {
public:
    bool OnQuery(CefRefPtr<CefBrowser> browser,
                 CefRefPtr<CefFrame> frame,
                 int64_t query_id,
                 const CefString& request,
                 bool persistent,
                 CefRefPtr<Callback> callback) override {
        std::string req = request.ToString();

        if (req.find("\"type\":\"sidecar_port\"") == std::string::npos) {
            return false;  // not our message
        }

        int port = sidecar_get_port();
        if (port > 0) {
            callback->Success("{\"port\":" + std::to_string(port) + "}");
        } else {
            callback->Failure(1, "Sidecar not running");
        }
        return true;
    }
};

static SidecarPortHandler g_sidecar_port_handler;

// --- Sidecar proxy: bridges page JS → sidecar HTTP via CefURLRequest ---
//
// Teams' meta-tag CSP blocks page-level fetch()/EventSource to 127.0.0.1.
// cefQuery is an IPC channel — CSP cannot touch it — so all sidecar HTTP
// from injected JS flows through this handler instead.
//
// JS calls:  window.cefQuery({request: JSON.stringify({
//                type: "sidecar_proxy", method: "GET"|"POST"|"DELETE",
//                path: "/record/status", body: "..."  // optional, for POST
//            })})
// Reply:     callback->Success(JSON.stringify({status: 200, body: <raw JSON>}))

// One-shot URL request client that accumulates the response body and
// delivers it back to the cefQuery callback.  CefURLRequest callbacks fire
// on the same thread that called Create() (browser-process UI thread per
// CEF docs), so we can invoke the callback directly.
class SidecarProxyRequestClient : public CefURLRequestClient {
public:
    SidecarProxyRequestClient(
        CefRefPtr<CefMessageRouterBrowserSide::Callback> callback)
        : callback_(callback) {}

    void OnRequestComplete(CefRefPtr<CefURLRequest> request) override {
        int status = 0;
        auto resp = request->GetResponse();
        if (resp) status = resp->GetStatus();

        // Build reply JSON: {"status":N,"body":<raw-sidecar-json-or-string>}
        // If the sidecar body is valid JSON, embed it directly; otherwise
        // wrap as a JSON string so the JS side always gets .body as data.
        std::string body = body_;
        std::string reply;
        if (!body.empty()) {
            auto parsed = CefParseJSON(body, JSON_PARSER_RFC);
            if (parsed) {
                // Body is valid JSON — embed directly
                reply = "{\"status\":" + std::to_string(status) +
                        ",\"body\":" + body + "}";
            } else {
                // Not valid JSON — escape and wrap as string
                reply = "{\"status\":" + std::to_string(status) +
                        ",\"body\":" + escape_json_string(body) + "}";
            }
        } else {
            reply = "{\"status\":" + std::to_string(status) +
                    ",\"body\":null}";
        }
        callback_->Success(reply);
        callback_ = nullptr;  // release
    }

    void OnUploadProgress(CefRefPtr<CefURLRequest> request,
                          int64_t current, int64_t total) override {}

    void OnDownloadProgress(CefRefPtr<CefURLRequest> request,
                            int64_t current, int64_t total) override {}

    void OnDownloadData(CefRefPtr<CefURLRequest> request,
                        const void* data, size_t data_length) override {
        body_.append(static_cast<const char*>(data), data_length);
    }

    bool GetAuthCredentials(bool isProxy, const CefString& host,
                            int port, const CefString& realm,
                            const CefString& scheme,
                            CefRefPtr<CefAuthCallback> callback) override {
        return false;  // no auth needed for localhost
    }

private:
    // Minimal JSON string escaper (no external dependency)
    static std::string escape_json_string(const std::string& s) {
        std::string out = "\"";
        for (char c : s) {
            switch (c) {
                case '"':  out += "\\\""; break;
                case '\\': out += "\\\\"; break;
                case '\n': out += "\\n";  break;
                case '\r': out += "\\r";  break;
                case '\t': out += "\\t";  break;
                default:
                    if ((unsigned char)c < 0x20) {
                        char buf[8];
                        snprintf(buf, sizeof(buf), "\\u%04x", (unsigned char)c);
                        out += buf;
                    } else {
                        out += c;
                    }
            }
        }
        out += "\"";
        return out;
    }

    CefRefPtr<CefMessageRouterBrowserSide::Callback> callback_;
    std::string body_;

    IMPLEMENT_REFCOUNTING(SidecarProxyRequestClient);
    DISALLOW_COPY_AND_ASSIGN(SidecarProxyRequestClient);
};

// cefQuery handler: parses the sidecar_proxy request, builds a CefURLRequest,
// and dispatches it to the sidecar on 127.0.0.1.
class SidecarProxyHandler : public CefMessageRouterBrowserSide::Handler {
public:
    bool OnQuery(CefRefPtr<CefBrowser> browser,
                 CefRefPtr<CefFrame> frame,
                 int64_t query_id,
                 const CefString& request,
                 bool persistent,
                 CefRefPtr<Callback> callback) override {
        std::string req = request.ToString();

        if (req.find("\"type\":\"sidecar_proxy\"") == std::string::npos)
            return false;  // not our message

        int port = sidecar_get_port();
        if (port <= 0) {
            callback->Failure(2, "Sidecar not running");
            return true;
        }

        // Parse the JSON request manually with CefParseJSON
        auto root = CefParseJSON(req, JSON_PARSER_RFC);
        if (!root || root->GetType() != VTYPE_DICTIONARY) {
            callback->Failure(3, "Invalid proxy request JSON");
            return true;
        }
        auto dict = root->GetDictionary();
        std::string method = dict->GetString("method").ToString();
        std::string path = dict->GetString("path").ToString();
        CefString body_str = dict->GetString("body");

        if (method.empty()) method = "GET";
        if (path.empty()) {
            callback->Failure(4, "Missing path");
            return true;
        }

        std::string url = "http://127.0.0.1:" + std::to_string(port) + path;

        // Build the CefRequest
        auto cef_req = CefRequest::Create();
        cef_req->SetURL(url);
        cef_req->SetMethod(method);

        // POST body
        if (method == "POST" || method == "PUT") {
            std::string body = body_str.ToString();
            if (!body.empty()) {
                cef_req->SetHeaderByName("Content-Type", "application/json", true);
                auto post_data = CefPostData::Create();
                auto elem = CefPostDataElement::Create();
                elem->SetToBytes(body.size(), body.c_str());
                post_data->AddElement(elem);
                cef_req->SetPostData(post_data);
            }
        }

        // Create and start the URL request.  OnQuery runs on the browser UI
        // thread, and CefURLRequestClient callbacks fire on the same thread
        // that called Create(), so callback->Success() in OnRequestComplete
        // is safe (no cross-thread hop needed).
        auto client = new SidecarProxyRequestClient(callback);
        CefURLRequest::Create(cef_req, client, nullptr);

        fprintf(stderr, "[tfl] sidecar_proxy: %s %s\n", method.c_str(), url.c_str());
        return true;
    }
};

static SidecarProxyHandler g_sidecar_proxy_handler;

TflClient::TflClient(const TflConfig& config) : config_(config) {
    CefMessageRouterConfig router_config;
    message_router_ = CefMessageRouterBrowserSide::Create(router_config);
    message_router_->AddHandler(&g_notification_handler, false);
    message_router_->AddHandler(&g_sidecar_port_handler, false);
    message_router_->AddHandler(&g_sidecar_proxy_handler, false);
}

// --- LifeSpan ---

void TflClient::OnAfterCreated(CefRefPtr<CefBrowser> browser) {
    browsers_.push_back(browser);
    fprintf(stderr, "[tfl] Browser created (total: %zu)\n", browsers_.size());
}

bool TflClient::DoClose(CefRefPtr<CefBrowser> browser) {
    if (browsers_.size() == 1) {
        is_closing_ = true;
    }
    return false;  // allow default close
}

void TflClient::OnBeforeClose(CefRefPtr<CefBrowser> browser) {
    for (auto it = browsers_.begin(); it != browsers_.end(); ++it) {
        if ((*it)->IsSame(browser)) {
            browsers_.erase(it);
            break;
        }
    }
    message_router_->OnBeforeClose(browser);
    if (browsers_.empty()) {
        CefQuitMessageLoop();
    }
}

bool TflClient::OnBeforePopup(
    CefRefPtr<CefBrowser> browser,
    CefRefPtr<CefFrame> frame,
    int popup_id,
    const CefString& target_url,
    const CefString& target_frame_name,
    CefLifeSpanHandler::WindowOpenDisposition target_disposition,
    bool user_gesture,
    const CefPopupFeatures& popupFeatures,
    CefWindowInfo& windowInfo,
    CefRefPtr<CefClient>& client,
    CefBrowserSettings& settings,
    CefRefPtr<CefDictionaryValue>& extra_info,
    bool* no_javascript_access) {

    std::string url = target_url.ToString();
    fprintf(stderr, "[tfl] OnBeforePopup: host=%s url=%s disposition=%d (gesture=%d)\n",
            get_hostname(url).c_str(), url.substr(0, 120).c_str(),
            static_cast<int>(target_disposition), user_gesture);

    // Detect Teams safelinks — extract the real URL and open externally.
    std::string host = get_hostname(url);
    if (host.find("teams.cdn.office.net") != std::string::npos &&
        url.find("safelinks") != std::string::npos) {
        // Extract url= parameter
        auto pos = url.find("url=");
        if (pos != std::string::npos) {
            pos += 4;
            auto end = url.find("&", pos);
            std::string encoded = (end != std::string::npos)
                ? url.substr(pos, end - pos) : url.substr(pos);
            // URL-decode
            std::string decoded;
            for (size_t i = 0; i < encoded.size(); i++) {
                if (encoded[i] == '%' && i + 2 < encoded.size()) {
                    int hi = 0, lo = 0;
                    if (sscanf(encoded.c_str() + i + 1, "%1x%1x", &hi, &lo) == 2) {
                        decoded += (char)((hi << 4) | lo);
                        i += 2;
                        continue;
                    }
                } else if (encoded[i] == '+') {
                    decoded += ' ';
                    continue;
                }
                decoded += encoded[i];
            }
            if (!decoded.empty()) {
                open_url_external(decoded);
                fprintf(stderr, "[tfl] Safelink opened: %s\n", decoded.c_str());
                return true;
            }
        }
    }

    // Classify the popup: Document-PiP (disposition CEF_WOD_NEW_PICTURE_IN_PICTURE,
    // or about:blank) and Teams-domain popups (OAuth/login) are allowed in-app;
    // everything else goes to the system browser.
    switch (classify_popup(target_disposition, url)) {
        case PopupAction::AllowInApp:
            return false;  // let CEF create the popup
        case PopupAction::OpenExternal:
            open_url_external(url);
            return true;  // cancel popup
    }
    return false;  // unreachable
}

// --- Context Menu ---

void TflClient::OnBeforeContextMenu(CefRefPtr<CefBrowser> browser,
                                     CefRefPtr<CefFrame> frame,
                                     CefRefPtr<CefContextMenuParams> params,
                                     CefRefPtr<CefMenuModel> model) {
    CefString misspelled = params->GetMisspelledWord();
    if (misspelled.length() > 0) {
        std::vector<CefString> suggestions;
        params->GetDictionarySuggestions(suggestions);

        model->Clear();

        if (suggestions.empty()) {
            model->AddItem(MENU_ID_NO_SPELLING_SUGGESTIONS, "No suggestions");
            model->SetEnabled(MENU_ID_NO_SPELLING_SUGGESTIONS, false);
        } else {
            for (size_t i = 0; i < suggestions.size() && i <= 4; i++) {
                model->AddItem(MENU_ID_SPELLCHECK_SUGGESTION_0 + (int)i, suggestions[i]);
            }
        }
        model->AddSeparator();
    }

    if (params->IsEditable()) {
        model->AddItem(MENU_ID_UNDO, "Undo");
        model->AddItem(MENU_ID_REDO, "Redo");
        model->AddSeparator();
        model->AddItem(MENU_ID_CUT, "Cut");
        model->AddItem(MENU_ID_COPY, "Copy");
        model->AddItem(MENU_ID_PASTE, "Paste");
        model->AddItem(MENU_ID_SELECT_ALL, "Select All");
    } else if (params->GetSelectionText().length() > 0) {
        model->AddItem(MENU_ID_COPY, "Copy");
    }
}

bool TflClient::OnContextMenuCommand(CefRefPtr<CefBrowser> browser,
                                      CefRefPtr<CefFrame> frame,
                                      CefRefPtr<CefContextMenuParams> params,
                                      int command_id,
                                      CefContextMenuHandler::EventFlags event_flags) {
    if (command_id >= MENU_ID_SPELLCHECK_SUGGESTION_0 &&
        command_id <= MENU_ID_SPELLCHECK_SUGGESTION_LAST) {
        std::vector<CefString> suggestions;
        params->GetDictionarySuggestions(suggestions);
        int idx = command_id - MENU_ID_SPELLCHECK_SUGGESTION_0;
        if (idx >= 0 && idx < (int)suggestions.size()) {
            CefString replacement = suggestions[idx];
            // Escape for JS string to prevent injection
            std::string escaped = escape_for_js_string(replacement.ToString());
            frame->ExecuteJavaScript(
                "document.execCommand('insertText', false, '" + escaped + "');",
                frame->GetURL(), 0);
        }
        return true;
    }
    return false;
}

// --- Downloads ---

bool TflClient::OnBeforeDownload(CefRefPtr<CefBrowser> browser,
                                  CefRefPtr<CefDownloadItem> download_item,
                                  const CefString& suggested_name,
                                  CefRefPtr<CefBeforeDownloadCallback> callback) {
    const char* home = std::getenv("HOME");
    std::string downloads_dir = std::string(home ? home : "/tmp") + "/Downloads";
    // Sanitize filename to prevent path traversal
    std::string safe_name = std::filesystem::path(suggested_name.ToString()).filename().string();
    if (safe_name.empty() || safe_name == "." || safe_name == "..") {
        safe_name = "download";
    }
    std::string path = downloads_dir + "/" + safe_name;

    if (std::filesystem::exists(path)) {
        auto stem = std::filesystem::path(safe_name).stem().string();
        auto ext = std::filesystem::path(safe_name).extension().string();
        int counter = 1;
        do {
            path = downloads_dir + "/" + stem + "_" + std::to_string(counter++) + ext;
        } while (std::filesystem::exists(path));
    }

    fprintf(stderr, "[tfl] Downloading: %s\n", path.c_str());
    callback->Continue(path, false);
    return true;
}

void TflClient::OnDownloadUpdated(CefRefPtr<CefBrowser> browser,
                                   CefRefPtr<CefDownloadItem> download_item,
                                   CefRefPtr<CefDownloadItemCallback> callback) {
    if (download_item->IsComplete()) {
        std::string filename = download_item->GetFullPath().ToString();
        auto slash = filename.rfind('/');
        std::string name = (slash != std::string::npos) ? filename.substr(slash + 1) : filename;
        notifications_show("Download complete", name);
        fprintf(stderr, "[tfl] Download complete: %s\n", filename.c_str());
    } else if (download_item->IsCanceled()) {
        fprintf(stderr, "[tfl] Download canceled\n");
    }
}

// --- Load ---

void TflClient::OnLoadStart(CefRefPtr<CefBrowser> browser,
                             CefRefPtr<CefFrame> frame,
                             CefLoadHandler::TransitionType transition_type) {
    if (!frame->IsMain()) return;

    std::string url = frame->GetURL().ToString();
    if (!is_teams_domain(url)) return;

    // If screen share audio is disabled, inject JS to strip audio from getDisplayMedia
    if (!config_.screen_share_audio) {
        frame->ExecuteJavaScript(
            "(function(){var o=navigator.mediaDevices.getDisplayMedia.bind(navigator.mediaDevices);"
            "navigator.mediaDevices.getDisplayMedia=async function(c){"
            "if(c)c.audio=false;var s=await o(c);"
            "s.getAudioTracks().forEach(function(t){t.stop();s.removeTrack(t);});return s;};})();",
            url, 0);
    }

    // Inject insertRule hook BEFORE Teams' JS runs — this catches all Griffel
    // CSS rules as they're inserted, rewriting brand colors inline.
    if (config_.theme != "none" && !config_.theme.empty()) {
        std::string theme_css = theme_load_css(config_.theme);
        if (!theme_css.empty()) {
            std::string hook_js = theme_get_hook_js(theme_css);
            if (!hook_js.empty()) {
                frame->ExecuteJavaScript(hook_js.c_str(), url, 0);
            }
        }
    }

    // Inject sidecar IPC helper (must run before any script that calls it)
    frame->ExecuteJavaScript(kSidecarIPCJS, url, 0);

    // Inject call detector (must run before Teams JS boots)
    if (config_.auto_record) {
        frame->ExecuteJavaScript(kCallDetectorJS, url, 0);
    }

    // Inject Notification API override to capture rich notification content
    frame->ExecuteJavaScript(R"JS(
(function() {
    if (window.__tflNotificationOverride) return;
    window.__tflNotificationOverride = true;
    
    window.Notification = function(title, options) {
        options = options || {};
        if (window.cefQuery) {
            var body = options.body || '';
            var escapeJson = function(s) {
                return s.replace(/\\/g, '\\\\')
                        .replace(/"/g, '\\"')
                        .replace(/\n/g, '\\n')
                        .replace(/\r/g, '\\r')
                        .replace(/\t/g, '\\t');
            };
            window.cefQuery({
                request: '{"type":"notification","title":"' + escapeJson(title || '') + '","body":"' + escapeJson(body) + '"}',
                onSuccess: function(r) {},
                onFailure: function(c, m) {}
            });
        }
        return {
            close: function() {},
            addEventListener: function() {},
            removeEventListener: function() {}
        };
    };
    window.Notification.permission = 'granted';
    window.Notification.requestPermission = function(cb) {
        if (cb) cb('granted');
        return Promise.resolve('granted');
    };
})();
)JS", url, 0);
}

void TflClient::OnLoadEnd(CefRefPtr<CefBrowser> browser,
                           CefRefPtr<CefFrame> frame,
                           int httpStatusCode) {
    if (!frame->IsMain()) return;

    std::string url = frame->GetURL().ToString();
    if (!is_teams_domain(url)) return;

    // Inject visibility override to prevent "Away" status when window is unfocused
    frame->ExecuteJavaScript(idle_get_visibility_override_js(), url, 0);

    // Inject theme CSS (before custom.css so user overrides win)
    if (config_.theme != "none" && !config_.theme.empty()) {
        std::string theme_css = theme_load_css(config_.theme);
        if (!theme_css.empty()) {
            frame->ExecuteJavaScript(theme_get_inject_js(theme_css).c_str(), url, 0);
            fprintf(stderr, "[tfl] Theme injected: %s\n", config_.theme.c_str());
        }
    }
    // Inject custom CSS from ~/.config/tfl/custom.css
    std::string css_path = config_.config_dir + "/custom.css";
    std::ifstream css_file(css_path);
    if (css_file.is_open()) {
        std::ostringstream ss;
        ss << css_file.rdbuf();
        std::string css = ss.str();
        if (!css.empty()) {
            // Escape for JS string
            std::string escaped;
            for (char c : css) {
                if (c == '\\') escaped += "\\\\";
                else if (c == '\'') escaped += "\\'";
                else if (c == '\n') escaped += "\\n";
                else if (c == '\r') continue;
                else escaped += c;
            }
            std::string js = "(function(){var s=document.createElement('style');"
                             "s.textContent='" + escaped + "';"
                             "document.head.appendChild(s);})();";
            frame->ExecuteJavaScript(js, url, 0);
            fprintf(stderr, "[tfl] Custom CSS injected from %s\n", css_path.c_str());
        }
    }

    // Inject sidecar IPC helper (before overlay/history)
    frame->ExecuteJavaScript(kSidecarIPCJS, url, 0);

    // Inject recording overlay (live transcript pill)
    if (config_.auto_record) {
        frame->ExecuteJavaScript(kOverlayJS, url, 0);
    }

    // Inject recording history dialog (always available; opens from tray menu)
    frame->ExecuteJavaScript(kHistoryJS, url, 0);

    // Inject settings dialog (always available; opens from pill gear button)
    frame->ExecuteJavaScript(kSettingsJS, url, 0);
}

// --- Display ---

void TflClient::OnTitleChange(CefRefPtr<CefBrowser> browser, const CefString& title) {
    std::string t = title.ToString();

    // Parse badge count from title — Teams uses "(N) Microsoft Teams"
    int badge = 0;
    if (t.size() > 2 && t[0] == '(') {
        auto close = t.find(')');
        if (close != std::string::npos && close > 1) {
            std::string num = t.substr(1, close - 1);
            try { badge = std::stoi(num); } catch (...) {}
        }
    }

    // Update tray tooltip with badge info
    std::string tooltip = "Teams Lite for Linux";
    if (badge > 0) {
        tooltip += " (" + std::to_string(badge) + " unread)";
    }
    tray_set_tooltip(tooltip);

    // Badge-based notifications disabled — rich notifications via JS override are now used

    // Set window title for GNOME titlebar
    auto views = CefBrowserView::GetForBrowser(browser);
    if (views) {
        auto window = views->GetWindow();
        if (window) {
            window->SetTitle(title);
        }
    }
}

// --- Request ---
bool TflClient::OnBeforeBrowse(CefRefPtr<CefBrowser> browser,
                               CefRefPtr<CefFrame> frame,
                               CefRefPtr<CefRequest> request,
                               bool user_gesture,
                               [[maybe_unused]] bool is_redirect) {
    if (!frame->IsMain()) return false;
    message_router_->OnBeforeBrowse(browser, frame);

    std::string url = request->GetURL().ToString();
    if (is_teams_domain(url)) return false;

    // External URL clicked by user — open in default browser
    open_url_external(url);
    fprintf(stderr, "[tfl] External link opened: %s\n", url.c_str());
    return true;  // cancel navigation in CEF
}

bool TflClient::OnResourceResponse(CefRefPtr<CefBrowser> browser,
                                   CefRefPtr<CefFrame> frame,
                                   CefRefPtr<CefRequest> request,
                                   CefRefPtr<CefResponse> response) {
    if (!frame || !frame->IsMain()) return false;

    std::string url = request->GetURL().ToString();
    if (!is_teams_domain(url)) return false;

    // Strip the Content-Security-Policy header from Teams document responses.
    // Teams ships a strict connect-src that blocks fetch() to 127.0.0.1,
    // which our injected overlay/call-detector JS needs to reach the local
    // recording sidecar.  Removing the header from the main-document
    // response is safe: it only affects the in-app JS we inject, not any
    // Teams functionality that relies on CSP for its own security.
    if (response) {
        CefString csp = response->GetHeaderByName("Content-Security-Policy");
        if (!csp.empty()) {
            response->SetHeaderByName("Content-Security-Policy", "", true);
            fprintf(stderr, "[tfl] CSP stripped from Teams response: %s\n",
                    url.c_str());
        }
    }
    return false;  // proceed normally
}

bool TflClient::OnProcessMessageReceived(CefRefPtr<CefBrowser> browser,
                                          CefRefPtr<CefFrame> frame,
                                          CefProcessId source_process,
                                          CefRefPtr<CefProcessMessage> message) {
    return message_router_->OnProcessMessageReceived(browser, frame, source_process, message);
}

bool TflClient::OnOpenURLFromTab(CefRefPtr<CefBrowser> browser,
                                 CefRefPtr<CefFrame> frame,
                                 const CefString& target_url,
                                 cef_window_open_disposition_t target_disposition,
                                 bool user_gesture) {
    std::string url = target_url.ToString();
    if (is_teams_domain(url)) return false;

    // External URL (e.g. ctrl+click, middle-click) — open in default browser
    open_url_external(url);
    fprintf(stderr, "[tfl] External link opened (tab): %s\n", url.c_str());
    return true;  // cancel navigation in CEF
}


bool TflClient::OnCertificateError(
    CefRefPtr<CefBrowser> browser,
    cef_errorcode_t cert_error,
    const CefString& request_url,
    CefRefPtr<CefSSLInfo> ssl_info,
    CefRefPtr<CefCallback> callback) {
    // Reject invalid certs by default
    fprintf(stderr, "[tfl] Certificate error for %s (code %d)\n",
            request_url.ToString().c_str(), cert_error);
    return false;
}

// --- Permission ---

bool TflClient::OnRequestMediaAccessPermission(
    CefRefPtr<CefBrowser> browser,
    CefRefPtr<CefFrame> frame,
    const CefString& requesting_url,
    uint32_t requested_permissions,
    CefRefPtr<CefMediaAccessCallback> callback) {
    // Grant all media permissions for Teams (camera, mic, screen share)
    std::string url = requesting_url.ToString();
    if (url.find("teams.cloud.microsoft") != std::string::npos ||
        url.find("teams.microsoft.com") != std::string::npos ||
        url.find("teams.live.com") != std::string::npos) {
        callback->Continue(requested_permissions);
        return true;
    }
    return false;  // deny for other origins
}

// Auto-grant permission prompts (notifications, clipboard, etc.) for Teams
bool TflClient::OnShowPermissionPrompt(
    CefRefPtr<CefBrowser> browser,
    uint64_t prompt_id,
    const CefString& requesting_origin,
    uint32_t requested_permissions,
    CefRefPtr<CefPermissionPromptCallback> callback) {
    std::string origin = requesting_origin.ToString();
    if (is_teams_domain(origin)) {
        callback->Continue(CEF_PERMISSION_RESULT_ACCEPT);
        return true;
    }
    callback->Continue(CEF_PERMISSION_RESULT_DENY);
    return true;
}

// --- JS Dialogs ---

bool TflClient::OnJSDialog(CefRefPtr<CefBrowser> browser,
                            const CefString& origin_url,
                            CefJSDialogHandler::JSDialogType dialog_type,
                            const CefString& message_text,
                            const CefString& default_prompt_text,
                            CefRefPtr<CefJSDialogCallback> callback,
                            bool& suppress_message) {
    // Suppress "save password" and other JS dialogs — auto-accept
    callback->Continue(true, CefString());
    return true;
}

bool TflClient::OnBeforeUnloadDialog(CefRefPtr<CefBrowser> browser,
                                      const CefString& message_text,
                                      bool is_reload,
                                      CefRefPtr<CefJSDialogCallback> callback) {
    // Auto-accept "leave page?" dialogs
    callback->Continue(true, CefString());
    return true;
}

// --- JS Injection (for idle monitor) ---

void TflClient::ApplyTheme(const std::string& theme_name) {
    config_.theme = theme_name;
    // Reload the page so OnLoadEnd fires fresh and injects the theme
    // into the correct JS context
    if (!browsers_.empty()) {
        auto browser = browsers_.front();
        browser->Reload();
        fprintf(stderr, "[tfl] Theme changed to '%s' — reloading\n", theme_name.c_str());
    }
}

void TflClient::InjectJS(const char* js) {
    if (!browsers_.empty()) {
        auto browser = browsers_.front();
        auto frame = browser->GetMainFrame();
        if (frame && frame->IsValid()) {
            frame->ExecuteJavaScript(js, frame->GetURL(), 0);
        }
    }
}

void TflClient::InjectRecordingJS() {
    if (browsers_.empty()) return;
    auto browser = browsers_.front();
    auto frame = browser->GetMainFrame();
    if (!frame || !frame->IsValid()) return;

    std::string url = frame->GetURL().ToString();
    // Only inject on Teams pages
    auto is_teams = [](const std::string& u) {
        return u.find("teams.microsoft.com") != std::string::npos ||
               u.find("teams.cloud.microsoft") != std::string::npos;
    };
    if (!is_teams(url)) return;

    // Call detector must run before Teams JS; if the page already loaded,
    // injecting it late means we might miss the RTCPeerConnection hook, but
    // it's better than not injecting at all.
    frame->ExecuteJavaScript(kSidecarIPCJS, url, 0);
    frame->ExecuteJavaScript(kCallDetectorJS, url, 0);
    frame->ExecuteJavaScript(kOverlayJS, url, 0);
    frame->ExecuteJavaScript(kHistoryJS, url, 0);
    frame->ExecuteJavaScript(kSettingsJS, url, 0);
    fprintf(stderr, "[tfl] Recording JS injected (auto-record toggled on)\n");
}

// --- Keyboard ---

bool TflClient::OnPreKeyEvent(CefRefPtr<CefBrowser> browser,
                               const CefKeyEvent& event,
                               CefEventHandle os_event,
                               bool* is_keyboard_shortcut) {
    if (event.type != KEYEVENT_RAWKEYDOWN) return false;

    // F5 — reload
    if (event.windows_key_code == 0x74) {
        browser->Reload();
        return true;
    }

    // F12 — toggle devtools
    if (event.windows_key_code == 0x7B && config_.enable_dev_tools) {
        if (browser->GetHost()->HasDevTools()) {
            browser->GetHost()->CloseDevTools();
        } else {
            CefWindowInfo devtools_info;
            CefBrowserSettings devtools_settings;
            browser->GetHost()->ShowDevTools(devtools_info, nullptr, devtools_settings, CefPoint());
        }
        return true;
    }

    // Ctrl+Shift+R — reload ignoring cache (must come before Ctrl+R)
    if (event.windows_key_code == 'R' &&
        (event.modifiers & EVENTFLAG_CONTROL_DOWN) &&
        (event.modifiers & EVENTFLAG_SHIFT_DOWN)) {
        browser->ReloadIgnoreCache();
        return true;
    }

    // Ctrl+R — reload
    if (event.windows_key_code == 'R' && (event.modifiers & EVENTFLAG_CONTROL_DOWN)) {
        browser->Reload();
        return true;
    }

    // Ctrl+Q or Alt+F4 — quit
    if ((event.windows_key_code == 'Q' && (event.modifiers & EVENTFLAG_CONTROL_DOWN)) ||
        (event.windows_key_code == 0x73 && (event.modifiers & EVENTFLAG_ALT_DOWN))) {  // 0x73 = F4
        tray_request_quit();
        return true;
    }

    return false;
}
