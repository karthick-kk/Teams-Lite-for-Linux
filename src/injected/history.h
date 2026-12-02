#pragma once

// TFL Recording History — floating dialog listing past recordings with
// transcript + LLM summary view. Injected at OnLoadEnd alongside the overlay.
// Uses the same closed-shadow-DOM isolation and sidecar-port plumbing as
// overlay.h. Re-injects via the overlay's watchdog pattern (own watchdog here).
inline const char* kHistoryJS = R"JS(
(function() {
    if (window.__tflHistory) return;
    window.__tflHistory = true;

    var port = null;
    var root = null;       // shadow root
    var dialogEl = null;   // host element
    var listEl = null;
    var detailEl = null;
    var currentMeeting = null;
    var listTimer = null;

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

    function esc(s) {
        return String(s == null ? '' : s)
            .replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
    }

    function formatTime(seconds) {
        var h = Math.floor(seconds / 3600);
        var m = Math.floor((seconds % 3600) / 60);
        var s = Math.floor(seconds % 60);
        return (h > 0 ? String(h).padStart(2,'0') + ':' : '') +
               String(m).padStart(2,'0') + ':' + String(s).padStart(2,'0');
    }

    function formatDate(dateStr) {
        if (!dateStr) return '';
        var d = new Date(dateStr + (dateStr.length === 10 ? 'T00:00:00' : ''));
        if (isNaN(d.getTime())) return dateStr;
        return d.toLocaleDateString(undefined, {year:'numeric', month:'short', day:'numeric'});
    }

    function createDialog() {
        if (dialogEl && document.body.contains(dialogEl)) return;
        dialogEl = document.createElement('div');
        dialogEl.id = 'tfl-history';
        dialogEl.style.cssText = 'position:fixed;top:0;right:0;bottom:0;width:360px;z-index:2147483646;display:none;';
        root = dialogEl.attachShadow({mode:'closed'});

        var style = document.createElement('style');
        style.textContent = [
            ':host { all: initial; }',
            '.wrap { display:flex; flex-direction:column; height:100%;',
            '  background: var(--tfl-theme-bg, #1f1f1f); color: rgba(255,255,255,0.85);',
            '  font-family: -apple-system, system-ui, sans-serif; font-size: 13px;',
            '  border-left: 1px solid rgba(255,255,255,0.1); box-shadow: -2px 0 12px rgba(0,0,0,0.3); }',
            '.head { display:flex; align-items:center; justify-content:space-between;',
            '  padding: 12px 12px 8px; border-bottom: 1px solid rgba(255,255,255,0.1); }',
            '.head h2 { margin:0; font-size:15px; font-weight:600; }',
            '.close { background:none; border:none; cursor:pointer; color:rgba(255,255,255,0.5); font-size:18px; }',
            '.close:hover { color:#fff; }',
            '.list { flex:1; overflow-y:auto; padding: 8px; }',
            '.empty { padding: 24px 12px; color: rgba(255,255,255,0.4); text-align:center; }',
            '.item { padding: 10px 8px; border-radius: 8px; cursor: pointer; margin-bottom: 4px; }',
            '.item:hover { background: rgba(255,255,255,0.06); }',
            '.item .title { font-weight: 600; margin-bottom: 2px; }',
            '.item .meta { font-size: 11px; color: rgba(255,255,255,0.5); }',
            '.badge { font-size:10px; padding:1px 6px; border-radius:8px;',
            '  background: rgba(245,166,35,0.2); color:#f5a623; margin-left:6px; }',
            '.detail { display:flex; flex-direction:column; flex:1; overflow:hidden; }',
            '.detail-head { padding: 10px 12px; border-bottom: 1px solid rgba(255,255,255,0.1); }',
            '.detail-head .back { background:none; border:none; color:#4da3ff; cursor:pointer; font-size:12px; padding:0; margin-bottom:4px; }',
            '.detail-head .title { font-weight: 600; font-size: 14px; }',
            '.detail-head .meta { font-size: 11px; color: rgba(255,255,255,0.5); }',
            '.tabs { display:flex; gap:4px; padding: 8px 12px 0; }',
            '.tab { background:none; border:none; color: rgba(255,255,255,0.5); cursor:pointer;',
            '  padding: 4px 10px; font-size:12px; border-radius:6px 6px 0 0; }',
            '.tab.active { background: rgba(255,255,255,0.08); color:#fff; }',
            '.body { flex:1; overflow-y:auto; padding: 12px; }',
            '.transcript-line { margin-bottom: 8px; }',
            '.transcript-line .ts { font-size:10px; color: rgba(255,255,255,0.4); margin-right:8px; }',
            '.summary-md { white-space: pre-wrap; line-height: 1.5; }',
            '.summary-md h1,.summary-md h2,.summary-md h3 { margin: 12px 0 6px; }',
            '.summary-md table { border-collapse: collapse; width:100%; font-size:11px; }',
            '.summary-md th,.summary-md td { border:1px solid rgba(255,255,255,0.15); padding:4px 6px; text-align:left; }',
            '.btn { display:block; width:100%; padding:8px; margin-bottom:8px; background:#2d6cdf;',
            '  color:#fff; border:none; border-radius:6px; cursor:pointer; font-size:13px; }',
            '.btn:disabled { opacity:0.5; cursor:default; }',
            '.err { color:#e05252; margin:8px 0; }',
            '.loading { color: rgba(255,255,255,0.5); padding: 12px; }',
        ].join('\n');
        root.appendChild(style);

        var wrap = document.createElement('div');
        wrap.className = 'wrap';
        root.appendChild(wrap);

        var head = document.createElement('div');
        head.className = 'head';
        var h2 = document.createElement('h2');
        h2.textContent = 'Recordings';
        var close = document.createElement('button');
        close.className = 'close';
        close.textContent = '\u2715'; // ✕
        close.addEventListener('click', function() { hide(); });
        head.appendChild(h2);
        head.appendChild(close);
        wrap.appendChild(head);

        listEl = document.createElement('div');
        listEl.className = 'list';
        wrap.appendChild(listEl);

        document.body.appendChild(dialogEl);
    }

    function show() {
        createDialog();
        dialogEl.style.display = '';
        refresh();
    }

    function hide() {
        if (dialogEl) dialogEl.style.display = 'none';
        currentMeeting = null;
    }

    function isVisible() {
        return dialogEl && dialogEl.style.display !== 'none';
    }

    // Expose a global toggle for the tray-driven open.
    window.__tflHistoryToggle = function() {
        if (isVisible()) { hide(); } else { show(); }
    };

    function refresh() {
        getPort(function(p) {
            if (!p) { showEmpty('Recorder not running'); return; }
            fetch('http://127.0.0.1:'+p+'/recordings')
                .then(function(r) { return r.json(); })
                .then(function(data) {
                    renderList(data.entries || []);
                })
                .catch(function() { showEmpty('Failed to load recordings'); });
        });
    }

    function showEmpty(msg) {
        listEl.innerHTML = '';
        var div = document.createElement('div');
        div.className = 'empty';
        div.textContent = msg;
        listEl.appendChild(div);
    }

    function renderList(entries) {
        listEl.innerHTML = '';
        if (!entries.length) { showEmpty('No recordings yet'); return; }
        entries.forEach(function(e) {
            var item = document.createElement('div');
            item.className = 'item';
            var title = document.createElement('div');
            title.className = 'title';
            title.textContent = e.title;
            item.appendChild(title);
            var meta = document.createElement('div');
            meta.className = 'meta';
            var parts = [formatDate(e.date)];
            if (e.duration_seconds) parts.push(formatTime(e.duration_seconds));
            if (e.speaker_count) parts.push(e.speaker_count + ' speakers');
            meta.textContent = parts.join(' \u00b7 ');
            if (e.has_summary) {
                var badge = document.createElement('span');
                badge.className = 'badge';
                badge.textContent = 'summary';
                meta.appendChild(badge);
            }
            item.appendChild(meta);
            item.addEventListener('click', function() { openDetail(e); });
            listEl.appendChild(item);
        });
    }

    function openDetail(entry) {
        currentMeeting = entry;
        getPort(function(p) {
            if (!p) return;
            fetch('http://127.0.0.1:'+p+'/recordings/'+encodeURIComponent(entry.meeting_id))
                .then(function(r) { return r.json(); })
                .then(function(data) {
                    renderDetail(entry, data);
                })
                .catch(function() {
                    renderDetail(entry, null);
                });
        });
    }

    function renderDetail(entry, data) {
        listEl.style.display = 'none';

        // Build the detail view if not already present.
        if (!detailEl) {
            detailEl = document.createElement('div');
            detailEl.className = 'detail';
            root.appendChild(detailEl);
        }
        detailEl.style.display = '';
        detailEl.innerHTML = '';

        var head = document.createElement('div');
        head.className = 'detail-head';
        var back = document.createElement('button');
        back.className = 'back';
        back.textContent = '\u2190 Back';
        back.addEventListener('click', function() { backToList(); });
        head.appendChild(back);
        var title = document.createElement('div');
        title.className = 'title';
        title.textContent = entry.title;
        head.appendChild(title);
        var meta = document.createElement('div');
        meta.className = 'meta';
        meta.textContent = formatDate(entry.date) +
            (entry.duration_seconds ? ' \u00b7 ' + formatTime(entry.duration_seconds) : '');
        head.appendChild(meta);
        detailEl.appendChild(head);

        // Tabs
        var tabs = document.createElement('div');
        tabs.className = 'tabs';
        var tabTranscript = document.createElement('button');
        tabTranscript.className = 'tab active';
        tabTranscript.textContent = 'Transcript';
        var tabSummary = document.createElement('button');
        tabSummary.className = 'tab';
        tabSummary.textContent = 'Summary';
        tabs.appendChild(tabTranscript);
        tabs.appendChild(tabSummary);
        detailEl.appendChild(tabs);

        var body = document.createElement('div');
        body.className = 'body';
        detailEl.appendChild(body);

        var transcript = (data && data.transcript) || [];
        var summary = (data && data.summary) || '';

        function showTranscript() {
            tabTranscript.className = 'tab active';
            tabSummary.className = 'tab';
            body.innerHTML = '';
            if (!transcript.length) {
                body.innerHTML = '<div class="empty">No transcript available</div>';
                return;
            }
            transcript.forEach(function(seg) {
                var div = document.createElement('div');
                div.className = 'transcript-line';
                var ts = document.createElement('span');
                ts.className = 'ts';
                ts.textContent = formatTime(seg.start);
                div.appendChild(ts);
                var txt = document.createElement('span');
                txt.textContent = (seg.speaker && seg.speaker !== 'mixed')
                    ? seg.speaker + ': ' + seg.text : seg.text;
                div.appendChild(txt);
                body.appendChild(div);
            });
        }

        function showSummary() {
            tabSummary.className = 'tab active';
            tabTranscript.className = 'tab';
            body.innerHTML = '';
            if (summary) {
                var div = document.createElement('div');
                div.className = 'summary-md';
                div.textContent = summary;
                body.appendChild(div);
            } else {
                var btn = document.createElement('button');
                btn.className = 'btn';
                btn.textContent = 'Generate summary';
                btn.addEventListener('click', function() {
                    generateSummary(entry.meeting_id, btn);
                });
                body.appendChild(btn);
            }
        }

        tabTranscript.addEventListener('click', showTranscript);
        tabSummary.addEventListener('click', showSummary);

        showTranscript(); // default tab
    }

    function generateSummary(meetingId, btn) {
        btn.disabled = true;
        btn.textContent = 'Summarizing...';
        getPort(function(p) {
            if (!p) { btn.textContent = 'Recorder not running'; return; }
            fetch('http://127.0.0.1:'+p+'/recordings/'+encodeURIComponent(meetingId)+'/summarize', {method:'POST'})
                .then(function(r) {
                    if (!r.ok) return r.text().then(function(t){ throw new Error(t); });
                    return r.json();
                })
                .then(function(data) {
                    btn.remove();
                    var div = document.createElement('div');
                    div.className = 'summary-md';
                    div.textContent = data.summary || '';
                    var body = btn.parentElement;
                    body.appendChild(div);
                    if (currentMeeting) currentMeeting.has_summary = true;
                })
                .catch(function(e) {
                    btn.disabled = false;
                    btn.textContent = 'Generate summary';
                    var err = document.createElement('div');
                    err.className = 'err';
                    err.textContent = 'Error: ' + (e && e.message ? e.message : e);
                    btn.parentElement.appendChild(err);
                });
        });
    }

    function backToList() {
        if (detailEl) detailEl.style.display = 'none';
        listEl.style.display = '';
        currentMeeting = null;
    }

    createDialog();
})();
)JS";