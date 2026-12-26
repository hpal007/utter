/** The overlay webview's entry: applies the look and forwards Rust's events to the panel. */
import "./tokens.css";
import "./Overlay.css";
import { events } from "../bindings";
import { applyStoredLook, followLook } from "./look";
import { Overlay } from "./overlay";

// The stored look before the first paint; the overlay follows later changes.
applyStoredLook();

const root = document.getElementById("root");
if (!root) throw new Error("overlay.html has no #root");
const overlay = new Overlay(root);
void events.overlayState.listen((event) => overlay.state(event.payload));
// A move to or from a side redraws the panel.
void followLook(() => overlay.placed());
