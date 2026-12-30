// The logo: draw each frame, send it through kodecs-h264 in a worker, and show what comes back.
const stage = document.getElementById("stage"), slider = document.getElementById("qp");
const stats = document.getElementById("stats"), pause = document.getElementById("pause");
const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
const narrow = matchMedia("(max-width: 619px)");
const HIDDEN = 16; // The top row of macroblocks stays off screen.
const REST = 24, CRUSHED = 51;
// The bytes of a full-range I420 frame of all 0x00 or 0xFF, as anyone who has shipped one knows them.
const ZEROES = "#008700", ONES = "#ff79ff";

const screen = stage.getContext("2d");
const plane = document.createElement("canvas").getContext("2d", {willReadFrequently: true});
const css = getComputedStyle(document.documentElement);
const [navy, cream, ...trail] = ["navy", "cream", "amber", "orange", "red", "plum"].map(name => css.getPropertyValue("--" + name));
const layers = [cream, ...trail];

await document.fonts.load("100px Dela");

// A phone held upright gets two lines.
let width, height, step, size, letters;
function layout() {
	const lines = narrow.matches ? ["kod", "ecs"] : ["kodecs"], baselines = narrow.matches ? [100, 172] : [103];
	[width, height, step] = narrow.matches ? [160, 208, 5] : [320, 144, 5.5];
	stage.width = width;
	stage.height = height - HIDDEN;
	Object.assign(plane.canvas, {width, height}); // This resets the context too.
	plane.font = "100px Dela";
	size = 100 * width * .925 / Math.max(...lines.map(line => plane.measureText(line).width));
	plane.font = `${size}px Dela`;
	plane.textAlign = "center";
	letters = lines.flatMap((line, row) => {
		const left = (width - plane.measureText(line).width) / 2;
		const edge = i => left + plane.measureText(line.slice(0, i)).width;
		return [...line].map((glyph, i) => ({glyph, x: (edge(i) + edge(i + 1)) / 2, y: baselines[row], lift: 0, speed: 0, lifts: Array(20).fill(0)}));
	});
}
layout();

let pointer = -Infinity;
stage.addEventListener("pointermove", e => {
	const box = stage.getBoundingClientRect();
	pointer = (e.clientX - box.left) * width / box.width;
});
stage.addEventListener("pointerleave", () => pointer = -Infinity);

function draw(time) {
	plane.setTransform(1, 0, 0, 1, 0, 0);
	plane.fillStyle = navy;
	plane.fillRect(0, 0, width, height);
	for (const letter of letters) {
		const near = Math.max(0, 1 - Math.abs(pointer - letter.x) / (size * .55));
		letter.speed = (letter.speed + (near * size * .15 - letter.lift) * .16) * .78;
		letter.lift += letter.speed;
		letter.lifts.unshift(letter.lift);
		letter.lifts.pop();
	}
	// Each copy sits lower and moves later than the one above it.
	for (let k = layers.length - 1; k >= 0; k--) {
		plane.fillStyle = layers[k];
		letters.forEach((letter, i) => {
			const phase = time / 620 - i * .75 - k * .42;
			const bob = still ? 0 : Math.sin(phase) * size * .034;
			plane.setTransform(1, 0, 0, 1, letter.x, letter.y + k * step - letter.lifts[k * 4] + bob);
			plane.rotate(still ? 0 : Math.cos(phase) * .02);
			plane.fillText(letter.glyph, 0, 0);
		});
	}
	return plane.getImageData(0, 0, width, height).data;
}
const show = rgba => screen.putImageData(new ImageData(rgba, width, height), 0, -HIDDEN);
const raw = () => show(draw(0)); // What the codec is about to get.
raw();

let ready = false, busy = false, touched = false, paused = false, visible = true;
let filled = 0, start = 0, last = 0, told = 0, frame = 0, sent = -1;
const recent = []; // The last second of frames.
const number = new Intl.NumberFormat("en-US");
const average = key => recent.reduce((sum, unit) => sum + unit[key], 0) / recent.length;

function tell(bytes) {
	const kbps = recent.slice(1).reduce((sum, unit) => sum + unit.bytes, 0) * 8 / (recent.at(-1).at - recent[0].at);
	const rate = still || paused ? number.format(bytes) + " bytes" : number.format(Math.round(kbps)) + " kbit/s";
	stats.textContent = `Quantizer ${sent}, ${rate}, ${average("ms").toFixed(1)} ms a frame`;
}
function stop(why) {
	ready = false;
	raw();
	stats.textContent = "The codec stopped: " + why;
	console.error("logo:", why);
}

const worker = new Worker(new URL("worker.js", import.meta.url), {type: "module"});
worker.onerror = e => stop(e.message || "this browser can’t run it");
worker.onmessage = ({data}) => {
	busy = false;
	if (data.error) return stop(data.error);
	if (data.ready) { ready = true; return }
	if (!ready || performance.now() < filled) return;
	show(new Uint8ClampedArray(data.rgba));
	const at = performance.now();
	recent.push({at, bytes: data.bytes, ms: data.ms});
	while (at - recent[0].at > 1000) recent.shift();
	if (still || paused || recent.length > 1 && at - told > 200) {
		told = at;
		tell(data.bytes);
	}
};
worker.postMessage({width, height});
narrow.addEventListener("change", () => {
	layout();
	raw();
	ready = false; // Drops the frame that is out, too.
	start = 0;
	sent = -1;
	worker.postMessage({width, height});
});

function fill(colour) {
	filled = performance.now() + 900;
	screen.fillStyle = colour;
	screen.fillRect(0, 0, width, height);
	stats.textContent = `Every byte is ${colour === ZEROES ? "0x00" : "0xFF"}`;
}
stage.addEventListener("click", () => fill(ZEROES));
for (const [id, colour] of [["zeroes", ZEROES], ["ones", ONES]]) {
	document.getElementById(id).addEventListener("click", () => {
		stage.scrollIntoView({behavior: still ? "auto" : "smooth"});
		// Let the logo come into view first.
		setTimeout(fill, still ? 0 : 700, colour);
	});
}
slider.addEventListener("input", () => touched = true);
pause.addEventListener("click", () => {
	paused = !paused;
	pause.textContent = paused ? "Play" : "Pause";
});
pause.hidden = still;
new IntersectionObserver(([entry]) => visible = entry.isIntersecting).observe(stage);

function tick(now) {
	requestAnimationFrame(tick);
	if (now < filled) { // Then come back from nothing.
		start = 0;
		sent = -1;
		return;
	}
	if (!ready || busy || !visible || now - last < 15) return;
	start ||= now;
	last = now;
	const quiet = still || paused;
	// Arrive as mush, then sharpen, until someone takes the slider.
	if (!touched) slider.value = quiet ? REST : Math.round(REST + (CRUSHED - REST) * Math.max(0, 1 - (now - start) / 2600) ** 1.6);
	const qp = +slider.value;
	if (quiet && qp === sent) return;
	// A keyframe every two seconds, and whenever the slider jumps.
	const key = still || frame++ % 120 === 0 || Math.abs(qp - sent) > 3;
	sent = qp;
	busy = true;
	const pixels = draw(paused ? 0 : now).buffer;
	worker.postMessage({pixels, qp, key}, [pixels]);
}
requestAnimationFrame(tick);
