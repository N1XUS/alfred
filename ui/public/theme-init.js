// Applies the stored theme before first paint (no flash). Kept as a file so a strict CSP needs no inline-script hash.
(function () {
  try {
    var t = localStorage.getItem("theme");
    // light is the default; "system" follows the OS only when the user chose it
    var dark = t === "dark" || (t === "system" && matchMedia("(prefers-color-scheme: dark)").matches);
    var h = document.documentElement;
    h.dataset.theme = dark ? "dark" : "light";
    h.classList.add(dark ? "dark" : "light");
    h.style.colorScheme = dark ? "dark" : "light";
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
