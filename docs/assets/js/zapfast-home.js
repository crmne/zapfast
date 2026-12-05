// The home page: a Download button for the visitor's system, the Linux
// install line's Copy button, and the launch film in the screenshots' place.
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

  var labels = {
    windows: ["Download for Windows", "Windows installer (.msi)"],
    macos: ["Download for Mac", "Apple Silicon and Intel (.dmg)"],
    linux: ["Install on Linux", "run this in a terminal"]
  };

  document.querySelectorAll("[data-zf-download]").forEach(function (box) {
    var version = box.dataset.version;
    var link = box.querySelector("[data-zf-dl]");
    var note = box.querySelector("[data-zf-note]");
    var label = labels[os];
    if (label) {
      link.href = box.dataset[os];
      link.textContent = label[0];
      note.textContent = version + " · " + label[1];
    }
    if (os === "linux") box.querySelector("[data-zf-linux-label]").hidden = true;
    if (os === "windows" && navigator.userAgentData && navigator.userAgentData.getHighEntropyValues) {
      navigator.userAgentData.getHighEntropyValues(["architecture"]).then(function (v) {
        if (v.architecture === "arm") {
          link.href = box.dataset.windowsArm;
          note.textContent = version + " · Windows on ARM installer (.msi)";
        }
      }).catch(function () {});
    }

    var code = box.querySelector("[data-zf-cmd]");
    var copy = box.querySelector("[data-zf-copy]");
    copy.addEventListener("click", function () {
      var done = function () { copy.textContent = "Copied"; };
      var fail = function () { copy.textContent = "Select and copy"; };
      if (navigator.clipboard && navigator.clipboard.writeText) {
        navigator.clipboard.writeText(code.textContent).then(done, fail);
      } else {
        fail();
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
