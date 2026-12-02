#pragma once

// TFL Recording History — floating dialog listing past recordings with
// transcript + LLM summary view. Injected at OnLoadEnd alongside the overlay.
// Uses the same closed-shadow-DOM isolation as overlay.h.
//
// All sidecar HTTP goes through window.__tflSidecar (cefQuery IPC bridge),
// bypassing Teams' meta-tag CSP connect-src block on 127.0.0.1. Uses DOM
// APIs (createElement/textContent) exclusively — no innerHTML assignment,
// which Teams' require-trusted-types-for 'script' CSP would block.
inline const char* kHistoryJS = R"JS(
(function() {
    if (window.__tflHistory) return;
    window.__tflHistory = true;

    var root = null;       // shadow root
    var dialogEl = null;   // host element
    var listEl = null;
    var detailEl = null;
    var currentMeeting = null;

    function clearChildren(el) {
        while (el && el.firstChild) el.removeChild(el.firstChild);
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

    // Format an ISO 8601 timestamp (e.g. "2026-12-02T15:22:43Z") as
    // "Dec 2, 2026 · 15:22" in the user's local timezone.
    function formatDateTime(isoStr) {
        if (!isoStr) return '';
        var d = new Date(isoStr);
        if (isNaN(d.getTime())) return '';
        var datePart = d.toLocaleDateString(undefined, {year:'numeric', month:'short', day:'numeric'});
        var timePart = d.toLocaleTimeString(undefined, {hour:'2-digit', minute:'2-digit', hour12: false});
        return datePart + ' \u00b7 ' + timePart;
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
            '.item .del { float:right; background:none; border:none; cursor:pointer;',
            '  color:rgba(255,255,255,0.3); font-size:14px; padding:0 4px; }',
            '.item .del:hover { color:#e05252; }',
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
            '.summary-md { line-height: 1.5; }',
            '.summary-md h1 { margin: 16px 0 8px; font-size: 15px; font-weight: 600; }',
            '.summary-md h2 { margin: 16px 0 8px; font-size: 14px; font-weight: 600; }',
            '.summary-md h3 { margin: 16px 0 8px; font-size: 11px; font-weight: 600;',
            '  text-transform: uppercase; letter-spacing: 0.5px; color: rgba(255,255,255,0.55); }',
            '.summary-md h1:first-child, .summary-md h2:first-child, .summary-md h3:first-child { margin-top: 0; }',
            '.summary-md p { margin: 0 0 10px; }',
            '.summary-md ul { margin: 0 0 10px; padding-left: 18px; }',
            '.summary-md li { margin-bottom: 4px; }',
            '.summary-md strong { color: #fff; font-weight: 600; }',
            '.summary-md code { background: rgba(255,255,255,0.08); border-radius: 3px;',
            '  padding: 1px 4px; font-family: ui-monospace, monospace; font-size: 11px; }',
            '.summary-md table { border-collapse: collapse; width:100%; font-size:11px; margin: 4px 0 12px; }',
            '.summary-md th,.summary-md td { border:1px solid rgba(255,255,255,0.15); padding:4px 6px;',
            '  text-align:left; vertical-align: top; }',
            '.summary-md th { background: rgba(255,255,255,0.06); font-weight: 600; }',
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
        // Reset to the list view — a previous session may have left the
        // detail view up (list hidden), which made the panel appear blank.
        if (listEl) listEl.style.display = '';
        if (detailEl) detailEl.style.display = 'none';
        currentMeeting = null;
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
        if (!window.__tflSidecar) { showEmpty('Recorder not running'); return; }
        window.__tflSidecar('GET', '/recordings')
            .then(function(data) {
                renderList((data && data.entries) || []);
            })
            .catch(function() { showEmpty('Failed to load recordings'); });
    }

    function showEmpty(msg) {
        clearChildren(listEl);
        var div = document.createElement('div');
        div.className = 'empty';
        div.textContent = msg;
        listEl.appendChild(div);
    }

    function renderList(entries) {
        clearChildren(listEl);
        if (!entries.length) { showEmpty('No recordings yet'); return; }
        entries.forEach(function(e) {
            var item = document.createElement('div');
            item.className = 'item';
            // Trash button (floats right) — stops propagation so the entry
            // click (openDetail) doesn't fire alongside the delete.
            var del = document.createElement('button');
            del.className = 'del';
            del.textContent = '\uD83D\uDDD1'; // 🗑 (surrogate pair for U+1F5D1)
            del.title = 'Delete recording';
            del.addEventListener('click', function(ev) {
                ev.stopPropagation();
                if (!confirm('Delete this recording? This cannot be undone.')) return;
                if (!window.__tflSidecar) return;
                window.__tflSidecar('DELETE', '/recordings/' + encodeURIComponent(e.meeting_id))
                    .then(function() { refresh(); })
                    .catch(function(err) {
                        console.error('[tfl] delete failed:', err);
                        alert('Failed to delete: ' + (err.message || err));
                    });
            });
            item.appendChild(del);
            var title = document.createElement('div');
            title.className = 'title';
            title.textContent = e.title;
            item.appendChild(title);
            var meta = document.createElement('div');
            meta.className = 'meta';
            // Prefer created_at (has time-of-day) over the date-only field.
            var parts = [e.created_at ? formatDateTime(e.created_at) : formatDate(e.date)];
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
        if (!window.__tflSidecar) return;
        window.__tflSidecar('GET', '/recordings/' + encodeURIComponent(entry.meeting_id))
            .then(function(data) { renderDetail(entry, data); })
            .catch(function() { renderDetail(entry, null); });
    }

    // --- Markdown renderer (DOM APIs only) ---
    //
    // Teams' CSP (require-trusted-types-for 'script') blocks innerHTML, so the
    // LLM's markdown report is parsed into DOM nodes by hand. Supports the
    // subset the summary prompt produces: **bold** headings, paragraphs,
    // bullet lists, inline **bold** / `code`, and pipe tables.

    // Parse inline markdown (bold + code) into a document fragment.
    function inlineMd(text, parent) {
        var i = 0;
        while (i < text.length) {
            var bold = text.indexOf('**', i);
            var code = text.indexOf('`', i);
            var next = -1;
            var kind = null;
            if (bold !== -1 && (code === -1 || bold < code)) { next = bold; kind = 'bold'; }
            else if (code !== -1) { next = code; kind = 'code'; }

            if (next === -1) {
                parent.appendChild(document.createTextNode(text.slice(i)));
                return;
            }
            if (next > i) parent.appendChild(document.createTextNode(text.slice(i, next)));

            if (kind === 'bold') {
                var endBold = text.indexOf('**', next + 2);
                if (endBold === -1) {
                    parent.appendChild(document.createTextNode(text.slice(next)));
                    return;
                }
                var strong = document.createElement('strong');
                strong.textContent = text.slice(next + 2, endBold);
                parent.appendChild(strong);
                i = endBold + 2;
            } else {
                var endCode = text.indexOf('`', next + 1);
                if (endCode === -1) {
                    parent.appendChild(document.createTextNode(text.slice(next)));
                    return;
                }
                var codeEl = document.createElement('code');
                codeEl.textContent = text.slice(next + 1, endCode);
                parent.appendChild(codeEl);
                i = endCode + 1;
            }
        }
    }

    // Split a markdown table row into trimmed cell strings.
    function tableCells(line) {
        var t = line.trim();
        if (t.charAt(0) === '|') t = t.slice(1);
        if (t.charAt(t.length - 1) === '|') t = t.slice(0, -1);
        return t.split('|').map(function(c) { return c.trim(); });
    }

    function isTableSeparator(line) {
        // e.g. | --- | --- | or |:---|---|
        return /^\s*\|?[\s:|-]+\|?\s*$/.test(line) && line.indexOf('-') !== -1;
    }

    // Render markdown text into container (a DocumentFragment or element).
    function renderMarkdown(md, container) {
        var lines = String(md || '').replace(/\r\n/g, '\n').split('\n');
        var i = 0;

        function isBlockStart(line) {
            return /^\s*#/.test(line) || /^\s*[-*]\s+/.test(line) ||
                   /^\s*\|/.test(line) || line.trim() === '';
        }

        while (i < lines.length) {
            var line = lines[i];

            if (line.trim() === '') { i++; continue; }

            // Heading: #, ##, ###
            var hm = line.match(/^\s*(#{1,6})\s+(.*)$/);
            if (hm) {
                var level = Math.min(hm[1].length, 3);
                var h = document.createElement('h' + level);
                inlineMd(hm[2], h);
                container.appendChild(h);
                i++;
                continue;
            }

            // Table: header line followed by separator line
            if (/^\s*\|/.test(line) && i + 1 < lines.length && isTableSeparator(lines[i + 1])) {
                var table = document.createElement('table');
                var thead = document.createElement('thead');
                var tr = document.createElement('tr');
                tableCells(line).forEach(function(cell) {
                    var th = document.createElement('th');
                    inlineMd(cell, th);
                    tr.appendChild(th);
                });
                thead.appendChild(tr);
                table.appendChild(thead);
                i += 2;

                var tbody = document.createElement('tbody');
                while (i < lines.length && /^\s*\|/.test(lines[i])) {
                    var row = document.createElement('tr');
                    tableCells(lines[i]).forEach(function(cell) {
                        var td = document.createElement('td');
                        inlineMd(cell, td);
                        row.appendChild(td);
                    });
                    tbody.appendChild(row);
                    i++;
                }
                table.appendChild(tbody);
                container.appendChild(table);
                continue;
            }

            // Bullet list
            if (/^\s*[-*]\s+/.test(line)) {
                var ul = document.createElement('ul');
                while (i < lines.length && /^\s*[-*]\s+/.test(lines[i])) {
                    var li = document.createElement('li');
                    inlineMd(lines[i].replace(/^\s*[-*]\s+/, ''), li);
                    ul.appendChild(li);
                    i++;
                }
                container.appendChild(ul);
                continue;
            }

            // Paragraph: consecutive non-block lines.
            var p = document.createElement('p');
            var paraLines = [];
            while (i < lines.length && !isBlockStart(lines[i])) {
                paraLines.push(lines[i]);
                i++;
            }
            inlineMd(paraLines.join(' '), p);
            container.appendChild(p);
        }
    }

    // Build a rendered-markdown element.
    function markdownEl(md) {
        var div = document.createElement('div');
        div.className = 'summary-md';
        renderMarkdown(md, div);
        return div;
    }

    function renderDetail(entry, data) {
        listEl.style.display = 'none';

        if (!detailEl) {
            detailEl = document.createElement('div');
            detailEl.className = 'detail';
            // Append to wrap (the flex column that fills the dialog), not
            // root — as a sibling of the height:100% wrap it rendered
            // below the visible area and the detail view looked blank.
            var wrap = root.querySelector('.wrap');
            (wrap || root).appendChild(detailEl);
        }
        detailEl.style.display = '';
        clearChildren(detailEl);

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
        meta.textContent = (entry.created_at ? formatDateTime(entry.created_at) : formatDate(entry.date)) +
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
            clearChildren(body);
            if (!transcript.length) {
                var empty = document.createElement('div');
                empty.className = 'empty';
                empty.textContent = 'No transcript available';
                body.appendChild(empty);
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
            clearChildren(body);
            if (summary) {
                var div = document.createElement('div');
                div.className = 'summary-md';
                renderMarkdown(summary, div);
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
        if (!window.__tflSidecar) {
            btn.textContent = 'Recorder not running';
            return;
        }
        // Capture the parent BEFORE the async callback — btn.remove() inside
        // the .then() detaches btn from the DOM, making btn.parentElement null.
        var body = btn.parentElement;
        window.__tflSidecar('POST', '/recordings/' + encodeURIComponent(meetingId) + '/summarize')
            .then(function(data) {
                btn.remove();
                var div = document.createElement('div');
                div.className = 'summary-md';
                renderMarkdown((data && data.summary) || '', div);
                body.appendChild(div);
                if (currentMeeting) currentMeeting.has_summary = true;
            })
            .catch(function(e) {
                btn.disabled = false;
                btn.textContent = 'Generate summary';
                var err = document.createElement('div');
                err.className = 'err';
                err.textContent = 'Error: ' + (e && e.message ? e.message : e);
                body.appendChild(err);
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