import assert from "node:assert/strict";
import {difference} from "../web/media.js";
import {open, watch} from "./serve.js";

const root = process.cwd() + "/demo/dist";
const {server, browser} = await open(root,"--enable-unsafe-swiftshader","--use-fake-device-for-media-stream","--use-fake-ui-for-media-stream");
let errors, page;
try {
  page = await browser.newPage();
  errors = watch(page);
  const get = id => page.locator("#"+id).textContent();
  const wait = async (id,pattern) => {
    await page.waitForFunction(([id,re]) => {
      const error = document.querySelector(".title .error");
      if (error) throw Error(error.textContent);
      return new RegExp(re).test(document.getElementById(id).textContent);
    },[id,pattern.source]);
  };
  const tab = async id => {
    await page.click("[data-tab="+id+"]");
    await page.locator("#"+id).waitFor({state:"visible"});
  };
  // The name and size of every slice, across all pages of the syntax tree.
  async function slices() {
    const found = [];
    for (;;) {
      const rows = await page.locator("#syntax-tree summary").allTextContents();
      found.push(...rows.filter(row => / slice · /.test(row)).map(row => row.replace(/Byte \d+ · /," ")));
      if (await page.isDisabled("#next")) return found;
      await page.click("#next");
    }
  }
  const frameHash = "361d11f8c894c0ea2cfdcf65550a8cc7c119ca1c7029b56cc2637edc541eb77f";
  async function exact() {
    assert.equal(await get("webcodecs-status"),"4 identical / 4");
    assert.equal(await get("pixel-delta"),"0");
    assert.equal(await get("sha-match"),"Match");
    assert.deepEqual((await get("hashes")).match(/[a-f0-9]{64}/g),[frameHash,frameHash]);
    assert.match(await get("decode-time"),/318 × 178/);
    assert.ok(await page.locator("#yuv-canvas").evaluate(c=>c.getContext("webgl2")?.getError()===0));
  }

  await page.goto(server.url.href);
  await tab("inspector");
  await wait("inspector-status",/4 frames · fixture.h264/);
  await exact();
  assert.match(await get("progress"),/2 pushes · 116 \/ 240/);
  assert.match(await get("syntax-tree"),/Byte 4 · 27 B/);
  await page.locator("#syntax-tree summary").first().click();
  assert.match(await page.locator("#syntax-tree pre").first().innerText(),/Decoder scope.*Supported[\s\S]*VUI/);
  await page.fill("#chunk-slider","64");
  await wait("progress",/27 pushes/);
  await wait("inspector-status",/4 frames/);
  await exact();

  // Every slider change starts a fresh Worker and WASM instance. The displayed
  // total covers its first four decoder calls, including any lazy compilation.
  const timings = new Map([[1200,[]],[64,[]]]);
  for (let trial=0; trial<5; trial++) {
    for (const [chunk,times] of timings) {
      await page.fill("#chunk-slider",String(chunk));
      await wait("inspector-status",/4 frames · fixture.h264/);
      await exact();
      assert.match(await get("progress"),chunk === 1200 ? /^2 pushes/ : /^27 pushes/);
      const elapsed = (await get("inspector-status")).match(/ · (\d+\.\d+) ms decoding$/);
      assert.ok(elapsed);
      times.push(Number(elapsed[1]));
    }
  }
  await page.click("[data-sample=h265]");
  await wait("inspector-status",/H.265 · syntax only/);
  assert.match(await get("syntax-tree"),/VPS[\s\S]+SPS[\s\S]+PPS[\s\S]+slice/);
  assert.ok(await page.isDisabled("#chunk-slider"));
  const hevcSlices = await slices();
  assert.equal(hevcSlices.length,10);
  // B pictures leave both decoders in display order, not the order they arrive in.
  await page.setInputFiles("#stream-file","kodecs-h264/tests/data/bframes_64x64_pattern_30f.h264");
  await wait("inspector-status",/30 frames · bframes/);
  assert.match(await get("syntax-tree"),/  B slice/);
  assert.equal(await get("webcodecs-status"),"30 identical / 30");
  assert.equal(await get("pixel-delta"),"0");
  assert.equal(await get("sha-match"),"Match");
  const mp4 = Buffer.from(await Bun.file("demo/tests/sample.mp4").arrayBuffer());
  const damage = (box,offset,...bytes) => {
    const file = Buffer.from(mp4);
    file.set(bytes,file.lastIndexOf(box)+offset);
    return file;
  };
  for (const [buffer,message] of [
    [Buffer.from("This text is not a movie."),"missing MP4 box moov"],
    [Buffer.alloc(0),"missing MP4 box moov"],
    [damage("stco",0,...Buffer.from("free")),"invalid MP4 sample table: samples without chunk offsets"],
    [damage("avc1",0,...Buffer.from("mp4v")),"no AVC or HEVC track"],
    [damage("avcC",4,0),"damaged video configuration"],
    [damage("mdat",4,255),"damaged NAL length"],
    [mp4.subarray(0,mp4.length-20),"a sample of 1718 bytes at byte 6168 lies outside the MP4 file's media"]
  ]) {
    await page.setInputFiles("#stream-file",{name:"broken.mp4",mimeType:"video/mp4",buffer});
    await page.locator("#inspector-status.error").getByText("Invalid MP4: "+message,{exact:true}).waitFor();
  }
  // A good file clears the error. The seekable file indexes its samples in the moov. The other has
  // the same pictures in a moof, behind an audio track.
  for (const name of ["sample.mp4","fragmented.mp4"]) {
    await page.setInputFiles("#stream-file","demo/tests/"+name);
    await wait("inspector-status",new RegExp("4 frames · "+name));
    await exact();
  }
  // Damage to the audio description leaves the video readable.
  const silent = Buffer.from(await Bun.file("demo/tests/fragmented.mp4").arrayBuffer());
  assert.ok(silent.includes("esds"));
  silent.fill(255,silent.indexOf("esds")+8,silent.indexOf("esds")+12);
  await page.setInputFiles("#stream-file",{name:"audio.mp4",mimeType:"video/mp4",buffer:silent});
  await wait("inspector-status",/4 frames · audio.mp4/);
  await exact();
  await page.setInputFiles("#stream-file","demo/tests/hevc.mp4");
  await wait("inspector-status",/H.265 · syntax only · hevc.mp4/);
  assert.match(await get("syntax-tree"),/VPS[\s\S]+SPS[\s\S]+PPS[\s\S]+slice/);
  assert.deepEqual(await slices(),hevcSlices);

  // The live audio thread starts and plays, for both inputs. On a busy host its 60 ms overload guard
  // may rightly stop it, so nothing below depends on it.
  await tab("opus");
  for (const input of ["#opus-run","#mic"]) {
    await page.click(input);
    const state = await page.waitForFunction(() => {
      const status = document.getElementById("opus-status");
      return status.classList.contains("error") ? status.textContent : /kbps/.test(status.textContent) && "playing";
    });
    assert.match(await state.jsonValue(),/^(playing|Audio worker fell behind)$/);
  }

  // From here the page's Opus Worker gets its next packet only after it returns the last one, however
  // long that takes. At one packet per animation frame, the page shows every state long enough to see.
  await page.evaluate(() => {
    window.AudioWorkletNode = function(context,name,{processorOptions:{settings}}) {
      const node = new GainNode(context), {port1,port2} = new MessageChannel();
      node.port = port1;
      window.energy = {raw:0,decoded:0};
      let codec, position = 0;
      // Speech-like bursts, then a silence long enough to enter DTX.
      const voice = () => {
        const t = position++ % 96000 / 48000;
        return t > 1.25 ? 0 : .3 * Math.sin(4*Math.PI*t)**2 * Math.sin(2*Math.PI*150*t);
      };
      const send = () => {
        const raw = Float32Array.from({length:settings.samples},voice);
        codec.postMessage({...settings,raw},[raw.buffer]);
      };
      port2.onmessage = ({data}) => {
        if (codec) return settings = data;
        codec = data;
        codec.onmessage = ({data:packet}) => {
          for (const kind in energy) for (const sample of packet[kind]) energy[kind] += sample**2;
          port2.postMessage({...packet.stats,samples:packet[settings.audio],audio:settings.audio});
          requestAnimationFrame(send);
        };
        send();
      };
      return node;
    };
  });
  await page.click("#opus-run");
  await wait("range-lock",/locked/);
  const [sent, received] = await page.evaluate(()=>["sent","received"].map(id=>Number(document.getElementById(id).textContent)));
  assert.ok(sent>0 && sent===received);
  await page.fill("#bitrate","128");
  await wait("opus-status",/128 kbps/);
  await wait("opus-mode",/ FB$/);
  await page.fill("#bitrate","8");
  await wait("opus-mode",/ NB$/);
  await page.fill("#bitrate","128");
  await wait("opus-mode",/ FB$/);
  for (const [i,samples] of [120,240,480,960,1920,2880,960].entries()) {
    await page.fill("#duration",String(i===6?3:i));
    await wait("monitor",new RegExp("· "+samples+" samples"));
  }
  // The decoder returns sound at the level that went in. NaN fails too.
  const {raw,decoded} = await page.evaluate(() => energy);
  assert.ok(decoded > raw/2 && decoded < raw*2,`decoded energy ${decoded}, raw ${raw}`);
  await page.click("[data-audio=raw]");
  await wait("monitor",/^raw/);
  await page.click("[data-audio=decoded]");
  await wait("monitor",/^decoded/);
  await page.check("#dtx");
  await wait("opus-dtx",/^true$/);
  await page.fill("#burst","3");
  await page.fill("#loss","20");
  await wait("opus-plc",/longest 3/);
  const [plc,lost] = (await get("opus-plc")).match(/\d+/g).map(Number);
  assert.ok(lost>=3 && plc===lost*960);
  await page.fill("#loss","0");
  await page.click("#mic");
  await wait("opus-status",/Microphone/);
  await wait("range-lock",/locked/);
  await page.click("#stop");
  assert.equal(await get("opus-status"),"Stopped");

  await tab("roundtrip");
  await wait("nal-breakdown",/^P ·/);
  const psnr = Number.parseFloat(await get("psnr"));
  assert.ok(psnr > 0 && Number.parseFloat(await get("actual-kbps")) > 0);
  assert.match(await get("wasm-badge"),/KiB Brotli/);
  const first = await page.locator("#pattern").screenshot();
  await page.fill("#qp","36");
  await wait("roundtrip-status",/QP 36/);
  await page.click("[data-rate=VBR]");
  await page.fill("#kbps","1200");
  await wait("roundtrip-status",/VBR 1200000/);
  await page.click("[data-rate=CBR]");
  await wait("roundtrip-status",/CBR 1200000/);
  assert.equal(await get("last-idr"),"Frame 1");
  await page.click("#keyframe");
  await wait("last-idr",/^Frame (?!1$)\d+$/);
  assert.notDeepEqual(await page.locator("#pattern").screenshot(),first);

  // Corrupt one chroma sample after WebCodecs copies it. A constant match badge
  // or a luma-only check would miss this.
  await tab("inspector");
  await page.route("**/inspect.js", async route => {
    const response = await route.fetch();
    const patch = `const copy = VideoFrame.prototype.copyTo;
    VideoFrame.prototype.copyTo = async function(out, options) {
      const layout = await copy.call(this,out,options);
      out[out.length-1] ^= 1;
      return layout;
    };\n`;
    await route.fulfill({response,body:patch + await response.text()});
  });
  await page.click("[data-sample=h264]");
  await wait("inspector-status",/4 frames · fixture.h264/);
  assert.equal(await get("webcodecs-status"),"4 different / 4");
  assert.equal(await get("sha-match"),"Different");
  assert.equal(await get("pixel-delta"),"1");
  assert.ok(Number.isFinite(Number.parseFloat(await get("diff-psnr"))));
  assert.equal(difference([4,5],[7,3]).delta,3);
  const sizes = await Bun.file(root+"/bundle-size.json").json();
  assert.ok(sizes.raw > sizes.brotli && sizes.brotli > 0);
  const wasm = Buffer.from(await Bun.file(root+"/pkg/kodecs_demo_wasm_bg.wasm").arrayBuffer());
  assert.equal(sizes.raw,wasm.byteLength);
  for (const path of [process.env.HOME,process.cwd()]) assert.ok(!wasm.includes(path),"WASM leaks "+path);
  const fixtures = [root+"/assets/fixture.h264",root+"/assets/fixture.h265",..."sample fragmented hevc".split(" ").map(name=>"demo/tests/"+name+".mp4")];
  const bytes = fixtures.reduce((sum,path)=>sum+Bun.file(path).size,0);
  assert.ok(bytes<500*1024);
  assert.deepEqual(errors,[]);
  console.log("Chromium",browser.version(),"· WASM bytes",sizes.raw,"raw,",sizes.brotli,"Brotli");
  for (const [chunk,times] of timings) {
    times.sort((a,b) => a-b);
    console.log(chunk,"B chunks · 4/4 identical · ms/clip median",times[2],"range",times[0],"-",times[4]);
  }
  console.log("3 tabs, WebGL2, exact WebCodecs with B frames and mismatch, CSP, MP4, fMP4, HEVC, Opus ranges, DTX, PLC, mic, QP/VBR/CBR, PSNR "+psnr+" dB, "+bytes+" fixture bytes, zero errors");
} catch (error) {
  console.error(errors,await page?.locator("section:visible").innerText());
  throw error;
} finally {
  await browser.close();
  server.stop();
}
