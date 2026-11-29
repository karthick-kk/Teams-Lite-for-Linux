#include "theme.h"
#include <filesystem>
#include <fstream>
#include <sstream>
#include <algorithm>
#include <cstdio>
#include <unistd.h>

namespace fs = std::filesystem;

static std::string get_exe_dir() {
    char buf[4096];
    ssize_t len = readlink("/proc/self/exe", buf, sizeof(buf) - 1);
    if (len <= 0) return "";
    buf[len] = '\0';
    return fs::path(buf).parent_path().string();
}

static std::vector<std::string> get_theme_dirs() {
    std::string exe_dir = get_exe_dir();
    std::vector<std::string> dirs;
    if (!exe_dir.empty()) {
        dirs.push_back(exe_dir + "/themes");
        dirs.push_back(exe_dir + "/../data/themes");
    }
    dirs.push_back("/usr/lib/tfl/themes");
    dirs.push_back("/usr/share/tfl/themes");
    return dirs;
}

std::string theme_find_path(const std::string& theme_name) {
    if (theme_name.empty() || theme_name == "none") return "";
    if (theme_name.find('/') != std::string::npos ||
        theme_name.find('\\') != std::string::npos ||
        theme_name.find("..") != std::string::npos)
        return "";

    std::string filename = theme_name + ".css";
    for (const auto& dir : get_theme_dirs()) {
        std::string path = dir + "/" + filename;
        if (fs::exists(path)) {
            return fs::canonical(path).string();
        }
    }
    return "";
}

std::string theme_load_css(const std::string& theme_name) {
    std::string path = theme_find_path(theme_name);
    if (path.empty()) return "";

    std::ifstream file(path);
    if (!file.is_open()) return "";

    std::ostringstream ss;
    ss << file.rdbuf();
    return ss.str();
}

std::vector<std::string> theme_list_available() {
    std::vector<std::string> themes;

    for (const auto& dir : get_theme_dirs()) {
        if (!fs::exists(dir) || !fs::is_directory(dir)) continue;

        for (const auto& entry : fs::directory_iterator(dir)) {
            if (entry.path().extension() == ".css") {
                std::string name = entry.path().stem().string();
                // Avoid duplicates
                if (std::find(themes.begin(), themes.end(), name) == themes.end()) {
                    themes.push_back(name);
                }
            }
        }
    }

    std::sort(themes.begin(), themes.end());
    return themes;
}

static std::string escape_css_for_js(const std::string& css) {
    std::string escaped;
    for (char c : css) {
        if (c == '\\') escaped += "\\\\";
        else if (c == '\'') escaped += "\\'";
        else if (c == '\n') escaped += "\\n";
        else if (c == '\r') continue;
        else escaped += c;
    }
    return escaped;
}

// Parse CSS variable declarations from theme CSS
// Returns pairs of (variable-name, value)
// Strip CSS comments so they cannot confuse declaration scanning
static std::string strip_css_comments(const std::string& css) {
    std::string out;
    out.reserve(css.size());
    size_t i = 0;
    while (i < css.size()) {
        if (i + 1 < css.size() && css[i] == '/' && css[i + 1] == '*') {
            auto end = css.find("*/", i + 2);
            if (end == std::string::npos) break;
            i = end + 2;
            out += ' ';
            continue;
        }
        out += css[i++];
    }
    return out;
}

