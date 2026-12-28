#include "idle.h"
#include <gio/gio.h>
#include <cstdio>
#include <string>
#include <utility>

// --- Module state ---
static int s_idle_timeout_sec = 0;
static IdleJsCallback s_js_callback;
static guint s_timer_id = 0;
static bool s_active = true;  // starts active (bootstrap applies it on page load)

// --- DBus helpers ---

// Query GNOME Mutter IdleMonitor for system-level idle time via DBus
int get_system_idle_seconds() {
    GDBusConnection* conn = g_bus_get_sync(G_BUS_TYPE_SESSION, nullptr, nullptr);
    if (!conn) return -1;

    GError* error = nullptr;
    GVariant* result = g_dbus_connection_call_sync(
        conn,
        "org.gnome.Mutter.IdleMonitor",
        "/org/gnome/Mutter/IdleMonitor/Core",
        "org.gnome.Mutter.IdleMonitor",
        "GetIdletime",
        nullptr,
        G_VARIANT_TYPE("(t)"),
        G_DBUS_CALL_FLAGS_NONE,
        500,  // timeout ms
        nullptr,
        &error);

    int idle_sec = 0;
    if (result) {
        guint64 idle_ms = 0;
        g_variant_get(result, "(t)", &idle_ms);
        idle_sec = (int)(idle_ms / 1000);
        g_variant_unref(result);
    } else {
        if (error) {
            // Not on GNOME or DBus unavailable — assume active
            g_error_free(error);
        }
    }

    g_object_unref(conn);
    return idle_sec;
}

// Try a single screensaver DBus interface, return true if screen is locked
static bool try_screensaver_get_active(GDBusConnection* conn, const char* bus_name, const char* object_path) {
    GError* error = nullptr;
    GVariant* result = g_dbus_connection_call_sync(
        conn,
        bus_name,
        object_path,
        bus_name,  // interface name matches bus name for both freedesktop and GNOME
        "GetActive",
        nullptr,
        G_VARIANT_TYPE("(b)"),
        G_DBUS_CALL_FLAGS_NONE,
        500,
        nullptr,
        &error);

    bool active = false;
    if (result) {
        g_variant_get(result, "(b)", &active);
        g_variant_unref(result);
    } else {
        if (error) g_error_free(error);
    }
    return active;
}

bool is_screen_locked() {
    GDBusConnection* conn = g_bus_get_sync(G_BUS_TYPE_SESSION, nullptr, nullptr);
    if (!conn) return false;

    // Try freedesktop ScreenSaver first (works on most DEs)
    bool locked = try_screensaver_get_active(conn,
        "org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver");

    // Fallback to GNOME ScreenSaver
    if (!locked) {
        locked = try_screensaver_get_active(conn,
            "org.gnome.ScreenSaver", "/org/gnome/ScreenSaver");
    }

    g_object_unref(conn);
    return locked;
}

// --- JS snippets ---

