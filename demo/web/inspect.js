import init, {Decoder, Mp4, Parser, nal_ranges} from "./pkg/kodecs_demo_wasm.js";
import {difference, frameData} from "./media.js";

function demux(file) {
  const mp4 = new Mp4(file);
  // Taking the stream frees the binding, so read the codec first.
  const {hevc} = mp4;
  return {bytes:mp4.annex_b(), hevc};
}

function parse(bytes, hevc) {
  const ranges = nal_ranges(bytes);
  if (!ranges.length) throw Error("No Annex B units found");
  const parser = new Parser(bytes.length);
  const syntax = [], pictures = [];
  let codec, start = 0, picture;
  // A leading AUD, SEI or parameter set belongs to the following access unit.
  // The supported progressive raster-order slices start each picture at MB 0.
  for (let i=0; i<ranges.length; i+=2) {
    const offset = ranges[i], length = ranges[i+1];
    const nal = bytes.subarray(offset, offset + length);
    const type = hevc ? (nal[0] >> 1) & 63 : nal[0] & 31;
    const entry = {offset, length, type};
    syntax.push(entry);
    try {
      entry.fields = hevc ? parser.hevc(nal) : parser.avc(nal);
    } catch (error) {
      entry.fields = "Parse error · " + error.message;
      entry.error = true;
    }
    if (hevc) continue;
    if (!codec && type === 7 && !entry.error) codec = "avc1." + hex(nal.subarray(1,4));
    const slice = type === 1 || type === 5;
    if (picture && ([6,7,8,9].includes(type) || (slice && (entry.error || !parser.first_mb)))) {
      // Include the 3-byte delimiter. A preceding zero_byte is legal trailing padding.
      start = offset - 3;
      picture.end = start;
      picture = undefined;
    }
    if (!slice) continue;
    if (!picture) {
      picture = {start, end: bytes.length, key: type === 5, slices: [],
                 matrix: parser.matrix, fullRange: parser.full_range, total: parser.macroblocks};
      pictures.push(picture);
    }
    picture.slices.push(length);
  }
  parser.free();
  self.postMessage({syntax, hevc});
  return {codec, pictures};
}

const hex = bytes => Array.from(bytes, n => n.toString(16).padStart(2,"0")).join("");
const digest = async bytes => hex(new Uint8Array(await crypto.subtle.digest("SHA-256",bytes)));

// Only advance the compressed stream while waiting for a display frame. This bounds
// decoded surfaces even when VideoDecoder has to buffer reordered B pictures.
async function* reference(codec, pictures, bytes) {
  if (!self.VideoDecoder || !codec) throw Error("WebCodecs unavailable");
  const config = {codec};
  if (!(await VideoDecoder.isConfigSupported(config)).supported) throw Error("Unsupported AVC profile");
  const queue = [];
  let wake, failure, index = 0;
  const decoder = new VideoDecoder({
    output(frame) { queue.push(frame); wake?.(); },
    error(error) { failure = error; wake?.(); }
  });
  decoder.ondequeue = () => wake?.();
  try {
    decoder.configure(config);
    while (index < pictures.length) {
      if (failure) throw failure;
      if (queue.length) {
        yield queue.shift();
      } else if (decoder.decodeQueueSize) {
        await new Promise(resolve => { wake = resolve; });
      } else {
        const {key,start,end} = pictures[index];
        decoder.decode(new EncodedVideoChunk({
          type: key ? "key" : "delta", timestamp: index++, data: bytes.subarray(start,end)
        }));
      }
    }
    await decoder.flush();
    while (queue.length) yield queue.shift();
  } finally {
    if (decoder.state !== "closed") decoder.close();
    for (const frame of queue) frame.close();
  }
}

async function compare(frame, ref) {
  if (!ref) throw Error("Missing WebCodecs picture");
  try {
    const {width, height, pixels, tag} = frame;
    if (ref.timestamp !== tag || ref.visibleRect.width !== width || ref.visibleRect.height !== height)
      throw Error("Different picture order or crop");
    if (!["I420","NV12"].includes(ref.format)) throw Error("Cannot compare " + ref.format);
    const n = width*height;
    const browser = new Uint8Array(pixels.length);
    const layout = [{offset:0,stride:width}];
    if (ref.format === "I420") layout.push({offset:n,stride:width/2},{offset:n+n/4,stride:width/2});
    else layout.push({offset:n,stride:width});
    await ref.copyTo(browser, {rect:ref.visibleRect,layout});
    if (ref.format === "NV12") {
      const uv = browser.slice(n);
      for (let i=0; i<n/4; i++) {
        browser[n+i] = uv[i*2];
        browser[n+n/4+i] = uv[i*2+1];
      }
    }
    const [rustHash, browserHash] = await Promise.all([digest(pixels), digest(browser)]);
    return {...difference(pixels,browser),rustHash,browserHash};
  } finally {
    ref.close();
  }
}

async function inspect({file,chunk}) {
  await init();
  const input = new Uint8Array(await file.arrayBuffer());
  const {bytes,hevc} = /\.mp4$/i.test(file.name)
    ? demux(input)
    : {bytes:input, hevc:/\.(h?265|hevc)$/i.test(file.name)};
  const {codec,pictures} = parse(bytes,hevc);
  if (hevc) return;
  if (!pictures.length) throw Error("No AVC pictures");
  const decoder = new Decoder();
  const refs = reference(codec,pictures,bytes);
  let unavailable, problem, count = 0, decodeMs = 0;
  async function drain() {
    for (let output; (output = decoder.next());) {
      const frame = frameData(output);
      const info = pictures[frame.tag];
      frame.matrix = info.matrix;
      frame.fullRange = info.fullRange;
      let diff;
      if (!unavailable) {
        try {
          diff = await compare(frame,(await refs.next()).value);
        } catch (error) {
          unavailable = error.message;
          await refs.return();
        }
      }
      // Keep only one transferred frame in flight, regardless of display speed.
      const displayed = new Promise(resolve => self.onmessage = resolve);
      self.postMessage({frame, count:++count, diff, unavailable, ms:info.ms, progress:info.progress,
                        total:info.total}, [frame.pixels.buffer]);
      await displayed;
    }
  }
  try {
    for (const [tag,info] of pictures.entries()) {
      const started = performance.now();
      try {
        const counts = decoder.decode(bytes.subarray(info.start,info.end),tag,chunk);
        info.ms = performance.now()-started;
        decodeMs += info.ms;
        // The binding reports reconstruction relative to the start of each slice.
        const progress = info.progress = [];
        let offset = 0, base = 0;
        for (const length of info.slices) {
          const pushes = Math.ceil(length/chunk);
          for (let i=0; i<pushes; i++) progress.push(base+counts[offset++]);
          base = progress.at(-1);
        }
      } catch (error) {
        problem = error.message;
        break;
      }
      await drain();
    }
    try { decoder.flush(); } catch (error) { problem ??= error.message; }
    await drain();
    if (!count) throw Error(problem || "No complete pictures");
    if (!unavailable && !problem) {
      const extra = await refs.next();
      if (!extra.done) {
        extra.value.close();
        problem = "Extra WebCodecs picture";
      }
    }
    self.postMessage({done:true,count,problem,decodeMs});
  } finally {
    decoder.free();
    await refs.return();
  }
}
self.onmessage = ({data}) => inspect(data).catch(error => self.postMessage({error:error.message}));
