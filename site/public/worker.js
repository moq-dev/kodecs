import init, {Loopback} from "./pkg/kodecs_site_wasm.js";

// A message has either a new size or a frame.
const loaded = init();
let loopback;
self.onmessage = async ({data}) => {
	try {
		if (data.width) {
			await loaded;
			loopback?.free();
			loopback = new Loopback(data.width, data.height, 60);
			self.postMessage({ready: true});
			return;
		}
		loopback.load(new Uint8Array(data.pixels));
		const start = performance.now();
		const bytes = loopback.encode(data.qp, data.key);
		const rgba = loopback.decode();
		self.postMessage({rgba: rgba.buffer, bytes, ms: performance.now() - start}, [rgba.buffer]);
	} catch (error) {
		self.postMessage({error: String(error?.message ?? error)});
	}
};
