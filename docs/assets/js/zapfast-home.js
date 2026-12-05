// The home page: the launch film takes the screenshots' place. The
// theme picks the install tab and copies the Linux line.
(function () {
  "use strict";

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