static std::vector<std::pair<std::string, std::string>> parse_css_vars(const std::string& css) {
    std::vector<std::pair<std::string, std::string>> vars;
    const std::string src = strip_css_comments(css);
    size_t pos = 0;
    while (pos < src.size()) {
        // Find --varName
        auto dash = src.find("--", pos);
        if (dash == std::string::npos) break;

        // A custom property declaration must be preceded by '{' or ';' —
        // i.e. it sits at the start of a declaration. This skips matches
        // inside selectors (e.g. [style*="var(--colorBrand...)"]) and inside
        // var() function calls.
        if (dash > 0) {
            size_t p = dash - 1;
            while (p > 0 && (src[p] == ' ' || src[p] == '\t' || src[p] == '\n' || src[p] == '\r'))
                --p;
            char prev = src[p];
            if (prev != '{' && prev != ';') {
                pos = dash + 2;
                continue;
            }
        }

        // Find the colon
        auto colon = src.find(':', dash);
        if (colon == std::string::npos) break;

        std::string name = src.substr(dash, colon - dash);
        // Trim name
        while (!name.empty() && (name.back() == ' ' || name.back() == '\t')) name.pop_back();

        // Find the value (up to ; or })
        auto val_start = colon + 1;
        auto val_end = src.find_first_of(";}", val_start);
        if (val_end == std::string::npos) val_end = src.size();

        std::string value = src.substr(val_start, val_end - val_start);
        // Trim value and remove !important
        while (!value.empty() && (value.front() == ' ' || value.front() == '\t')) value.erase(0, 1);
        while (!value.empty() && (value.back() == ' ' || value.back() == '\t')) value.pop_back();
        auto imp = value.find("!important");
        if (imp != std::string::npos) {
            value = value.substr(0, imp);
            while (!value.empty() && (value.back() == ' ' || value.back() == '\t')) value.pop_back();
        }

        if (!name.empty() && !value.empty()) {
            vars.emplace_back(name, value);
        }

        pos = val_end + 1;
    }
    return vars;
}

// Build a stylesheet that force-applies every theme variable with !important
// at high specificity. Griffel/Fluent UI swaps CSS variables on
// .fui-FluentProvider and body, so :root alone is not enough — Teams re-renders
// kept winning over our appended <style>. This block outranks those rules
// because it targets all of them with !important.
//
// This is what keeps the theme stable over time: it is declarative, so it
// applies to DOM nodes that do not exist yet. The element scanner below only
// has to handle hardcoded rgb() literals.
static std::string build_vars_override_css(const std::string& css) {
    auto vars = parse_css_vars(css);
    if (vars.empty()) return "";

    std::ostringstream out;
    out << ":root,html,body,.fui-FluentProvider,[class*=\"fui-FluentProvider\"],"
           "[class*=\"fui-Theme\"],[data-tfl-theme-scope]{";
    for (const auto& [name, value] : vars) {
        out << name << ":" << value << "!important;";
    }
    out << "}";
    return out.str();
}

// Helper to build the color map JS object string
static std::string build_color_map_js(const std::string& css) {
    auto vars = parse_css_vars(css);
    std::string brand = "#E95420", brandHover = "#D44B1C", brandFg = "#F18A5F";
    std::string bubbleBg = "#3B1035";
    for (const auto& [name, value] : vars) {
        if (name == "--colorBrandBackground") brand = value;
        else if (name == "--colorBrandBackgroundHover") brandHover = value;
        else if (name == "--colorBrandForeground1") brandFg = value;
        else if (name == "--tflBubbleBackground") bubbleBg = value;
    }
    return "{"
        "'rgb(127, 133, 245)':'" + brandFg + "',"
        "'rgb(117, 121, 235)':'" + brandFg + "',"
        "'rgb(146, 153, 247)':'" + brandFg + "',"
        "'rgb(91, 95, 199)':'" + brand + "',"
        "'rgb(79, 82, 178)':'" + brandHover + "',"
        "'rgb(68, 71, 145)':'" + bubbleBg + "',"
        "'rgb(61, 62, 120)':'" + bubbleBg + "',"
        "'rgb(56, 57, 102)':'" + bubbleBg + "',"
        "'rgb(43, 43, 64)':'" + bubbleBg + "',"
        "'rgb(232, 235, 250)':'" + brandFg + "',"
        "'rgb(98, 100, 167)':'" + brand + "'"
        "}";
}

