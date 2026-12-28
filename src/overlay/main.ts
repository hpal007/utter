/** The overlay webview's entry: applies the look and forwards Rust's events to the panel. */
import "./tokens.css";
import "./Overlay.css";
import { commands, events } from "../bindings";
import { applyStoredLook, followLook } from "./look";
import { Overlay } from "./overlay";

// The stored look before the first paint; the overlay follows later changes.
applyStoredLook();

const root = document.getElementById("root");
if (!root) throw new Error("overlay.html has no #root");
const overlay = new Overlay(root);
const ready = events.overlayState.listen((event) => overlay.state(event.payload));
// A move to or from a side redraws the panel.
void followLook(() => overlay.placed());
// Rust sends what shows now, which it may have sent before this page could hear it.
void ready.then(() => commands.overlayReady());
