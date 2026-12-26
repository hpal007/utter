const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
const phone = matchMedia("(max-width: 760px)");
document.documentElement.classList.toggle("js", !still);

// One button stops everything that moves by itself, and starts it again.
let paused = false;
const motion = document.getElementById("motion");
motion.hidden = still;
motion.addEventListener("click", () => {
  paused = !paused;
  document.documentElement.classList.toggle("paused", paused);
  motion.querySelector("span").textContent = paused ? "Play motion" : "Pause motion";
  films.forEach(({ film, video }) => { if (paused) video.pause(); else if (film.seen) video.play().catch(() => {}); });
});

// The heading's word goes between the two scripts.
const names = [...document.getElementById("swap").children];
if (!still) setInterval(() => { if (!paused) names.forEach((name) => name.classList.toggle("on")); }, 2600);

// Sentences in both languages run past under the hero.
const SAID = ["कल का demo 11 बजे", "I’ll merge it after lunch", "Installer चल रहा है", "Can we move it to Friday?", "ठीक है, send the link", "Notes भेज दो, please"];
const run = SAID.map((s) => `<span>${s}</span><i></i>`).join("");
document.querySelector(".track").innerHTML = run.repeat(4);

// The films: the real app, recorded with example data. They play while on screen.
const films = [...document.querySelectorAll(".film")].map((film) => {
  const video = film.querySelector("video");
  const steps = [...film.querySelectorAll(".steps button")];
  const load = () => {
    const name = `clips/${film.dataset.film}${phone.matches ? "-phone" : ""}`;
    video.preload = "metadata";
    if (video.getAttribute("src") === `${name}.mp4`) return;
    video.poster = `${name}.jpg`;
    video.src = `${name}.mp4`;
    play();
  };
  video.controls = still;
  let again = 0;
  const play = () => { if (film.seen && !paused) video.play().catch(() => {}); };
  load();
  phone.addEventListener("change", load);
  video.addEventListener("ended", () => { again = setTimeout(() => { if (still) return; video.currentTime = 0; play(); }, 900); });
  for (const step of steps) step.addEventListener("click", () => { clearTimeout(again); video.currentTime = Number(step.dataset.at); video.play().catch(() => {}); });
  new IntersectionObserver(([e]) => {
    film.seen = e.isIntersecting && !still;
    if (film.seen) play(); else if (!still) video.pause();
  }, { threshold: 0.25 }).observe(film.querySelector(".screen"));
  return { film, video, steps, screen: film.querySelector(".screen") };
});

// The overlay's tiny U's, every second one upside down, drawn and moved as the app does
// (`motion.ts`). In the heading they are the pill itself; between sections they run across the page.
const css = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
const level = (t) => Math.max(0, Math.min(1, (0.6 + 0.3 * Math.sin(t * 5) + 0.2 * Math.sin(t * 11.3)) * (Math.sin(t * 1.7) > -0.8 ? 1 : 0.2)));
const lift = (i, t) => Math.sin(t * 8 - i * 0.62) + 0.42 * Math.sin(t * (9 + (((i * 3) % 5) + 5) % 5 * 1.3) + i * 2.4);
/** One U, 3 by 4 points with a stroke of 1, each point `unit` pixels. */
function letter(pen, x, y, unit, flipped) {
  const way = flipped ? -1 : 1;
  pen.lineWidth = unit;
  pen.lineCap = "round";
  pen.beginPath();
  pen.moveTo(x - unit, y - way * 1.5 * unit);
  pen.lineTo(x - unit, y + way * 0.5 * unit);
  pen.arc(x, y + way * 0.5 * unit, unit, Math.PI, 0, !flipped);
  pen.lineTo(x + unit, y - way * 1.5 * unit);
  pen.stroke();
}
function sized(canvas) {
  const ratio = devicePixelRatio || 1, w = canvas.clientWidth, h = canvas.clientHeight, pen = canvas.getContext("2d");
  if (canvas.width !== Math.round(w * ratio) || canvas.height !== Math.round(h * ratio)) { canvas.width = Math.round(w * ratio); canvas.height = Math.round(h * ratio); }
  pen.setTransform(ratio, 0, 0, ratio, 0, 0);
  pen.clearRect(0, 0, w, h);
  return { pen, w, h };
}
const chip = document.getElementById("chip-wave");
let loud = 0.5;
function chipWave(t) {
  const { pen, w, h } = sized(chip), n = 7, unit = w / 27;
  loud += (level(t) - loud) * 0.15;
  pen.strokeStyle = "#fff";
  for (let i = 0; i < n; i++) {
    const taper = 1 - 0.6 * ((i - 3) / 3) ** 2;
    letter(pen, w / 2 + (i - 3) * 4 * unit, h / 2 - loud * taper * lift(i + 3, t) * 4.2 * unit, unit, i % 2 === 1);
  }
}
const waves = [...document.querySelectorAll(".wave-line")];
function wave(canvas, t) {
  const box = canvas.getBoundingClientRect();
  if (!still && (box.bottom < 0 || box.top > innerHeight)) return;
  const { pen, w, h } = sized(canvas), unit = w > 760 ? 5 : 3.4, n = Math.ceil(w / unit / 8) + 1;
  pen.strokeStyle = css(canvas.dataset.color);
  for (let i = -n; i <= n; i++) {
    const voice = 0.25 + 0.75 * (0.5 + 0.5 * Math.sin(i * 0.11 - t * 0.7)) ;
    letter(pen, w / 2 + i * 4 * unit, h / 2 - voice * lift(i, t * 0.4) * 4.2 * unit, unit, i % 2 !== 0);
  }
}