// Build the two literal-color maps used by the element scanner.
static std::string build_scanner_maps_js(const std::string& css) {
    auto vars = parse_css_vars(css);
    std::string brand = "#E95420", brandFg = "#F18A5F";
    std::string bubbleBg = "#3B1035";
    for (const auto& [name, value] : vars) {
        if (name == "--colorBrandBackground") brand = value;
        else if (name == "--colorBrandForeground1") brandFg = value;
        else if (name == "--tflBubbleBackground") bubbleBg = value;
    }

    return
        // Foreground / accent literals
        "var map={"
        "'rgb(127, 133, 245)':'" + brandFg + "',"
        "'rgb(117, 121, 235)':'" + brandFg + "',"
        "'rgb(146, 153, 247)':'" + brandFg + "',"
        "'rgb(91, 95, 199)':'" + brand + "',"
        "'rgb(232, 235, 250)':'" + brandFg + "',"
        "'rgb(98, 100, 167)':'" + brand + "'"
        "};"
        // Backgrounds — message bubbles get a subtler tint
        "var bgMap={"
        "'rgb(127, 133, 245)':'" + brand + "',"
        "'rgb(91, 95, 199)':'" + brand + "',"
        "'rgb(79, 82, 178)':'" + bubbleBg + "',"
        "'rgb(68, 71, 145)':'" + bubbleBg + "',"
        "'rgb(61, 62, 120)':'" + bubbleBg + "',"
        "'rgb(56, 57, 102)':'" + bubbleBg + "',"
        "'rgb(98, 100, 167)':'" + bubbleBg + "',"
        "'rgb(43, 43, 64)':'" + bubbleBg + "'"
        "};"
        "var brandFill='" + brand + "';";
}

