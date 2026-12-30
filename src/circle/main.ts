/** The circle's entry: forwards Rust's events to it. */
import "./Circle.css";
import { events } from "../bindings";
import { Circle } from "./circle";

const root = document.getElementById("root");
if (!root) throw new Error("circle.html has no #root");
const circle = new Circle(root);
void events.circleState.listen((event) => circle.state(event.payload));
void events.circleSound.listen((event) => circle.hear(event.payload));
void events.circleWords.listen((event) => circle.say(event.payload));
