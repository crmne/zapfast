// The home page: the install block opens on the visitor's system, and the
// launch film takes the screenshots' place. The theme copies the Linux line.
(function () {
  "use strict";

  function platform() {
    var p = ((navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || "").toLowerCase();
    var ua = navigator.userAgent.toLowerCase();
    if (/android|iphone|ipad|ipod/.test(ua)) return "linux";
    if (p.indexOf("win") === 0 || ua.indexOf("windows") >= 0) return "windows";
    if (p.indexOf("mac") === 0 || ua.indexOf("mac os") >= 0) return "macos";
    return "linux";
  }

  var os = platform();

  // Each install block: three tabs, the visitor's system picked first.
  // Without scripts every pane shows, one under the other.
  document.querySelectorAll("[data-zf-install]").forEach(function (box) {
    var tabs = box.querySelectorAll("[data-zf-tab]");
    var panes = box.querySelectorAll("[data-zf-pane]");
    function pick(name) {
      tabs.forEach(function (t) { t.setAttribute("aria-selected", t.dataset.zfTab === name ? "true" : "false"); });
      panes.forEach(function (p) { p.hidden = p.dataset.zfPane !== name; });
    }
    tabs.forEach(function (t) { t.addEventListener("click", function () { pick(t.dataset.zfTab); }); });
    box.classList.add("zf-install-tabbed");
    pick(os);

    var windows = box.querySelector("[data-zf-windows]");
    if (os === "windows" && windows && navigator.userAgentData && navigator.userAgentData.getHighEntropyValues) {
      navigator.userAgentData.getHighEntropyValues(["architecture"]).then(function (v) {
        if (v.architecture === "arm") {
          windows.href = windows.dataset.arm;
          box.querySelector("[data-zf-windows-note]").textContent = box.querySelector("[data-zf-windows-note]").textContent.replace("Windows installer", "Windows on ARM installer");
        }
      }).catch(function () {});
    }
  });

  // The film takes the screenshots' place where scripts run; they stay
  // where scripts don't, and come back if the film can't play.
  var slot = document.querySelector("[data-zf-film]");
  if (slot && slot.dataset.src) {
    var shots = Array.prototype.slice.call(slot.children);
    var film = document.createElement("video");
    film.className = "zf-film";
    film.width = 1280;
    film.height = 720;
    film.controls = true;
    film.muted = true;
    film.loop = true;
    film.playsInline = true;
    film.preload = "metadata";
    film.poster = slot.dataset.poster;
    film.setAttribute("aria-label", slot.dataset.label);
    film.src = slot.dataset.src;
    film.addEventListener("error", function () { slot.replaceChildren.apply(slot, shots); });
    slot.replaceChildren(film);
    var still = window.matchMedia("(prefers-reduced-motion: reduce)");
    if (!still.matches) film.play().catch(function () {});
  }
})();