// Runs in OnLoadStart — before Teams' JS bootstraps.
//
// Installs everything that must outlive a single render pass:
//   1. Rewrites of CSSStyleSheet insertion APIs (insertRule/addRule/replaceSync/
//      replace) so Griffel rules are themed as they are created.
//   2. A MutationObserver that themes nodes added later — new messages,
//      switched chats, virtualized lists, lazy-loaded panels. This replaces the
//      old fixed-count setTimeout scanner, which stopped after ~90s and let the
//      UI drift back to stock colors mid-session.
std::string theme_get_hook_js(const std::string& css) {
    std::string colorMapJs = build_color_map_js(css);
    std::string mapsJs = build_scanner_maps_js(css);
    std::string varsCss = escape_css_for_js(build_vars_override_css(css));
    std::string fullCss = escape_css_for_js(css);

    return "(function(){"
           "if(window.__tflThemeHookInstalled)return;"
           "window.__tflThemeHookInstalled=true;"
           "window.__tflCss='" + fullCss + "';"

           "var colorMap=" + colorMapJs + ";"
           + mapsJs +

           "function remap(text){"
           "  for(var k in colorMap){"
           "    if(text.indexOf(k)!==-1)text=text.split(k).join(colorMap[k]);"
           "  }"
           "  return text;"
           "}"

           // --- CSSOM insertion hooks ---
           "var origInsertRule=CSSStyleSheet.prototype.insertRule;"
           "CSSStyleSheet.prototype.insertRule=function(rule,index){"
           "  try{if(typeof rule==='string')rule=remap(rule);}catch(e){}"
           "  return origInsertRule.call(this,rule,index);"
           "};"
           "window.__tfl_origInsertRule=origInsertRule;"
           "window.__tfl_colorMap=colorMap;"

           // Legacy API, still used by some of Teams' older bundles
           "if(CSSStyleSheet.prototype.addRule){"
           "  var origAddRule=CSSStyleSheet.prototype.addRule;"
           "  CSSStyleSheet.prototype.addRule=function(sel,decl,index){"
           "    try{"
           "      if(typeof sel==='string')sel=remap(sel);"
           "      if(typeof decl==='string')decl=remap(decl);"
           "    }catch(e){}"
           "    return origAddRule.call(this,sel,decl,index);"
           "  };"
           "}"

           // Constructable stylesheets — used by modern Griffel
           "if(CSSStyleSheet.prototype.replaceSync){"
           "  var origReplaceSync=CSSStyleSheet.prototype.replaceSync;"
           "  CSSStyleSheet.prototype.replaceSync=function(text){"
           "    try{if(typeof text==='string')text=remap(text);}catch(e){}"
           "    return origReplaceSync.call(this,text);"
           "  };"
           "}"
           "if(CSSStyleSheet.prototype.replace){"
           "  var origReplace=CSSStyleSheet.prototype.replace;"
           "  CSSStyleSheet.prototype.replace=function(text){"
           "    try{if(typeof text==='string')text=remap(text);}catch(e){}"
           "    return origReplace.call(this,text);"
           "  };"
           "}"

           // --- Element scanner ---
           // Remembers which inline properties we set. The flag alone is not
           // trustworthy: Teams re-renders wipe inline styles, so verify the
           // properties survived before skipping. Only childList is observed,
           // so setting styles here cannot re-trigger the observer.
           "var SVG_TAGS={path:1,circle:1,rect:1,polygon:1,svg:1,use:1,g:1};"
           "function applyTo(el){"
           "  if(!el||el.nodeType!==1)return;"
           "  try{"
           "    if(el.__tflThemed===1&&el.__tflProps){"
           "      var intact=true;"
           "      for(var i=0;i<el.__tflProps.length;i++){"
           "        if(!el.style.getPropertyValue(el.__tflProps[i])){intact=false;break;}"
           "      }"
           "      if(intact)return;"
           "    }"
           "    var s=getComputedStyle(el);"
           "    var applied=[];"
           "    if(map[s.color]){el.style.setProperty('color',map[s.color],'important');applied.push('color');}"
           "    if(bgMap[s.backgroundColor]){el.style.setProperty('background-color',bgMap[s.backgroundColor],'important');applied.push('background-color');}"
           "    if(map[s.borderColor]){el.style.setProperty('border-color',map[s.borderColor],'important');applied.push('border-color');}"
           "    if(map[s.fill]){el.style.setProperty('fill',map[s.fill],'important');applied.push('fill');}"
           "    if(map[s.stroke]){el.style.setProperty('stroke',map[s.stroke],'important');applied.push('stroke');}"
           "    var tag=el.tagName;"
           "    if(tag){tag=tag.toLowerCase();}"
           "    if(SVG_TAGS[tag]){"
           "      var f=el.getAttribute('fill');"
           "      if(f){"
           "        var fl=f.toLowerCase();"
           "        if(fl==='#7f85f5'||fl==='#5b5fc7'||fl==='#7579eb'||fl==='#9299f7'||"
           "           fl==='#444791'||fl==='#4f52b2'||fl==='#6264a7'||fl==='#3d3e78'||fl==='#383966'){"
           "          el.setAttribute('fill',brandFill);"
           "        }"
           "      }"
           "    }"
           "    el.__tflThemed=1;"
           "    el.__tflProps=applied;"
           "  }catch(e){}"
           "}"
           "window.__tflApplyTo=applyTo;"

           "function scanTree(root){"
           "  if(!root)return;"
           "  if(root.nodeType===1)applyTo(root);"
           "  var list=root.querySelectorAll?root.querySelectorAll('*'):[];"
           "  for(var i=0;i<list.length;i++)applyTo(list[i]);"
           "}"
           "window.__tflScanTree=scanTree;"

           // --- Continuous re-theming of new DOM ---
           "function startObserver(){"
           "  if(window.__tflObserver||!document.documentElement)return;"
           "  var pending=[];"
           "  var scheduled=false;"
           "  function flush(){"
           "    scheduled=false;"
           "    var batch=pending;pending=[];"
           "    for(var i=0;i<batch.length;i++){"
           "      var n=batch[i];"
           "      if(n&&n.isConnected)scanTree(n);"
           "    }"
           "  }"
           "  var obs=new MutationObserver(function(records){"
           "    for(var i=0;i<records.length;i++){"
           "      var added=records[i].addedNodes;"
           "      for(var j=0;j<added.length;j++)pending.push(added[j]);"
           "    }"
           "    if(pending.length&&!scheduled){"
           "      scheduled=true;"
           "      setTimeout(flush,120);"
           "    }"
           "  });"
           "  obs.observe(document.documentElement,{childList:true,subtree:true});"
           "  window.__tflObserver=obs;"
           "}"
           "if(document.documentElement){startObserver();}"
           "else{document.addEventListener('DOMContentLoaded',startObserver,{once:true});}"

           // --- Stylesheet recovery + slow safety sweep ---
           // Teams occasionally replaces <head> content; re-add our style tags if
           // they disappear, and re-scan anything a re-render reset.
           "var varsCss='" + varsCss + "';"
           "function ensureStyles(){"
           "  if(!document.head)return;"
           "  if(!document.getElementById('tfl-theme-vars')){"
           "    var v=document.createElement('style');"
           "    v.id='tfl-theme-vars';"
           "    v.textContent=varsCss;"
           "    document.head.appendChild(v);"
           "  }"
           "  if(window.__tflCss&&!document.getElementById('tfl-theme')){"
           "    var el=document.createElement('style');"
           "    el.id='tfl-theme';"
           "    el.textContent=window.__tflCss;"
           "    document.head.appendChild(el);"
           "  }"
           "}"
           "window.__tflEnsureStyles=ensureStyles;"
           "function sweep(){"
           "  ensureStyles();"
           "  if(!document.body)return;"
           "  var all=document.body.querySelectorAll('*');"
           "  for(var i=0;i<all.length;i++)applyTo(all[i]);"
           "}"
           "setInterval(sweep,15000);"
           "})();";
}

