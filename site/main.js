// Each clip plays once when it comes on screen. A button under it pauses it or plays it again:
// the browser's own bar would cover the bottom of the picture, where Utter's circle is.
const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
const phone = matchMedia("(max-width: 720px)");

for (const film of document.querySelectorAll(".film")) {
  const video = film.querySelector("video");
  const toggle = film.querySelector(".toggle");
  const steps = [...film.querySelectorAll(".steps button")];
  const play = () => video.play().catch(() => {});
  const load = () => {
    const name = `clips/${film.dataset.film}${phone.matches ? "-phone" : ""}`;
    video.poster = `${name}.jpg`;
    video.preload = "metadata";
    if (video.getAttribute("src") !== `${name}.mp4`) video.src = `${name}.mp4`;
  };
  const label = () => { toggle.textContent = video.ended ? "Play again" : video.paused ? "Play" : "Pause"; };
  const light = () => {
    const at = steps.findLastIndex((step) => video.currentTime >= Number(step.dataset.at));
    steps.forEach((step, i) => { if (i === at) step.setAttribute("aria-current", "step"); else step.removeAttribute("aria-current"); });
  };

  load();
  phone.addEventListener("change", load);
  video.controls = false;
  toggle.hidden = false;
  toggle.addEventListener("click", () => { if (video.paused) play(); else video.pause(); });
  for (const change of ["play", "pause", "ended", "emptied"]) video.addEventListener(change, label);
  for (const change of ["timeupdate", "emptied"]) video.addEventListener(change, light);
  for (const step of steps) step.addEventListener("click", () => { video.currentTime = Number(step.dataset.at); play(); });
  label();
  light();

  if (still) continue;
  const seen = new IntersectionObserver(([entry]) => {
    if (!entry.isIntersecting) return;
    seen.disconnect();
    play();
  }, { threshold: 0.5 });
  seen.observe(video);
}
