#pragma once

// TFL Settings — floating dialog for configuring the LLM summarization
// endpoint (OpenAI-compatible base URL, API key, model ID). Injected at
// OnLoadEnd alongside the overlay and history panes. Uses the same closed
// shadow-DOM isolation and DOM-API-only patterns (no innerHTML — Teams'
// require-trusted-types-for 'script' CSP would block it).
//
// All sidecar HTTP goes through window.__tflSidecar (cefQuery IPC bridge).
inline const char* kSettingsJS = R"JS(
(function() {
    if (window.__tflSettings) return;
    window.__tflSettings = true;

    var dialogEl = null;
    var root = null;
    var endpointInput = null;
    var apiKeyInput = null;
    var modelInput = null;
    var statusEl = null;

    function createDialog() {
        if (dialogEl && document.body.contains(dialogEl)) return;
        dialogEl = document.createElement('div');
        dialogEl.id = 'tfl-settings';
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
            '.body { flex:1; overflow-y:auto; padding: 12px; }',
            '.field { margin-bottom: 14px; }',
            '.field label { display:block; font-size:11px; color:rgba(255,255,255,0.5); margin-bottom:4px;',
            '  text-transform: uppercase; letter-spacing:0.5px; }',
            '.field input { width:100%; box-sizing:border-box; padding:8px 10px;',
            '  background:rgba(255,255,255,0.06); border:1px solid rgba(255,255,255,0.15);',
            '  border-radius:6px; color:#fff; font-size:13px; font-family:inherit; }',
            '.field input:focus { outline:none; border-color:#4da3ff; }',
            '.field .hint { font-size:10px; color:rgba(255,255,255,0.35); margin-top:4px; }',
            '.actions { display:flex; gap:8px; margin-top:8px; }',
            '.btn { flex:1; padding:9px; border:none; border-radius:6px; cursor:pointer;',
            '  font-size:13px; font-family:inherit; text-align:center; }',
            '.btn-primary { background:#2d6cdf; color:#fff; }',
            '.btn-primary:hover { background:#3d7cef; }',
            '.btn-secondary { background:rgba(255,255,255,0.1); color:rgba(255,255,255,0.8); }',
            '.btn-secondary:hover { background:rgba(255,255,255,0.15); }',
            '.btn:disabled { opacity:0.5; cursor:default; }',
            '.status { margin-top:10px; font-size:12px; padding:8px 10px; border-radius:6px;',
            '  display:none; }',
            '.status.ok { display:block; background:rgba(77,163,255,0.15); color:#4da3ff; }',
            '.status.err { display:block; background:rgba(224,82,82,0.15); color:#e05252; }',
            '.status.info { display:block; background:rgba(255,255,255,0.08); color:rgba(255,255,255,0.6); }',
        ].join('\n');
        root.appendChild(style);

        var wrap = document.createElement('div');
        wrap.className = 'wrap';
        root.appendChild(wrap);

        var head = document.createElement('div');
        head.className = 'head';
        var h2 = document.createElement('h2');
        h2.textContent = 'LLM Settings';
        var close = document.createElement('button');
        close.className = 'close';
        close.textContent = '\u2715';
        close.addEventListener('click', function() { hide(); });
        head.appendChild(h2);
        head.appendChild(close);
        wrap.appendChild(head);

        var body = document.createElement('div');
        body.className = 'body';
        wrap.appendChild(body);

        // Endpoint field
        var endpointField = document.createElement('div');
        endpointField.className = 'field';
        var endpointLabel = document.createElement('label');
        endpointLabel.textContent = 'Base URL';
        endpointInput = document.createElement('input');
        endpointInput.type = 'text';
        endpointInput.placeholder = 'https://api.openai.com/v1';
        endpointInput.autocomplete = 'off';
        endpointInput.spellcheck = false;
        var endpointHint = document.createElement('div');
        endpointHint.className = 'hint';
        endpointHint.textContent = 'OpenAI-compatible endpoint. /v1 is added if missing.';
        endpointField.appendChild(endpointLabel);
        endpointField.appendChild(endpointInput);
        endpointField.appendChild(endpointHint);
        body.appendChild(endpointField);

        // API Key field
        var apiKeyField = document.createElement('div');
        apiKeyField.className = 'field';
        var apiKeyLabel = document.createElement('label');
        apiKeyLabel.textContent = 'API Key';
        apiKeyInput = document.createElement('input');
        apiKeyInput.type = 'password';
        apiKeyInput.placeholder = 'sk-...';
        apiKeyInput.autocomplete = 'off';
        apiKeyInput.spellcheck = false;
        var apiKeyHint = document.createElement('div');
        apiKeyHint.className = 'hint';
        apiKeyHint.textContent = 'Leave empty if your endpoint does not require auth.';
        apiKeyField.appendChild(apiKeyLabel);
        apiKeyField.appendChild(apiKeyInput);
        apiKeyField.appendChild(apiKeyHint);
        body.appendChild(apiKeyField);

        // Model field
        var modelField = document.createElement('div');
        modelField.className = 'field';
        var modelLabel = document.createElement('label');
        modelLabel.textContent = 'Model ID';
        modelInput = document.createElement('input');
        modelInput.type = 'text';
        modelInput.placeholder = 'gpt-4o';
        modelInput.autocomplete = 'off';
        modelInput.spellcheck = false;
        modelField.appendChild(modelLabel);
        modelField.appendChild(modelInput);
        body.appendChild(modelField);

        // Action buttons
        var actions = document.createElement('div');
        actions.className = 'actions';
        var testBtn = document.createElement('button');
        testBtn.className = 'btn btn-secondary';
        testBtn.textContent = 'Test Connection';
        testBtn.addEventListener('click', function() { testConnection(testBtn); });
        var saveBtn = document.createElement('button');
        saveBtn.className = 'btn btn-primary';
        saveBtn.textContent = 'Save';
        saveBtn.addEventListener('click', function() { save(saveBtn); });
        actions.appendChild(testBtn);
        actions.appendChild(saveBtn);
        body.appendChild(actions);

        // Status message area
        statusEl = document.createElement('div');
        statusEl.className = 'status';
        body.appendChild(statusEl);

        document.body.appendChild(dialogEl);
    }

    function show() {
        createDialog();
        dialogEl.style.display = '';
        loadSettings();
    }

    function hide() {
        if (dialogEl) dialogEl.style.display = 'none';
    }

    function isVisible() {
        return dialogEl && dialogEl.style.display !== 'none';
    }

    window.__tflSettingsToggle = function() {
        if (isVisible()) { hide(); } else { show(); }
    };

    function setStatus(cls, msg) {
        if (!statusEl) return;
        statusEl.className = 'status ' + cls;
        statusEl.textContent = msg;
    }

    function loadSettings() {
        if (!window.__tflSidecar) { setStatus('err', 'Recorder not running'); return; }
        setStatus('info', 'Loading...');
        window.__tflSidecar('GET', '/settings/llm').then(function(data) {
            if (!data) return;
            endpointInput.value = data.endpoint || '';
            apiKeyInput.value = data.api_key || '';
            modelInput.value = data.model || '';
            if (data.enabled) {
                setStatus('ok', 'Configured. Summarization is active.');
            } else {
                setStatus('info', 'Not configured. Enter settings to enable summarization.');
            }
        }).catch(function(e) {
            setStatus('err', 'Failed to load: ' + (e && e.message ? e.message : e));
        });
    }

    function save(btn) {
        var payload = {
            endpoint: endpointInput.value.trim(),
            api_key: apiKeyInput.value.trim(),
            model: modelInput.value.trim(),
        };
        if (!payload.endpoint || !payload.model) {
            setStatus('err', 'Base URL and Model ID are required.');
            return;
        }
        btn.disabled = true;
        setStatus('info', 'Saving...');
        window.__tflSidecar('POST', '/settings/llm', payload).then(function(data) {
            btn.disabled = false;
            if (data && data.enabled) {
                setStatus('ok', 'Saved. Summarization is active.');
            } else {
                setStatus('info', 'Saved. Endpoint or model is empty — summarization disabled.');
            }
        }).catch(function(e) {
            btn.disabled = false;
            setStatus('err', 'Save failed: ' + (e && e.message ? e.message : e));
        });
    }

    function testConnection(btn) {
        var payload = {
            endpoint: endpointInput.value.trim(),
            api_key: apiKeyInput.value.trim(),
            model: modelInput.value.trim(),
        };
        if (!payload.endpoint || !payload.model) {
            setStatus('err', 'Base URL and Model ID are required.');
            return;
        }
        // Save first so the test uses the latest values, then test.
        btn.disabled = true;
        setStatus('info', 'Saving and testing...');
        window.__tflSidecar('POST', '/settings/llm', payload).then(function() {
            return window.__tflSidecar('POST', '/settings/llm/test');
        }).then(function(data) {
            btn.disabled = false;
            if (data && data.ok) {
                setStatus('ok', 'Connection successful. Reply: ' + (data.reply || '(empty)'));
            } else {
                setStatus('err', 'Connection failed: ' + (data && data.error ? data.error : 'unknown error'));
            }
        }).catch(function(e) {
            btn.disabled = false;
            setStatus('err', 'Test failed: ' + (e && e.message ? e.message : e));
        });
    }

    createDialog();
})();
)JS";