// Heard, then written: the words cleanup takes out are struck and leave, and the rest close up.
const HEARD = ["um|", "so|", "can|Can", "we", "move", "the", "review", "to", "uh|", "thursday|", "no|", "friday|Friday", "morning|morning?"];
const clean = document.getElementById("clean");
const line = clean.querySelector(".sentence");
const wait = async (ms) => { for (let left = ms; left > 0; ) { await new Promise((done) => setTimeout(done, Math.min(left, 100))); if (!paused) left -= 100; } };
const lit = (name) => document.querySelectorAll("[data-lit]").forEach((p) => p.classList.toggle("lit", p.dataset.lit === name));
const word = (text, drop) => Object.assign(document.createElement("i"), { textContent: text, className: drop ? "drop" : "" });
const heard = () => line.replaceChildren(...HEARD.map((w) => word(w.split("|")[0], w.endsWith("|"))));
const places = () => new Map([...line.children].map((i) => [i, i.getBoundingClientRect()]));
async function write() {
  clean.classList.add("striking");
  await wait(750);
  // On a phone the words are on several lines, and would cross as they close up: they fade instead.
  if (phone.matches) await line.animate([{ opacity: 1 }, { opacity: 0 }], { duration: 220, fill: "forwards" }).finished;
  const before = places();
  line.querySelectorAll(".drop").forEach((i) => i.remove());
  const kept = HEARD.filter((w) => !w.endsWith("|"));
  [...line.children].forEach((i, n) => { i.textContent = kept[n].split("|").at(-1); });
  if (phone.matches) { line.getAnimations().forEach((a) => a.cancel()); line.animate([{ opacity: 0 }, { opacity: 1 }], 400); }
  else for (const [i, a] of before) {
    if (!i.isConnected) continue;
    const b = i.getBoundingClientRect();
    i.animate([{ transform: `translate(${a.x - b.x}px, ${a.y - b.y}px)` }, { transform: "none" }], { duration: 900, easing: "cubic-bezier(0.22, 1, 0.36, 1)" });
  }
  clean.classList.remove("striking");
}
heard();
let cleaning = false, cleanSeen = false;
async function loop() {
  if (cleaning) return;
  cleaning = true;
  while (cleanSeen) {
    await wait(50); // not while paused
    heard();
    lit("heard");
    [...line.children].forEach((i, n) => i.animate([{ opacity: 0 }, { opacity: 1 }], { duration: 300, delay: n * 110, fill: "backwards" }));
    await wait(HEARD.length * 110 + 1100);
    lit("written");
    await write();
    await wait(4200);
  }
  cleaning = false;
}
if (still) { line.replaceChildren(...HEARD.filter((w) => !w.endsWith("|")).map((w) => word(w.split("|").at(-1)))); }
else new IntersectionObserver(([e]) => { cleanSeen = e.isIntersecting; if (cleanSeen) loop(); }, { threshold: 0.4 }).observe(clean);

// Headings and cards arrive as they are reached.
const arrive = new IntersectionObserver((entries) => entries.forEach((e) => { if (e.isIntersecting) { e.target.classList.add("in"); arrive.unobserve(e.target); } }), { threshold: 0.15 });
document.querySelectorAll(".band:not(.hero) .say > *, .card, .facts li, .steps button").forEach((node) => {
  node.classList.add("come");
  node.style.setProperty("--wait", `${[...node.parentNode.children].indexOf(node) * 90}ms`);
  arrive.observe(node);
});

let clock = 0, last = 0;
function frame(now = 0) {
  if (!paused) clock += Math.min(now - last, 100) / 1000;
  last = now;
  for (const { film, video, steps, screen } of films) {
    const top = film.getBoundingClientRect().top;
    screen.parentNode.style.setProperty("--rise", Math.max(0, Math.min(1, (top - innerHeight * 0.25) / (innerHeight * 0.75))).toFixed(4));
    const t = video.currentTime;
    for (const step of steps) {
      const from = Number(step.dataset.at), to = Math.min(Number(step.dataset.to), video.duration || 99);
      step.style.setProperty("--done", Math.max(0, Math.min(1, (t - from) / (to - from))).toFixed(3));
      const on = t >= from && t < to;
      step.classList.toggle("on", on);
      if (on) step.setAttribute("aria-current", "step"); else step.removeAttribute("aria-current");
    }
  }
  if (still || scrollY < innerHeight) chipWave(clock);
  waves.forEach((canvas) => wave(canvas, clock));
  if (!still) requestAnimationFrame(frame);
}
if (still) { frame(); films.forEach(({ video }) => video.addEventListener("timeupdate", frame)); } else requestAnimationFrame(frame);