// The Teams idle tracker is in React internals and may not be mounted at load
// end, so the requested state is retried. Page Visibility is left untouched.
static const char* kBootstrapHead = R"JS(
(function() {
    if (!window.__tfl_applyIdle) {
    function findTracker() {
        try {
            var app = document.getElementById('app');
            if (!app) return null;
            var roots = [];
            if (app._reactRootContainer) {
                var rc = app._reactRootContainer;
                roots.push(rc._internalRoot ? rc._internalRoot.current : rc.current);
            }
            Object.keys(app).forEach(function(k) {
                if (k.indexOf('__reactContainer$') === 0 || k.indexOf('__reactFiber$') === 0) {
                    roots.push(app[k]);
                }
            });
            var queue = roots.filter(function(r, i) { return r && roots.indexOf(r) === i; });
            var seen = 0;
            while (queue.length && seen < 600) {
                var f = queue.shift();
                seen++;
                var cs = f.memoizedProps && f.memoizedProps.coreServices;
                if (cs && cs.clientState && cs.clientState._idleTracker) {
                    return cs.clientState._idleTracker;
                }
                if (f.child) queue.push(f.child);
                if (f.sibling) queue.push(f.sibling);
            }
        } catch (e) {}
        return null;
    }

    function apply(tracker, state) {
        try {
            if (state === 'idle') tracker.transitionToIdle();
            else tracker.handleMonitoredWindowEvent();
            return true;
        } catch (e) {
            return false;
        }
    }

    var want = 'active';
    var timer = null;

    var trackerFound = false;

    function tryApply() {
        var tracker = findTracker();
        trackerFound = !!tracker;
        return tracker ? apply(tracker, want) : false;
    }

    window.__tfl_applyIdle = function(state) {
        want = state;
        if (tryApply()) {
            if (timer) { clearInterval(timer); timer = null; }
            return;
        }
        if (timer) return;
        var tries = 0;
        timer = setInterval(function() {
            tries++;
            if (tryApply()) {
                console.log('[tfl] Teams idle tracker found, state: ' + want);
                clearInterval(timer);
                timer = null;
            } else if (tries >= 60) {
                console.log(trackerFound
                    ? '[tfl] Teams idle tracker call failed'
                    : '[tfl] Teams idle tracker not found, leaving native presence');
                clearInterval(timer);
                timer = null;
            }
        }, 1000);
    };
    }
)JS";

static const char* kBootstrapTail = R"JS(
})();
)JS";

static const char* kActiveJS =
    "window.__tfl_applyIdle && window.__tfl_applyIdle('active');";
static const char* kIdleJS =
    "window.__tfl_applyIdle && window.__tfl_applyIdle('idle');";

const char* idle_get_bootstrap_js() {
    // Rebuilt per call so a reloaded page starts from the current real state.
    static std::string js;
    js = std::string(kBootstrapHead) +
         (s_active ? "    window.__tfl_applyIdle('active');"
                   : "    window.__tfl_applyIdle('idle');") +
         kBootstrapTail;
    return js.c_str();
}

// --- Idle monitor timer ---

static gboolean idle_check_cb(gpointer) {
    if (s_idle_timeout_sec <= 0 || !s_js_callback) return G_SOURCE_CONTINUE;

    int idle_sec = get_system_idle_seconds();
    if (idle_sec < 0) return G_SOURCE_CONTINUE;
    bool locked = is_screen_locked();
    bool should_be_active = (idle_sec < s_idle_timeout_sec) && !locked;

    if (s_active && !should_be_active) {
        fprintf(stderr, "[tfl] User idle (%ds) or locked, signaling Away\n", idle_sec);
        s_js_callback(kIdleJS);
        s_active = false;
    } else if (!s_active && should_be_active) {
        fprintf(stderr, "[tfl] User active again, signaling Available\n");
        s_js_callback(kActiveJS);
        s_active = true;
    }

    return G_SOURCE_CONTINUE;
}

void idle_monitor_start(int idle_timeout_sec, IdleJsCallback js_callback) {
    s_idle_timeout_sec = idle_timeout_sec;
    s_js_callback = std::move(js_callback);
    s_active = true;

    if (idle_timeout_sec <= 0) {
        fprintf(stderr, "[tfl] Idle monitor disabled (idle_timeout = 0), native presence\n");
        return;
    }

    if (s_timer_id > 0) {
        g_source_remove(s_timer_id);
        s_timer_id = 0;
    }

    // Poll every 15 seconds
    s_timer_id = g_timeout_add_seconds(15, idle_check_cb, nullptr);
    fprintf(stderr, "[tfl] Idle monitor started (timeout: %ds, poll: 15s)\n", idle_timeout_sec);
}

void idle_monitor_stop() {
    if (s_timer_id > 0) {
        g_source_remove(s_timer_id);
        s_timer_id = 0;
    }
    s_js_callback = nullptr;
    fprintf(stderr, "[tfl] Idle monitor stopped\n");
}
