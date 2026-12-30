import {OPENH264_FAILS, STREAMS} from "./streams.js";

// One tile a stream, in the same place on each wall.
const walls = document.getElementById("walls"), says = document.getElementById("says"), idle = says.textContent;
for (const tiles of walls.querySelectorAll(".tiles")) {
	tiles.append(...STREAMS.map((name, at) => {
		const tile = document.createElement("i");
		tile.dataset.at = at;
		tile.classList.toggle("bad", tiles.id === "openh264" && OPENH264_FAILS.has(name));
		return tile;
	}));
}
const light = at => {
	for (const tile of walls.querySelectorAll(".on")) tile.classList.remove("on");
	if (at === undefined) { says.textContent = idle; return }
	for (const tile of walls.querySelectorAll(`[data-at="${at}"]`)) tile.classList.add("on");
	const code = document.createElement("code");
	code.textContent = STREAMS[at];
	says.replaceChildren(code, OPENH264_FAILS.has(STREAMS[at]) ? " OpenH264 gets this one wrong." : " All three match.");
};
walls.addEventListener("pointerover", e => light(e.target.dataset.at));
walls.addEventListener("pointerleave", e => { if (e.pointerType === "mouse") light() }); // A finger leaves as it lifts.

document.addEventListener("click", async e => {
	const button = e.target.closest("[data-copy]");
	if (!button || button.dataset.was) return;
	const was = button.dataset.was = button.textContent;
	button.style.minWidth = button.offsetWidth + "px";
	try {
		await navigator.clipboard.writeText(button.dataset.copy);
		button.textContent = "Copied";
	} catch {
		button.textContent = "Couldn’t copy";
	}
	setTimeout(() => { button.textContent = was; delete button.dataset.was }, 1400);
});
