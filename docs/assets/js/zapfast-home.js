// The home page: a Download button for the visitor's system, install-line
// tabs with Copy, and the launch film in the screenshot's place.
(function () {
  "use strict";

  function platform() {
    var p = ((navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || "").toLowerCase();
    var ua = navigator.userAgent.toLowerCase();
    if (/android|iphone|ipad|ipod/.test(ua)) return "mobile";
    if (p.indexOf("win") === 0 || ua.indexOf("windows") >= 0) return "windows";
    if (p.indexOf("mac") === 0 || ua.indexOf("mac os") >= 0) return "macos";
    if (p.indexOf("linux") >= 0 || ua.indexOf("linux") >= 0 || ua.indexOf("x11") >= 0) return "linux";
    return "other";
  }

  var os = platform();
  var version = document.querySelector("[data-zf-note]");
  version = version ? (version.textContent.match(/v[\d.]+/) || [""])[0] : "";

  var labels = {
    windows: ["Download for Windows", version + " · Windows installer (.msi)"],
    macos: ["Download for macOS", version + " · Apple Silicon and Intel (.dmg)"],
    linux: ["Download for Linux", version + " · .deb, .rpm, Flatpak, AppImage and more"]
  };

  document.querySelectorAll("[data-zf-download]").forEach(function (box) {
    var label = labels[os];
    if (!label) return;
    var link = box.querySelector("[data-zf-dl]");
    var note = box.querySelector("[data-zf-note]");
    link.href = box.dataset[os];
    link.textContent = label[0];
    note.textContent = label[1];
    if (os === "windows" && navigator.userAgentData && navigator.userAgentData.getHighEntropyValues) {
      navigator.userAgentData.getHighEntropyValues(["architecture"]).then(function (v) {
        if (v.architecture === "arm") {
          link.href = box.dataset.windowsArm;
          note.textContent = version + " · Windows on ARM installer (.msi)";
        }
      }).catch(function () {});
    }
  });

  document.querySelectorAll("[data-zf-install]").forEach(function (box) {
    var tabs = box.querySelectorAll("[role=tab]");
    var code = box.querySelector("[data-zf-cmd]");
    var copy = box.querySelector("[data-zf-copy]");
    function pick(tab) {
      tabs.forEach(function (t) { t.setAttribute("aria-selected", t === tab ? "true" : "false"); });
      code.textContent = tab.dataset.cmd;
      copy.textContent = "Copy";
    }
    tabs.forEach(function (tab) {
      tab.addEventListener("click", function () { pick(tab); });
      if (tab.dataset.os === os) pick(tab);
    });
    copy.addEventListener("click", function () {
      var text = code.textContent;
      var done = function () { copy.textContent = "Copied"; };
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(text).then(done, function () { copy.textContent = "Select and copy"; });
      } else {
        copy.textContent = "Select and copy";
      }
    });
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
