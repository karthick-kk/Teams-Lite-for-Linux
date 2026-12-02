#pragma once

// TFL Sidecar IPC — shared helper that routes all sidecar HTTP traffic through
// cefQuery (browser-process IPC) instead of page-level fetch()/EventSource().
//
// Why: Teams delivers CSP via a <meta> tag whose connect-src blocks
// fetch/EventSource to http://127.0.0.1.  cefQuery is an IPC channel that
// CSP cannot see, so all sidecar communication flows through it.
//
// Injected BEFORE call-detector, overlay, and history on every page load.
// Idempotent: safe to inject multiple times.
//
// Usage from JS:
//   window.__tflSidecar('GET', '/record/status')
//       .then(function(resp) { /* resp = {status: 200, body: {...}} */ });
//
//   window.__tflSidecar('POST', '/record/start', {title: 'Meeting'})
//       .then(function(resp) { ... });
inline const char* kSidecarIPCJS = R"JS(
(function() {
    if (window.__tflSidecar) return;

    function sidecarFetch(method, path, body) {
        return new Promise(function(resolve, reject) {
            if (!window.cefQuery) {
                reject(new Error('cefQuery not available'));
                return;
            }
            var req = JSON.stringify({
                type: 'sidecar_proxy',
                method: method,
                path: path,
                body: body ? JSON.stringify(body) : ''
            });
            window.cefQuery({
                request: req,
                onSuccess: function(response) {
                    try {
                        var resp = JSON.parse(response);
                        resolve(resp);
                    } catch(e) {
                        reject(new Error('Bad proxy response: ' + e.message));
                    }
                },
                onFailure: function(code, msg) {
                    reject(new Error('Proxy failure ' + code + ': ' + msg));
                }
            });
        });
    }

    // Convenience: resolves with resp.body directly (or null on error).
    window.__tflSidecar = function(method, path, body) {
        return sidecarFetch(method, path, body).then(function(resp) {
            if (resp.status >= 200 && resp.status < 300) {
                return resp.body;
            } else {
                throw new Error('Sidecar ' + method + ' ' + path +
                    ' returned ' + resp.status);
            }
        });
    };

    // Raw variant: resolves with {status, body} so callers can check status.
    window.__tflSidecarRaw = sidecarFetch;

    console.log('[tfl] Sidecar IPC helper installed');
})();
)JS";
