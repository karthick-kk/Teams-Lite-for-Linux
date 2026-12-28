#include "app.h"
#include <string>
#include <cstdio>

TflApp::TflApp(const TflConfig& config) : config_(config) {}

void TflApp::OnBeforeCommandLineProcessing(
    const CefString& process_type,
    CefRefPtr<CefCommandLine> command_line) {

    // Native Wayland support. Only default to Wayland when the user hasn't
    // picked a platform explicitly, so `--ozone-platform=x11` can be used to
    // fall back to XWayland (e.g. to diagnose a blank native-Wayland surface).
    if (!command_line->HasSwitch("ozone-platform")) {
        command_line->AppendSwitchWithValue("ozone-platform", "wayland");
        command_line->AppendSwitch("enable-wayland-ime");
    }

    // GPU acceleration
    command_line->AppendSwitch("enable-gpu");
    command_line->AppendSwitch("enable-gpu-rasterization");
    command_line->AppendSwitch("in-process-gpu");

    // Custom user-agent
    if (!config_.user_agent.empty()) {
        command_line->AppendSwitchWithValue("user-agent", config_.user_agent);
    }

    // Disable sandbox (we're not shipping chrome-sandbox suid)
    command_line->AppendSwitch("no-sandbox");

    // Disable web security (CSP + Trusted Types + CORS enforcement).
    // Teams delivers a strict CSP via a <meta> tag in the document body
    // (not just a response header), which our header-stripping cannot
    // remove. That policy's connect-src blocks fetch()/EventSource to
    // 127.0.0.1 (the recording sidecar) and require-trusted-types-for
    // blocks the overlay's innerHTML. This shell is a captive Teams
    // viewer — external links are routed to the system browser in
    // OnBeforeBrowse, so no non-Teams page ever loads here. Disabling
    // web security is safe and necessary for the injected recorder JS
    // to reach the local sidecar.
    //
    // Chromium 158+ logs "Web security may only be disabled if '--user-data-dir'
    // is also specified with a non-default value" whenever --disable-web-security
    // is set without an explicit --user-data-dir, and a future patch may turn
    // that into a hard abort. Point --user-data-dir at the same cache dir CEF
    // already uses (settings.root_cache_path) so the profile/cookies stay in
    // one place and the requirement is satisfied.
    command_line->AppendSwitchWithValue("user-data-dir", config_.cache_dir);
    command_line->AppendSwitch("disable-web-security");

    // Feature flags: Wayland, PipeWire, VAAPI, echo cancellation
    std::string features =
        "UseOzonePlatform,WaylandWindowDecorations,"
        "WebRTCPipeWireCapturer,ChromeWideEchoCancellation,WebRtcAllowInputVolumeAdjustment";
    if (config_.vaapi) {
        features += ",VaapiVideoDecoder,VaapiVideoEncoder,VaapiVideoDecodeLinuxGL";
    }
    command_line->AppendSwitchWithValue("enable-features", features);
    fprintf(stderr, "[tfl] VAAPI: %s\n", config_.vaapi ? "enabled" : "disabled");

    // disable-features crashes older CEF (151 segfaulted with any value).
    // Workaround: use individual feature switches instead.
    command_line->AppendSwitch("disable-spell-checking");        // was: SpellCheck
    command_line->AppendSwitch("disable-back-forward-cache");    // was: BackForwardCache

    // Disable H.264 simulcast — OpenH264 only supports single layer encoding
    command_line->AppendSwitchWithValue("force-fieldtrials",
        "WebRTC-H264Simulcast/Disabled/");

    // Allow up to 30fps for video capture
    command_line->AppendSwitchWithValue("max-gum-fps", "30");

    // Memory: limit renderer processes (avoids spare renderer overhead)
    command_line->AppendSwitchWithValue("renderer-process-limit", "1");

    // Memory: cap V8 heap per renderer
    command_line->AppendSwitchWithValue("js-flags", "--max-old-space-size=512");

    // Memory: discard GPU shader disk cache on exit
    command_line->AppendSwitch("disable-gpu-shader-disk-cache");
    command_line->AppendSwitch("aggressive-cache-discard");

    // Media/stream permissions
    command_line->AppendSwitch("enable-media-stream");
    command_line->AppendSwitch("use-fake-ui-for-media-stream");
    command_line->AppendSwitch("enable-webrtc-pipewire-capturer");
    command_line->AppendSwitchWithValue("autoplay-policy", "no-user-gesture-required");
    command_line->AppendSwitch("enable-usermedia-screen-capturing");
}

// --- Render Process Handler (runs in renderer subprocess) ---

void TflApp::OnContextCreated(CefRefPtr<CefBrowser> browser,
                               CefRefPtr<CefFrame> frame,
                               CefRefPtr<CefV8Context> context) {
    // Create renderer-side message router on first context
    if (!renderer_router_) {
        CefMessageRouterConfig config;
        renderer_router_ = CefMessageRouterRendererSide::Create(config);
    }
    renderer_router_->OnContextCreated(browser, frame, context);
}

void TflApp::OnContextReleased(CefRefPtr<CefBrowser> browser,
                                CefRefPtr<CefFrame> frame,
                                CefRefPtr<CefV8Context> context) {
    if (renderer_router_) {
        renderer_router_->OnContextReleased(browser, frame, context);
    }
}

bool TflApp::OnProcessMessageReceived(CefRefPtr<CefBrowser> browser,
                                       CefRefPtr<CefFrame> frame,
                                       CefProcessId source_process,
                                       CefRefPtr<CefProcessMessage> message) {
    if (renderer_router_) {
        return renderer_router_->OnProcessMessageReceived(browser, frame, source_process, message);
    }
    return false;
}
