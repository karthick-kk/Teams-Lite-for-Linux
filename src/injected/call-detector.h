#pragma once

// TFL Call Detector — hooks RTCPeerConnection to detect Teams calls.
// Injected at OnLoadStart (before Teams JS boots).
//
// Call start = first RTCPeerConnection transitions connecting → connected.
// Call end = all connections disconnected/closed, debounced 30s.
inline const char* kCallDetectorJS = R"JS(
/**
 * TFL Call Detector — hooks RTCPeerConnection to detect Teams calls.
 * Injected at OnLoadStart (before Teams JS boots).
 *
 * Call start = first RTCPeerConnection transitions connecting → connected.
 * Call end = all connections disconnected/closed, debounced 30s.
 */
(function() {
    if (window.__tflCallDetector) return;
    window.__tflCallDetector = true;

    const CALL_END_DEBOUNCE_MS = 30000;
    var connections = new Map(); // pc → {state, hasConnected}
    var inCall = false;
    var callEndTimer = null;
    var sidecarPort = null;

    // Get sidecar port via cefQuery.
    function getPort() {
        return new Promise(function(resolve) {
            if (sidecarPort) { resolve(sidecarPort); return; }
            if (!window.cefQuery) { resolve(null); return; }
            window.cefQuery({
                request: '{"type":"sidecar_port"}',
                onSuccess: function(response) {
                    try {
                        var data = JSON.parse(response);
                        sidecarPort = data.port;
                        resolve(sidecarPort);
                    } catch(e) {
                        console.error('[tfl] Bad sidecar port response:', e);
                        resolve(null);
                    }
                },
                onFailure: function(code, msg) {
                    console.error('[tfl] sidecar_port query failed:', code, msg);
                    resolve(null);
                }
            });
        });
    }

    function postToSidecar(path, body) {
        getPort().then(function(port) {
            if (!port) return;
            fetch('http://127.0.0.1:' + port + path, {
                method: 'POST',
                headers: {'Content-Type': 'application/json'},
                body: body ? JSON.stringify(body) : undefined,
            }).catch(function(e) {
                console.error('[tfl] Sidecar request failed:', path, e);
            });
        });
    }

    function startCall() {
        if (inCall) return;
        inCall = true;
        if (callEndTimer) { clearTimeout(callEndTimer); callEndTimer = null; }
        var title = document.title || 'Meeting';
        console.log('[tfl] Call started:', title);
        postToSidecar('/record/start', {title: title});
    }

    function endCall() {
        if (!inCall) return;
        inCall = false;
        console.log('[tfl] Call ended');
        if (!sidecarPort) return;
        var url = 'http://127.0.0.1:' + sidecarPort + '/record/stop';
        // sendBeacon survives page unload; fetch with keepalive is a fallback.
        if (navigator.sendBeacon) {
            navigator.sendBeacon(url);
        } else {
            fetch(url, {method: 'POST', keepalive: true}).catch(function(){});
        }
    }

    function scheduleCallEnd() {
        if (callEndTimer) clearTimeout(callEndTimer);
        callEndTimer = setTimeout(function() {
            callEndTimer = null;
            var anyActive = false;
            connections.forEach(function(info) {
                if (info.state === 'connected' || info.state === 'connecting') {
                    anyActive = true;
                }
            });
            if (!anyActive) {
                endCall();
            }
        }, CALL_END_DEBOUNCE_MS);
    }

    function updateConnectionState(pc, state) {
        var info = connections.get(pc);
        if (!info) {
            info = {state: state, hasConnected: false};
            connections.set(pc, info);
        }
        info.state = state;
        if (state === 'connected') {
            info.hasConnected = true;
            if (!inCall) {
                startCall();
            }
        }
        if (state === 'disconnected' || state === 'failed' || state === 'closed') {
            scheduleCallEnd();
        }
    }

    // Wrap RTCPeerConnection constructor.
    var OriginalRTCPeerConnection = window.RTCPeerConnection;
    if (!OriginalRTCPeerConnection) return;

    function WrappedRTCPeerConnection(config, constraints) {
        var pc = new OriginalRTCPeerConnection(config, constraints);
        connections.set(pc, {state: 'new', hasConnected: false});

        pc.addEventListener('connectionstatechange', function() {
            updateConnectionState(pc, pc.connectionState);
        });

        // Clean up on close.
        var origClose = pc.close.bind(pc);
        pc.close = function() {
            connections.delete(pc);
            scheduleCallEnd();
            origClose();
        };

        return pc;
    }
    WrappedRTCPeerConnection.prototype = OriginalRTCPeerConnection.prototype;
    window.RTCPeerConnection = WrappedRTCPeerConnection;
    if (window.webkitRTCPeerConnection) {
        window.webkitRTCPeerConnection = WrappedRTCPeerConnection;
    }

    // Safety net: page navigation during call → stop.
    window.addEventListener('beforeunload', function() {
        if (inCall) endCall();
    });

    console.log('[tfl] Call detector initialized');
})();
)JS";
