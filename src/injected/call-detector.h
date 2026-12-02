#pragma once

// TFL Call Detector — hooks RTCPeerConnection to detect Teams calls.
// Injected at OnLoadStart (before Teams JS boots).
//
// Call start = first RTCPeerConnection transitions connecting → connected.
// Call end = all connections disconnected/closed, debounced 30s.
//
// All sidecar HTTP goes through window.__tflSidecar (cefQuery IPC bridge),
// bypassing Teams' meta-tag CSP connect-src block on 127.0.0.1.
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

    const CALL_END_DEBOUNCE_MS = 10000;
    var connections = new Map(); // pc → {state, hasConnected}
    var inCall = false;
    var callEndTimer = null;
    var callWatchdog = null;

    function startCall() {
        if (inCall) return;
        inCall = true;
        if (callEndTimer) { clearTimeout(callEndTimer); callEndTimer = null; }
        var title = document.title || 'Meeting';
        console.log('[tfl] Call started:', title);
        // Watchdog: Teams sometimes keeps a PC warm after the meeting ends
        // (instant-rejoin), so connectionstate may never leave 'connected'.
        // If no tracked PC has any live track, the meeting is over — stop.
        if (callWatchdog) clearInterval(callWatchdog);
        callWatchdog = setInterval(watchCall, 10000);
        if (window.__tflSidecar) {
            window.__tflSidecar('POST', '/record/start', {title: title})
                .catch(function(e) { console.error('[tfl] record/start failed:', e); });
        }
    }

    function endCall() {
        if (!inCall) return;
        inCall = false;
        if (callWatchdog) { clearInterval(callWatchdog); callWatchdog = null; }
        console.log('[tfl] Call ended');
        if (window.__tflSidecar) {
            window.__tflSidecar('POST', '/record/stop')
                .catch(function(e) { console.error('[tfl] record/stop failed:', e); });
        }
    }

    function watchCall() {
        if (!inCall) return;
        var anyLive = false;
        connections.forEach(function(info, pc) {
            try {
                var st = pc.connectionState;
                if (st !== 'connected' && st !== 'connecting') return;
                var tracks = [];
                try { pc.getReceivers().forEach(function(r) { if (r.track) tracks.push(r.track); }); } catch(e) {}
                try { pc.getSenders().forEach(function(s) { if (s.track) tracks.push(s.track); }); } catch(e) {}
                if (tracks.some(function(t) { return t.readyState !== 'ended'; })) {
                    anyLive = true;
                }
            } catch(e) {}
        });
        if (!anyLive) {
            console.log('[tfl] Watchdog: no live media tracks — stopping recording');
            if (callEndTimer) { clearTimeout(callEndTimer); callEndTimer = null; }
            endCall();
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
