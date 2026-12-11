// Applies the cached theme before first paint (no flash). Kept as a file so a strict CSP needs no inline-script hash.
// Cache (src/lib/theme.ts): {mode, light: {var: value}, dark: {…}}, already resolved (device > user > hub default).
(function () {
  try {
    var c = null;
    try {
      c = JSON.parse(localStorage.getItem("appearance-cache") || "null");
    } catch (e) {}
    var t = c && c.mode ? c.mode : localStorage.getItem("theme");
    // light is the default; "system" follows the OS only when someone chose it
    var dark = t === "dark" || (t === "system" && matchMedia("(prefers-color-scheme: dark)").matches);
    var h = document.documentElement;
    h.dataset.theme = dark ? "dark" : "light";
    h.classList.add(dark ? "dark" : "light");
    h.style.colorScheme = dark ? "dark" : "light";
    var v = c && (dark ? c.dark : c.light);
    if (v && typeof v === "object") {
      for (var k in v) {
        // Names and values were validated by the hub; still, only plain tokens go in (CSSOM, never a <style>).
        if (/^[a-z][a-z-]*$/.test(k) && typeof v[k] === "string" && !/[;{}<>\\]/.test(v[k])) h.style.setProperty("--" + k, v[k]);
      }
      if (typeof v.background === "string") {
        var m = document.querySelector('meta[name="theme-color"]');
        if (m) m.setAttribute("content", v.background);
      }
    }
  } catch (e) {}
})();

// iPhone home-screen app (viewport-fit=cover, translucent status bar): iOS reports a layout viewport shorter than the
// screen by about the status bar, so every full-height / fixed layer stopped above the home indicator, leaving a band.
// Expose the real screen height as --app-h (styles.css uses it only in standalone mode).
(function () {
  try {
    if (!/iPhone|iPod/.test(navigator.userAgent) || !matchMedia("(display-mode: standalone)").matches) return;
    var root = document.documentElement;
    var set = function () {
      var landscape = innerWidth > innerHeight;
      var h = landscape ? Math.min(screen.width, screen.height) : Math.max(screen.width, screen.height);
      // Keyboard open: the visual viewport shrinks, the layout must not (iOS scrolls the focused field into view).
      root.style.setProperty("--app-h", Math.max(h, innerHeight) + "px");
    };
    set();
    addEventListener("resize", set);
    addEventListener("orientationchange", set);
  } catch (e) {}
})();
