// The example dictation: hold the button and the pill listens; let go and the words are typed.
// Nothing is recorded: the sentences are written here.
const SENTENCES = [
  "Can we move the review to Friday morning? I need one more day with the numbers.",
  "Thanks, the fix works. I’ll merge it after lunch and tell the team.",
  "Kal ka demo 11 baje rakhte hain, and please share the deck before that.",
];

const hold = document.getElementById("hold");
const pill = document.getElementById("pill");
const pillWords = document.getElementById("pill-words");
const typed = document.getElementById("typed");
const still = matchMedia("(prefers-reduced-motion: reduce)");

let next = 0;
let timer = 0;
let listening = false;

function show(state, words) {
  pill.dataset.state = state;
  pillWords.textContent = words;
}

function press() {
  if (listening) return;
  listening = true;
  clearInterval(timer);
  clearTimeout(timer);
  typed.textContent = "";
  hold.textContent = "Now let go";
  show("listening", "");
}

function release() {
  if (!listening) return;
  listening = false;
  hold.textContent = "Hold to see it work";
  show("working", "Writing");
  const sentence = SENTENCES[next];
  next = (next + 1) % SENTENCES.length;
  timer = setTimeout(() => type(sentence), 450);
}

function type(sentence) {
  if (still.matches) {
    typed.textContent = sentence;
    show("idle", "Ready");
    return;
  }
  const words = sentence.split(" ");
  let count = 0;
  timer = setInterval(() => {
    count += 1;
    typed.textContent = words.slice(0, count).join(" ");
    if (count === words.length) {
      clearInterval(timer);
      show("idle", "Ready");
    }
  }, 45);
}

hold.addEventListener("pointerdown", press);
for (const end of ["pointerup", "pointercancel"]) addEventListener(end, release);
hold.addEventListener("contextmenu", (event) => event.preventDefault());
hold.addEventListener("keydown", (event) => {
  if (event.key !== " " && event.key !== "Enter") return;
  event.preventDefault();
  press();
});
hold.addEventListener("keyup", release);
hold.addEventListener("blur", release);
