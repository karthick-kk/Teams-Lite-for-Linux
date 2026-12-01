#pragma once

#include "config.h"
#include <string>

// Start the tfl-recorder sidecar process.
// Spawns the binary, reads the port from stdout, polls /health.
// Returns true if the sidecar is running and healthy, false on failure.
bool sidecar_start(const TflConfig& config);

// Stop the sidecar process (SIGTERM, wait 5s, SIGKILL).
void sidecar_stop();

// Check if the sidecar process is alive and responsive.
bool sidecar_is_running();

// Get the port the sidecar is listening on (0 if not running).
int sidecar_get_port();

// Poll /health on the sidecar. Returns the JSON response body or empty string on failure.
std::string sidecar_health_check();

// Restart the sidecar (calls stop then start).
bool sidecar_restart(const TflConfig& config);