// Runs in OnLoadEnd — after page load.
// Injects the theme CSS itself and kicks off a first full scan. All long-lived
// machinery (hooks, observer, sweeps) already came from theme_get_hook_js.
std::string theme_get_inject_js(const std::string& css) {
    std::string escaped_full = escape_css_for_js(css);
    std::string varsCss = escape_css_for_js(build_vars_override_css(css));
    std::string colorMapJs = build_color_map_js(css);

    std::string js =
        "(function(){"

        // Make the raw CSS available for the self-healing style check
        "window.__tflCss='" + escaped_full + "';"

        // Part 1: high-specificity variable overrides. Declarative, so new DOM
        // inherits themed values automatically.
        "(function(){"
        "  if(!document.head)return;"
        "  var v=document.getElementById('tfl-theme-vars');"
        "  if(!v){v=document.createElement('style');v.id='tfl-theme-vars';document.head.appendChild(v);}"
        "  v.textContent='" + varsCss + "';"
        "})();"

        // Part 2: the theme CSS file itself
        "(function(){"
        "  if(!document.head)return;"
        "  var el=document.getElementById('tfl-theme');"
        "  if(!el){el=document.createElement('style');el.id='tfl-theme';document.head.appendChild(el);}"
        "  el.textContent='" + escaped_full + "';"
        "})();"

        // Part 3: initial full scan (no-op if the hook already themed things)
        "(function(){"
        "  if(window.__tflScanTree&&document.body)window.__tflScanTree(document.body);"
        "})();"

        // Part 4: hover rules. Griffel emits these after the first paint, so
        // scan the CSSOM a few times and merge everything we find.
        "(function(){"
        "var map=" + colorMapJs + ";"
        "var bgLike={'rgb(127, 133, 245)':1,'rgb(91, 95, 199)':1,'rgb(79, 82, 178)':1,"
        "'rgb(68, 71, 145)':1,'rgb(61, 62, 120)':1,'rgb(56, 57, 102)':1,'rgb(43, 43, 64)':1};"
        "function collect(){"
        "  var hoverCSS='';"
        "  for(var i=0;i<document.styleSheets.length;i++){"
        "    try{"
        "      var rules=document.styleSheets[i].cssRules;"
        "      if(!rules)continue;"
        "      for(var j=0;j<rules.length;j++){"
        "        var r=rules[j];"
        "        if(!r.selectorText||r.selectorText.indexOf(':hover')===-1)continue;"
        "        var text=r.cssText;"
        "        var changed=false;"
        "        for(var k in map){"
        "          if(text.indexOf(k)!==-1){text=text.split(k).join(map[k]);changed=true;}"
        "        }"
        "        if(changed)hoverCSS+=text+'\\n';"
        "      }"
        "    }catch(e){}"
        "  }"
        "  if(!hoverCSS)return;"
        "  var hel=document.getElementById('tfl-theme-hover');"
        "  if(!hel){hel=document.createElement('style');hel.id='tfl-theme-hover';document.head.appendChild(hel);}"
        "  hel.textContent=hoverCSS;"
        "}"
        "setTimeout(collect,6000);"
        "setTimeout(collect,30000);"
        "})();"

        "})();";

    return js;
}

std::string theme_get_remove_js() {
    // No need to clean up — ApplyTheme reloads the page
    return "";
}
