/** Utter's own banner (`banner.rs`): its icon, a headline and a line under it, sliding in from the
 * screen's right edge. A click opens the page that fixes what it says, or puts it away; a question has
 * two buttons instead. */
import "../overlay/tokens.css";
import "./Banner.css";
import icon from "../../src-tauri/icons/128x128.png";
import { type BannerState, commands, events } from "../bindings";
import { el, fill } from "../main/el";
import { followTheme } from "../overlay/look";

followTheme();

const root = document.getElementById("root");
if (!root) throw new Error("banner.html has no #root");
const words = el("span", { class: "words" });
const banner = el("div", { class: "banner", role: "alert" }, el("img", { src: icon, alt: "" }), words);
let shown = 0;
let asks = false;
banner.addEventListener("click", () => {
  if (!asks) void commands.bannerClick(shown);
});
root.append(banner);

function button(id: number, label: string, yes: boolean) {
  const one = el("button", { type: "button", class: yes ? "yes" : "no" }, label);
  one.addEventListener("click", () => void commands.bannerAnswer(id, yes));
  return one;
}

function show({ up, id, headline, detail, buttons }: BannerState) {
  banner.classList.toggle("up", up);
  // Sliding away, it keeps its words.
  if (!up) return;
  shown = id;
  asks = buttons !== null;
  banner.classList.toggle("asks", asks);
  fill(
    words,
    el("strong", {}, headline),
    detail ? el("span", { class: "detail" }, detail) : null,
    buttons ? el("span", { class: "buttons" }, button(id, buttons.no, false), button(id, buttons.yes, true)) : null,
  );
  // Rust takes clicks only over the banner itself.
  void commands.bannerHeight(banner.offsetHeight);
}

void events.bannerState.listen((event) => show(event.payload));
