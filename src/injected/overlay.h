#pragma once

// TFL Recording Overlay — floating pill with live transcript.
// Injected at OnLoadEnd (DOM must exist). Uses shadow DOM for CSS isolation.
// Re-injects on a 2s watchdog if Teams SPA removes it.
//
// All sidecar HTTP goes through window.__tflSidecar (cefQuery IPC bridge),
// bypassing Teams' meta-tag CSP connect-src block on 127.0.0.1.
// Live transcript is polled via GET /transcript.json every 2s (SSE cannot
// flow over the one-shot cefQuery channel).
inline const char* kOverlayJS = R"JS(
/**
 * TFL Recording Overlay — floating pill with live transcript.
 * Injected at OnLoadEnd (DOM must exist). Uses shadow DOM for CSS isolation.
 * Re-injects on a 2s watchdog if Teams SPA removes it.
 */
(function() {
    if (window.__tflOverlay) return;
    window.__tflOverlay = true;

    var overlayEl = null;
    var timerEl = null;
    var dotEl = null;
    var transcriptEl = null;
    var recBtnEl = null;
    var stopBtnEl = null;
    var downloadBtnEl = null;
    var expanded = false;
    var startTime = null;
    var statusTimer = null;
    var transcriptTimer = null;
    var recording = false;
    var diarizing = false;
    var lastTranscriptLen = 0;
    var modelStatus = null; // null = unknown, 'not_downloaded', 'downloading', 'completed', 'failed', 'not_required'
    var modelStatusTimer = null;

    function formatTime(seconds) {
        var h = Math.floor(seconds / 3600);
        var m = Math.floor((seconds % 3600) / 60);
        var s = Math.floor(seconds % 60);
        var str = '';
        if (h > 0) str += String(h).padStart(2,'0') + ':';
        str += String(m).padStart(2,'0') + ':' + String(s).padStart(2,'0');
        return str;
    }

    function clearChildren(el) {
        while (el && el.firstChild) el.removeChild(el.firstChild);
    }

    // Empty panel message — the expand panel is empty in the BlackBox state by
    // design (no live transcript exists until recording starts), so say so
    // instead of showing an unexplained blank box.
    function showHint() {
        if (!transcriptEl) return;
        clearChildren(transcriptEl);
        var hint = document.createElement('div');
        hint.className = 'hint';
        hint.textContent = 'No active recording \u2014 live transcript appears here while recording.';
        transcriptEl.appendChild(hint);
    }

    function createOverlay() {
        if (overlayEl && document.body.contains(overlayEl)) return;
        if (statusTimer) { clearInterval(statusTimer); statusTimer = null; }
        if (transcriptTimer) { clearInterval(transcriptTimer); transcriptTimer = null; }
        if (modelStatusTimer) { clearInterval(modelStatusTimer); modelStatusTimer = null; }
        recording = false;
        overlayEl = null;

        overlayEl = document.createElement('div');
        overlayEl.id = 'tfl-overlay';
        overlayEl.style.cssText = 'position:fixed;bottom:16px;right:16px;z-index:2147483647;';
        var shadow = overlayEl.attachShadow({mode: 'closed'});

        var style = document.createElement('style');
        style.textContent = [
            ':host { all: initial; }',
            '.pill {',
            '  display:flex; align-items:center; gap:8px;',
            '  background: var(--tfl-theme-bg, #1f1f1f);',
            '  backdrop-filter: blur(8px);',
            '  border: 1px solid rgba(255,255,255,0.1);',
            '  border-radius: 12px; padding: 6px 6px 6px 12px;',
            '  font-family: -apple-system, system-ui, sans-serif;',
            '  font-size: 13px; color: rgba(255,255,255,0.8);',
            '  opacity: 0.92; transition: width 0.2s, height 0.2s;',
            '  user-select: none;',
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
            '  display:inline-flex; align-items:center; justify-content:center;',
            '  width:28px; height:28px; min-width:28px; padding:0;',
            '  background: none; border: none; cursor: pointer;',
            '  color: rgba(255,255,255,0.5); font-size: 13px;',
            '  border-radius: 6px; transition: background 0.15s, color 0.15s;',
            '}',
            '.btn:hover { color: rgba(255,255,255,0.9); background: rgba(255,255,255,0.08); }',
            '.btn:active { background: rgba(255,255,255,0.12); }',
            '.btn svg { width:16px; height:16px; display:block; }',
            '.btn.download { color: #0078d4; }',
            '.btn.download:hover { color: #106ebe; background: rgba(0,120,212,0.12); }',
            '.btn:disabled { opacity: 0.4; cursor: default; }',
            '.divider { width:1px; height:18px; background: rgba(255,255,255,0.12); margin: 0 2px; flex-shrink:0; }',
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
            '.hint { font-size: 12px; opacity: 0.55; padding: 4px; }',
            '@keyframes tfl-fade { from { opacity: 0; } to { opacity: 1; } }',
        ].join('\n');
        shadow.appendChild(style);

        // Build the pill with DOM APIs (createElement/textContent/appendChild)
        // rather than innerHTML. Teams' CSP require-trusted-types-for 'script'
        // blocks innerHTML assignment; DOM APIs are not TT sinks.
        function mkEl(tag, id, cls, text, title, display) {
            var e = document.createElement(tag);
            if (id) e.id = id;
            if (cls) e.className = cls;
            if (text != null) e.textContent = text;
            if (title) e.title = title;
            if (display) e.style.display = display;
            return e;
        }

        // SVG icons — built with DOM APIs (createElementNS) because Teams'
        // CSP require-trusted-types-for 'script' blocks innerHTML assignment.
        // Each icon is a 16×16 viewBox with a consistent 2px stroke.
        var SVG_NS = 'http://www.w3.org/2000/svg';

        function svgEl(tag, attrs) {
            var e = document.createElementNS(SVG_NS, tag);
            if (attrs) {
                for (var k in attrs) {
                    if (k === 'children') continue;
                    e.setAttribute(k, attrs[k]);
                }
            }
            return e;
        }

        function buildIcon(name) {
            var svg = svgEl('svg', {viewBox: '0 0 24 24', width: '16', height: '16'});
            if (name === 'rec') {
                svg.setAttribute('fill', 'currentColor');
                svg.appendChild(svgEl('circle', {cx: '12', cy: '12', r: '6'}));
            } else if (name === 'stop') {
                svg.setAttribute('fill', 'currentColor');
                svg.appendChild(svgEl('rect', {x: '6', y: '6', width: '12', height: '12', rx: '2'}));
            } else if (name === 'history') {
                svg.setAttribute('fill', 'none');
                svg.setAttribute('stroke', 'currentColor');
                svg.setAttribute('stroke-width', '2');
                svg.setAttribute('stroke-linecap', 'round');
                svg.setAttribute('stroke-linejoin', 'round');
                svg.appendChild(svgEl('path', {d: 'M3 12a9 9 0 1 0 3-6.7L3 8'}));
                svg.appendChild(svgEl('path', {d: 'M3 3v5h5'}));
                svg.appendChild(svgEl('path', {d: 'M12 7v5l3 2'}));
            } else if (name === 'settings') {
                svg.setAttribute('fill', 'none');
                svg.setAttribute('stroke', 'currentColor');
                svg.setAttribute('stroke-width', '2');
                svg.setAttribute('stroke-linecap', 'round');
                svg.setAttribute('stroke-linejoin', 'round');
                svg.appendChild(svgEl('circle', {cx: '12', cy: '12', r: '3'}));
                svg.appendChild(svgEl('path', {d: 'M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z'}));
            } else if (name === 'expand') {
                svg.setAttribute('fill', 'none');
                svg.setAttribute('stroke', 'currentColor');
                svg.setAttribute('stroke-width', '2');
                svg.setAttribute('stroke-linecap', 'round');
                svg.setAttribute('stroke-linejoin', 'round');
                svg.appendChild(svgEl('polyline', {points: '6 9 12 15 18 9'}));
            } else if (name === 'collapse') {
                svg.setAttribute('fill', 'none');
                svg.setAttribute('stroke', 'currentColor');
                svg.setAttribute('stroke-width', '2');
                svg.setAttribute('stroke-linecap', 'round');
                svg.setAttribute('stroke-linejoin', 'round');
                svg.appendChild(svgEl('polyline', {points: '18 15 12 9 6 15'}));
            } else if (name === 'download') {
                svg.setAttribute('fill', 'none');
                svg.setAttribute('stroke', 'currentColor');
                svg.setAttribute('stroke-width', '2');
                svg.setAttribute('stroke-linecap', 'round');
                svg.setAttribute('stroke-linejoin', 'round');
                svg.appendChild(svgEl('path', {d: 'M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4'}));
                svg.appendChild(svgEl('polyline', {points: '7 10 12 15 17 10'}));
                svg.appendChild(svgEl('line', {x1: '12', y1: '15', x2: '12', y2: '3'}));
            }
            return svg;
        }

        function mkIconBtn(id, cls, iconName, title, display) {
            var e = document.createElement('button');
            if (id) e.id = id;
            if (cls) e.className = cls;
            e.title = title;
            e.appendChild(buildIcon(iconName));
            if (display) e.style.display = display;
            return e;
        }

        var pill = document.createElement('div');
        pill.className = 'pill';
        pill.appendChild(mkEl('span', 'tfl-dot', 'dot idle', '', '', ''));
        pill.appendChild(mkEl('span', 'tfl-timer', 'timer', 'BlackBox', '', ''));

        // Record / stop group.
        var recBtn = mkIconBtn('tfl-rec', 'btn rec', 'rec', 'Record now', '');
        recBtn.style.color = '#d13438';
        pill.appendChild(recBtn);
        pill.appendChild(mkIconBtn('tfl-stop', 'btn', 'stop', 'Stop', 'none'));
        pill.appendChild(mkIconBtn('tfl-download', 'btn download', 'download', 'Download models', 'none'));

        // Divider between primary actions and panel toggles.
        var div1 = document.createElement('div');
        div1.className = 'divider';
        pill.appendChild(div1);

        // Panel toggle group: history, settings, expand.
        pill.appendChild(mkIconBtn('tfl-history', 'btn', 'history', 'Recordings', ''));
        pill.appendChild(mkIconBtn('tfl-settings', 'btn', 'settings', 'Settings', ''));
        pill.appendChild(mkIconBtn('tfl-expand', 'btn', 'expand', 'Expand', ''));
        shadow.appendChild(pill);

        shadow.getElementById('tfl-history').addEventListener('click', function() {
            if (window.__tflHistoryToggle) window.__tflHistoryToggle();
            else console.warn('[tfl] history dialog not available');
        });

        shadow.getElementById('tfl-settings').addEventListener('click', function() {
            if (window.__tflSettingsToggle) window.__tflSettingsToggle();
            else console.warn('[tfl] settings dialog not available');
        });

        var panel = document.createElement('div');
        panel.className = 'panel';
        panel.id = 'tfl-panel';
        shadow.appendChild(panel);
        var hint = document.createElement('div');
        hint.className = 'hint';
        hint.id = 'tfl-hint';
        hint.textContent = 'No active recording \u2014 live transcript appears here while recording.';
        panel.appendChild(hint);

        // Wire events — all through __tflSidecar IPC.
        shadow.getElementById('tfl-expand').addEventListener('click', function() {
            expanded = !expanded;
            panel.classList.toggle('visible', expanded);
            // Swap the icon SVG (remove old, append new) — no innerHTML.
            while (this.firstChild) this.removeChild(this.firstChild);
            this.appendChild(buildIcon(expanded ? 'collapse' : 'expand'));
        });
        shadow.getElementById('tfl-stop').addEventListener('click', function() {
            if (window.__tflSidecar) {
                window.__tflSidecar('POST', '/record/stop')
                    .catch(function(e){ console.error('[tfl] stop failed:', e); });
            }
        });
        shadow.getElementById('tfl-rec').addEventListener('click', function() {
            if (window.__tflSidecar) {
                window.__tflSidecar('POST', '/record/start', {title: document.title || 'Meeting'})
                    .catch(function(e){ console.error('[tfl] start failed:', e); });
            }
        });
        shadow.getElementById('tfl-download').addEventListener('click', function() {
            if (this.disabled) return;
            if (window.__tflSidecar) {
                this.disabled = true;
                var btn = this;
                window.__tflSidecar('POST', '/models/download')
                    .then(function() { pollModelStatus(); })
                    .catch(function(e) {
                        console.error('[tfl] model download failed:', e);
                        btn.disabled = false;
                    });
            }
        });

        document.body.appendChild(overlayEl);

        timerEl = shadow.getElementById('tfl-timer');
        transcriptEl = panel;
        dotEl = shadow.getElementById('tfl-dot');
        stopBtnEl = shadow.getElementById('tfl-stop');
        recBtnEl = shadow.getElementById('tfl-rec');
        downloadBtnEl = shadow.getElementById('tfl-download');

        // Start polling /record/status every 2s via IPC.
        statusTimer = setInterval(pollStatus, 2000);
        // Also poll transcript every 2s when recording.
        transcriptTimer = setInterval(pollTranscript, 2000);
        // Poll model status every 3s (separate from recording status).
        pollModelStatus();
        modelStatusTimer = setInterval(pollModelStatus, 3000);
    }

    function pollStatus() {
        if (!window.__tflSidecar) return;
        window.__tflSidecar('GET', '/record/status').then(function(data) {
            if (!data) return;
            if (data.recording) {
                if (!recording) {
                    recording = true;
                    overlayEl.style.display = '';
                    dotEl.classList.remove('idle');
                    stopBtnEl.style.display = '';
                    recBtnEl.style.display = 'none';
                    startTime = data.started_at ? new Date(data.started_at).getTime() : Date.now();
                }
                var elapsed = Math.floor((Date.now() - startTime) / 1000);
                if (timerEl) timerEl.textContent = formatTime(elapsed);
            } else {
                if (recording) {
                    recording = false;
                    dotEl.classList.add('idle');
                    stopBtnEl.style.display = 'none';
                    timerEl.textContent = 'BlackBox';
                    if (!data.diarizing) {
                        showHint();
                        lastTranscriptLen = 0;
                    }
                }
                if (data.diarizing && !diarizing) {
                    diarizing = true;
                    showDiarizingState();
                } else if (!data.diarizing && diarizing) {
                    diarizing = false;
                    if (data.speaker_count && data.speaker_count > 0) {
                        if (timerEl) timerEl.textContent = data.speaker_count + ' speaker' + (data.speaker_count > 1 ? 's' : '') + ' identified';
                        pollTranscript(); // fetch updated labels immediately
                        setTimeout(resetToArmed, 5000);
                    } else {
                        resetToArmed();
                    }
                }
                // Idle/armed state: keep pill visible with manual record button.
                if (!diarizing) {
                    overlayEl.style.display = '';
                    dotEl.classList.add('idle');
                    stopBtnEl.style.display = 'none';
                    recBtnEl.style.display = '';
                    if (timerEl && (!timerEl.textContent || timerEl.textContent === '00:00')) {
                        timerEl.textContent = 'BlackBox';
                    }
                }
            }
        }).catch(function(){});
    }

    function pollTranscript() {
        if (!window.__tflSidecar) return;
        if (!recording && !diarizing) return;
        window.__tflSidecar('GET', '/transcript.json').then(function(data) {
            if (!data || !data.segments) return;
            var segments = data.segments;
            if (segments.length === lastTranscriptLen) return; // no change
            lastTranscriptLen = segments.length;
            clearChildren(transcriptEl);
            segments.forEach(function(seg) {
                addTranscriptLine(seg.start, seg.text, seg.speaker);
            });
        }).catch(function(){});
    }

    function showDiarizingState() {
        if (!overlayEl) return;
        overlayEl.style.display = '';
        if (dotEl) {
            dotEl.style.background = '#f5a623';
            dotEl.style.animation = 'none';
        }
        if (timerEl) timerEl.textContent = 'Processing speakers...';
    }

    function resetToArmed() {
        if (!overlayEl) return;
        overlayEl.style.display = '';
        if (dotEl) {
            dotEl.style.background = '';
            dotEl.style.animation = '';
            dotEl.classList.add('idle');
        }
        if (timerEl) timerEl.textContent = 'BlackBox';
        if (recBtnEl) recBtnEl.style.display = '';
        if (stopBtnEl) stopBtnEl.style.display = 'none';
        showHint();
        lastTranscriptLen = 0;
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
        // Soft cap: keep at most 200 lines.
        while (transcriptEl.childNodes.length > 200) {
            transcriptEl.removeChild(transcriptEl.firstChild);
        }
        transcriptEl.scrollTop = transcriptEl.scrollHeight;
    }

    function pollModelStatus() {
        if (!window.__tflSidecar) return;
        // Don't interfere with active recording or diarizing display.
        if (recording || diarizing) return;
        window.__tflSidecar('GET', '/models/status').then(function(data) {
            if (!data) return;
            var modelsReady = data.models_ready;
            var ds = data.download_status;
            // Determine model status key for switch.
            var statusKey = null;
            if (ds) {
                if (typeof ds === 'object') {
                    statusKey = 'downloading';
                } else {
                    statusKey = ds; // 'not_required', 'not_downloaded', 'completed', 'failed'
                }
            }
            modelStatus = modelsReady ? 'completed' : statusKey;

            if (modelStatus === 'completed' || modelStatus === 'not_required') {
                // Models are ready — hide download button, normal pill.
                if (downloadBtnEl) downloadBtnEl.style.display = 'none';
                if (timerEl && (!recording && !diarizing)) {
                    // Only reset to BlackBox if not showing something else.
                    if (timerEl.textContent === 'Models required' ||
                        timerEl.textContent.indexOf('Downloading') === 0 ||
                        timerEl.textContent === 'Models ready' ||
                        timerEl.textContent === 'Download failed') {
                        timerEl.textContent = 'Models ready';
                        setTimeout(function() {
                            if (timerEl && !recording && !diarizing &&
                                timerEl.textContent === 'Models ready') {
                                timerEl.textContent = 'BlackBox';
                            }
                        }, 3000);
                    }
                }
            } else if (modelStatus === 'not_downloaded') {
                // Models missing — show download button, prompt user.
                if (downloadBtnEl) {
                    downloadBtnEl.style.display = '';
                    downloadBtnEl.disabled = false;
                }
                if (timerEl && !recording && !diarizing) {
                    timerEl.textContent = 'Models required';
                }
            } else if (modelStatus === 'downloading') {
                // Download in progress — show progress percentage.
                if (downloadBtnEl) {
                    downloadBtnEl.style.display = '';
                    downloadBtnEl.disabled = true;
                }
                if (timerEl && !recording && !diarizing) {
                    var pct = 0;
                    if (ds && ds.total_bytes > 0) {
                        pct = Math.round((ds.downloaded_bytes / ds.total_bytes) * 100);
                    }
                    var file = ds && ds.current_file ? ds.current_file : '';
                    if (file === 'done') {
                        timerEl.textContent = 'Loading model...';
                    } else if (file && file !== 'starting') {
                        timerEl.textContent = 'Downloading ' + pct + '%';
                    } else {
                        timerEl.textContent = 'Starting download...';
                    }
                }
            } else if (modelStatus === 'failed') {
                // Download failed — re-enable for retry.
                if (downloadBtnEl) {
                    downloadBtnEl.style.display = '';
                    downloadBtnEl.disabled = false;
                }
                if (timerEl && !recording && !diarizing) {
                    timerEl.textContent = 'Download failed';
                }
            }
        }).catch(function(){});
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
