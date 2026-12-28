#pragma once

#include <functional>

// Callback type: idle monitor calls this to inject JS into the Teams frame
using IdleJsCallback = std::function<void(const char* js)>;

// Start the idle activity monitor.
// idle_timeout_sec: seconds of inactivity before reporting Away (0 = never).
// js_callback: called on the main thread to inject JS into the Teams frame.
void idle_monitor_start(int idle_timeout_sec, IdleJsCallback js_callback);

// Stop the idle monitor and clean up the timer.
void idle_monitor_stop();

// Get system idle time in seconds (via GNOME Mutter DBus).
int get_system_idle_seconds();

// Check if the screen is locked (via freedesktop/GNOME ScreenSaver DBus).
bool is_screen_locked();

// JS to inject on page load: installs the Teams idle-tracker driver and applies
// the current state. Retries while the React tree mounts; never touches Page Visibility.
const char* idle_get_bootstrap_js();

// JS to inject: tell Teams' idle tracker the user is active.
const char* idle_get_active_js();

// JS to inject: tell Teams' idle tracker the user is idle (Away).
const char* idle_get_idle_js();
