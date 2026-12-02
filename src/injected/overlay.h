#pragma once

// TFL Recording Overlay — floating pill with live transcript.
// Injected at OnLoadEnd (DOM must exist). Uses shadow DOM for CSS isolation.
// Re-injects on a 2s watchdog if Teams SPA removes it.
inline const char* kOverlayJS = R"JS(
/**
 * TFL Recording Overlay — floating pill with live transcript.
 * Injected at OnLoadEnd (DOM must exist). Uses shadow DOM for CSS isolation.
 * Re-injects on a 2s watchdog if Teams SPA removes it.
 */
(function() {
    if (window.__tflOverlay) return;
    window.__tflOverlay = true;

    var port = null;
    var eventSource = null;
    var overlayEl = null;
    var timerEl = null;
    var dotEl = null;
    var transcriptEl = null;
    var expanded = false;
    var startTime = null;
    var timerInterval = null;
    var recording = false;
    var sseRetryDelay = 1000;
    var sseRetryTimer = null;
    var diarizing = false;
    var diarizePollTimer = null;

    function getPort(cb) {
        if (port) { cb(port); return; }
        if (!window.cefQuery) { cb(null); return; }
        window.cefQuery({
            request: '{"type":"sidecar_port"}',
            onSuccess: function(resp) {
                try { port = JSON.parse(resp).port; } catch(e) {}
                cb(port);
            },
            onFailure: function() { cb(null); }
        });
    }

    function formatTime(seconds) {
        var h = Math.floor(seconds / 3600);
        var m = Math.floor((seconds % 3600) / 60);
        var s = Math.floor(seconds % 60);
        var str = '';
        if (h > 0) str += String(h).padStart(2,'0') + ':';
        str += String(m).padStart(2,'0') + ':' + String(s).padStart(2,'0');
        return str;
    }

    function createOverlay() {
        if (overlayEl && document.body.contains(overlayEl)) return;
        if (timerInterval) { clearInterval(timerInterval); timerInterval = null; }
        disconnectSSE();
        recording = false;          // let the next status poll re-show + reconnect
        overlayEl = null;

        overlayEl = document.createElement('div');
        overlayEl.id = 'tfl-overlay';
        overlayEl.style.cssText = 'position:fixed;bottom:16px;right:16px;z-index:2147483647;display:none;';
        var shadow = overlayEl.attachShadow({mode: 'closed'});

        var style = document.createElement('style');
        style.textContent = [
            ':host { all: initial; }',
            '.pill {',
            '  display:flex; align-items:center; gap:8px;',
            '  background: var(--tfl-theme-bg, #1f1f1f);',
            '  backdrop-filter: blur(8px);',
            '  border: 1px solid rgba(255,255,255,0.1);',
            '  border-radius: 12px; padding: 6px 12px;',
            '  font-family: -apple-system, system-ui, sans-serif;',
            '  font-size: 13px; color: rgba(255,255,255,0.8);',
            '  opacity: 0.92; transition: width 0.2s, height 0.2s;',
            '}',
            '.dot {',
            '  width: 8px; height: 8px; border-radius: 50%;',
            '  background: #d13438; animation: tfl-pulse 1.5s ease infinite;',
            '}',
            '.dot.idle { background: rgba(255,255,255,0.3); animation: none; }',
            '@keyframes tfl-pulse {',
            '  0%,100% { opacity: 1; } 50% { opacity: 0.3; }',
            '}',
            '.timer { font-variant-numeric: tabular-nums; min-width: 60px; }',
            '.btn {',
            '  background: none; border: none; cursor: pointer;',
            '  color: rgba(255,255,255,0.5); font-size: 16px; padding: 2px;',
            '}',
            '.btn:hover { color: rgba(255,255,255,0.9); }',
            '.panel {',
            '  margin-top: 4px; max-height: 240px; overflow-y: auto;',
            '  width: 300px; border-radius: 8px;',
            '  background: rgba(0,0,0,0.4); padding: 8px;',
            '  display: none;',
            '}',
            '.panel.visible { display: block; }',
            '.line { padding: 2px 0; animation: tfl-fade 0.15s ease; }',
            '.line .ts { font-size: 10px; opacity: 0.5; margin-right: 8px; font-variant-numeric: tabular-nums; }',
            '.line .txt { font-size: 13px; }',
            '@keyframes tfl-fade { from { opacity: 0; } to { opacity: 1; } }',
        ].join('\n');
        shadow.appendChild(style);

        var pill = document.createElement('div');
        pill.className = 'pill';
        pill.innerHTML = [
            '<span class="dot idle" id="tfl-dot"></span>',
            '<span class="timer" id="tfl-timer">00:00</span>',
            '<button class="btn" id="tfl-stop" title="Stop" style="display:none">\u23F9</button>',
            '<button class="btn" id="tfl-expand" title="Expand">\u25B8</button>',
        ].join('');
        shadow.appendChild(pill);

        var panel = document.createElement('div');
        panel.className = 'panel';
        panel.id = 'tfl-panel';
        shadow.appendChild(panel);

        // Wire events.
        shadow.getElementById('tfl-expand').addEventListener('click', function() {
            expanded = !expanded;
            panel.classList.toggle('visible', expanded);
            this.textContent = expanded ? '\u25BE' : '\u25B8';
        });
        shadow.getElementById('tfl-stop').addEventListener('click', function() {
            getPort(function(p) {
                if (!p) return;
                fetch('http://127.0.0.1:'+p+'/record/stop', {method:'POST'}).catch(function(){});
            });
        });

        document.body.appendChild(overlayEl);

        timerEl = shadow.getElementById('tfl-timer');
        transcriptEl = panel;
        dotEl = shadow.getElementById('tfl-dot');
        var stopBtn = shadow.getElementById('tfl-stop');

        // Start polling /record/status.
        timerInterval = setInterval(function() {
            getPort(function(p) {
                if (!p) return;
                fetch('http://127.0.0.1:'+p+'/record/status')
                    .then(function(r){return r.json();})
                    .then(function(data) {
                        if (data.recording) {
                            if (!recording) {
                                recording = true;
                                overlayEl.style.display = '';
                                dotEl.classList.remove('idle');
                                stopBtn.style.display = '';
                                startTime = new Date(data.started_at).getTime();
                                connectSSE(p);
                            }
                            var elapsed = Math.floor((Date.now() - startTime) / 1000);
                            timerEl.textContent = formatTime(elapsed);
                        } else {
                            if (recording) {
                                recording = false;
                                dotEl.classList.add('idle');
                                stopBtn.style.display = 'none';
                                timerEl.textContent = '00:00';
                                // Don't disconnect SSE or hide if diarization
                                // is starting — the store stays alive and will
                                // broadcast a snapshot with updated speaker
                                // labels that we need to receive.
                                if (!data.diarizing) {
                                    disconnectSSE();
                                    overlayEl.style.display = 'none';
                                    if (transcriptEl) transcriptEl.innerHTML = '';
                                }
                            }
                            // Check if diarization is starting.
                            if (data.diarizing && !diarizing) {
                                diarizing = true;
                                showDiarizingState();
                                startDiarizePoll();
                            }
                        }
                    })
                    .catch(function(){});
            });
        }, 2000);
    }

    function connectSSE(p) {
        if (eventSource) eventSource.close();
        eventSource = new EventSource('http://127.0.0.1:'+p+'/transcript');
        eventSource.addEventListener('snapshot', function(e) {
            sseRetryDelay = 1000;
            try {
                var segments = JSON.parse(e.data);
                transcriptEl.innerHTML = '';
                segments.forEach(function(seg) {
                    addTranscriptLine(seg.start, seg.text, seg.speaker);
                });
            } catch(err) {}
        });
        eventSource.addEventListener('segment', function(e) {
            try {
                var seg = JSON.parse(e.data);
                addTranscriptLine(seg.start, seg.text, seg.speaker);
            } catch(err) {}
        });
        eventSource.onerror = function() {
            if (eventSource) { eventSource.close(); eventSource = null; }
            // When recording stops and no diarization is pending, the sidecar
            // returns 204 which triggers onerror. The status poll will detect
            // recording=false and clean up. Retry if still recording OR if
            // diarization is in progress (store is alive, connection may
            // have dropped transiently).
            if (recording || diarizing) {
                if (sseRetryTimer) clearTimeout(sseRetryTimer);
                sseRetryTimer = setTimeout(function() {
                    sseRetryTimer = null;
                    if ((recording || diarizing) && port) {
                        sseRetryDelay = Math.min(sseRetryDelay * 2, 10000);
                        connectSSE(port);
                    }
                }, sseRetryDelay);
            }
        };
    }

    function disconnectSSE() {
        if (sseRetryTimer) { clearTimeout(sseRetryTimer); sseRetryTimer = null; }
        if (eventSource) { eventSource.close(); eventSource = null; }
        sseRetryDelay = 1000;
    }

    function startDiarizePoll() {
        if (diarizePollTimer) clearInterval(diarizePollTimer);
        diarizePollTimer = setInterval(function() {
            getPort(function(p) {
                if (!p) return;
                fetch('http://127.0.0.1:'+p+'/record/status')
                    .then(function(r){return r.json();})
                    .then(function(data) {
                        if (data.diarizing && !diarizing) {
                            diarizing = true;
                            showDiarizingState();
                        } else if (!data.diarizing && diarizing) {
                            diarizing = false;
                            clearInterval(diarizePollTimer);
                            diarizePollTimer = null;
                            // Show speaker count if available.
                            if (data.speaker_count && data.speaker_count > 0) {
                                if (timerEl) timerEl.textContent = data.speaker_count + ' speaker' + (data.speaker_count > 1 ? 's' : '') + ' identified';
                                // Reconnect SSE to get the snapshot with updated speaker labels.
                                getPort(function(p) { reconnectForUpdatedTranscript(p); });
                            } else {
                                // No speakers detected, just hide.
                                if (overlayEl) overlayEl.style.display = 'none';
                            }
                        }
                    })
                    .catch(function(){});
            });
        }, 2000);
    }

    function showDiarizingState() {
        if (!overlayEl) return;
        overlayEl.style.display = '';
        if (dotEl) {
            dotEl.style.background = '#f5a623'; // amber
            dotEl.style.animation = 'none';
        }
        if (timerEl) timerEl.textContent = 'Processing speakers...';
    }

    function reconnectForUpdatedTranscript(p) {
        // SSE was kept alive during diarization, so the snapshot broadcast
        // from update_speakers should have already arrived with updated
        // speaker labels. But if the connection dropped, reconnect to fetch
        // the final state. connectSSE is idempotent (closes existing first).
        if (!eventSource) {
            connectSSE(p);
        }
        // After a brief delay to receive the snapshot, hide the overlay.
        setTimeout(function() {
            if (!diarizing) {
                overlayEl.style.display = 'none';
            }
        }, 5000);
    }

    function addTranscriptLine(start, text, speaker) {
        var line = document.createElement('div');
        line.className = 'line';
        var ts = document.createElement('span');
        ts.className = 'ts';
        ts.textContent = formatTime(start);
        var txt = document.createElement('span');
        txt.className = 'txt';
        if (speaker && speaker !== 'mixed') {
            txt.textContent = speaker + ': ' + text;
        } else {
            txt.textContent = text;
        }
        line.appendChild(ts);
        line.appendChild(txt);
        transcriptEl.appendChild(line);
        // Soft cap: keep at most 200 lines to bound DOM node growth.
        while (transcriptEl.childNodes.length > 200) {
            transcriptEl.removeChild(transcriptEl.firstChild);
        }
        transcriptEl.scrollTop = transcriptEl.scrollHeight;
    }

    createOverlay();

    // Watchdog: re-inject if removed by Teams SPA.
    setInterval(function() {
        if (!overlayEl || !document.body.contains(overlayEl)) {
            createOverlay();
        }
    }, 2000);
})();
)JS";
