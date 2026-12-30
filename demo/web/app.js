import {drawYuv} from "./yuv.js";

const $ = id => document.getElementById(id);
const worker = name => new Worker("./" + name + ".js", {type:"module"});
const show = (id,text) => $(id).textContent = text;
const db = n => Number.isFinite(n) ? n.toFixed(2)+" dB" : "∞ dB";
function fail(panel,error) {
  const status = $(panel+"-status");
  status.classList.add("error");
  status.textContent = error.message || error;
}
function buttons(group,button) {
  for (const b of document.querySelectorAll(group)) {
    b.setAttribute("aria-pressed",String(b === button));
  }
}
let panel = "inspector";
for (const tab of document.querySelectorAll("[data-tab]")) tab.onclick = () => {
  panel = tab.dataset.tab;
  buttons("[data-tab]",tab);
  for (const section of document.querySelectorAll("section")) section.hidden = section.id !== panel;
  if (panel !== "opus") stopAudio();
  if (panel === "roundtrip") startVideo();
};

async function bundle() {
  const response = await fetch("./bundle-size.json");
  if (!response.ok) throw Error(response.statusText);
  const {raw,brotli} = await response.json();
  show("wasm-badge", (raw/1024).toFixed(1)+" KiB raw  /  "+(brotli/1024).toFixed(1)+" KiB Brotli");
}
bundle().catch(error => fail("roundtrip",error));

let inspector, source, preview, syntax;
function syntaxPage(page) {
  const root = $("syntax-tree");
  root.replaceChildren();
  const size = 12;
  for (const {type,fields,offset,length,error} of syntax.slice(page*size,(page+1)*size)) {
    const row = document.createElement("details");
    const summary = document.createElement("summary");
    const [title,...lines] = fields.split("\n");
    summary.textContent = "NAL "+type+"  /  "+title;
    const meta = document.createElement("small");
    meta.textContent = "Byte "+offset+" · "+length+" B";
    if (error) row.className = "error";
    summary.append(meta);
    const values = document.createElement("pre");
    values.textContent = lines.join("\n") || title;
    row.append(summary,values);
    root.append(row);
  }
  $("paging").hidden = syntax.length <= size;
  $("prev").disabled = page === 0;
  $("next").disabled = (page+1)*size >= syntax.length;
  $("prev").onclick = () => syntaxPage(page-1);
  $("next").onclick = () => syntaxPage(page+1);
  show("page",(page+1)+" / "+Math.ceil(syntax.length/size));
}

function progress(counts,total) {
  const canvas = $("macroblocks");
  const ctx = canvas.getContext("2d");
  const width = canvas.width / counts.length;
  ctx.clearRect(0,0,canvas.width,canvas.height);
  ctx.fillStyle = "#ffc23c";
  counts.forEach((count,i) => {
    const h = canvas.height*count/total;
    ctx.fillRect(width*i,canvas.height-h,Math.max(1,width-2),h);
  });
  show("progress",counts.length+" pushes · "+(counts.at(-2) ?? 0)+" / "+total+" macroblocks before last chunk");
  canvas.title = counts.join(" → ")+" macroblocks reconstructed after each push";
}

function inspect(file) {
  inspector?.terminate();
  source = file;
  const task = inspector = worker("inspect");
  task.onerror = e => fail("inspector",e);
  $("inspector-status").classList.remove("error");
  show("inspector-status","Reading "+file.name);
  for (const id of ["nal-count","pixel-match","pixel-delta","diff-psnr","sha-match","decode-time","progress","webcodecs-status","hashes"])
    show(id,"—");
  $("syntax-tree").replaceChildren();
  $("paging").hidden = $("yuv-canvas").hidden = $("macroblocks").hidden = true;
  let mismatches = 0;
  task.onmessage = ({data}) => {
    if (task !== inspector) return;
    if (data.error) return fail("inspector",data.error);
    if (data.syntax) {
      syntax = data.syntax;
      show("nal-count",syntax.length+" units · Annex B offsets");
      syntaxPage(0);
      $("chunk-slider").disabled = data.hevc;
      $("video-info").hidden = data.hevc;
      if (data.hevc) show("inspector-status","H.265 · syntax only · "+file.name);
      return;
    }
    if (data.done) {
      if (data.problem) {
        show("pixel-match","Incomplete comparison");
        return fail("inspector",data.count+" frames · "+data.problem);
      }
      show("inspector-status","H.264 · "+data.count+" frames · "+file.name+" · "+data.decodeMs.toFixed(2)+" ms decoding");
      return;
    }
    const {frame, count, diff, unavailable, ms} = data;
    show("inspector-status","H.264 · frame "+count);
    show("decode-time",frame.width+" × "+frame.height+" · "+ms.toFixed(2)+" ms");
    if (diff) {
      const match = diff.delta === 0 && diff.rustHash === diff.browserHash;
      if (!match) mismatches++;
      show("webcodecs-status",mismatches ? mismatches+" different / "+count : count+" identical / "+count);
      show("pixel-match",match ? "Pixel-exact" : "Pixels differ");
      show("pixel-delta",diff.delta);
      show("diff-psnr",db(diff.psnr));
      show("sha-match",diff.rustHash === diff.browserHash ? "Match" : "Different");
      show("hashes","Rust       "+diff.rustHash+"\nWebCodecs  "+diff.browserHash);
    } else {
      show("webcodecs-status",unavailable);
      show("pixel-match","Not compared");
      for (const id of ["pixel-delta","diff-psnr","sha-match","hashes"]) show(id,"—");
    }
    $("macroblocks").hidden = false;
    progress(data.progress,data.total);
    try {
      const canvas = $("yuv-canvas");
      canvas.hidden = false;
      preview ??= drawYuv(canvas);
      preview(frame);
    } catch (error) {
      show("decode-time",error.message);
    }
    requestAnimationFrame(() => task.postMessage("next"));
  };
  task.postMessage({file,chunk:Number($("chunk-slider").value)});
}

async function sample(ext) {
  const response = await fetch("./assets/fixture."+ext);
  if (!response.ok) throw Error(response.statusText);
  inspect(new File([await response.blob()],"fixture."+ext));
}
for (const button of document.querySelectorAll("[data-sample]"))
  button.onclick = () => sample(button.dataset.sample).catch(error=>fail("inspector",error));
$("chunk-slider").oninput = e => {
  show("chunk-output",e.target.value+" bytes");
  if (source) inspect(source);
};
$("stream-file").onchange = e => {
  if (e.target.files.length) inspect(e.target.files[0]);
  e.target.value = "";
};
$("inspector").ondragover = e => e.preventDefault();
$("inspector").ondrop = e => {
  e.preventDefault();
  if (e.dataTransfer.files.length) inspect(e.dataTransfer.files[0]);
};
sample("h264").catch(error=>fail("inspector",error));

const number = id => Number($(id).value);
const durations = [2.5,5,10,20,40,60];
let audio = "decoded", session;
function audioSettings() {
  const bitrate = number("bitrate"), loss = number("loss"), burst = number("burst");
  const ms = durations[number("duration")];
  show("duration-output",ms+" ms");
  show("loss-output",loss+"%");
  show("burst-output",burst+" packet"+(burst===1 ? "" : "s"));
  show("bitrate-output",bitrate+" kbps");
  return {audio, bitrate:bitrate*1000, loss, burst, samples:ms*48, dtx:$("dtx").checked};
}
function tuneAudio() { session?.node?.port.postMessage(audioSettings()); }
for (const input of $("opus").querySelectorAll("input")) input.oninput = () => {
  const settings = audioSettings();
  session?.node?.port.postMessage(settings);
};
for (const button of document.querySelectorAll("[data-audio]")) button.onclick = () => {
  buttons("[data-audio]",button);
  audio = button.dataset.audio;
  tuneAudio();
};
audioSettings();

function plot({data:s}) {
  const canvas = $("waveform"), ctx = canvas.getContext("2d");
  ctx.clearRect(0,0,canvas.width,canvas.height);
  ctx.strokeStyle = s.audio === "decoded" ? "#ffc23c" : "#8fb4ff";
  ctx.beginPath();
  s.samples.forEach((v,i) => ctx.lineTo(i*canvas.width/s.samples.length,canvas.height*(.5-v)));
  ctx.stroke();
  show("monitor",s.audio+" · "+s.samples.length+" samples");
  show("opus-status",(session.mic ? "Microphone" : "Synthetic voice")+" · "+s.bitrate/1000+" kbps · "+s.samples.length/48+" ms");
  show("opus-mode",s.mode+" / "+s.bandwidth);
  show("opus-packet",s.bytes+" B · "+(s.lost ? "lost" : "received"));
  show("opus-dtx",String(s.in_dtx));
  show("opus-plc",s.plc+" samples · "+s.lostFrames+" lost · longest "+s.longest);
  show("sent",s.sent);
  show("received",s.received);
  const match = s.sent === s.received;
  show("range-lock",s.lost ? "PLC · packet lost" : match ? "final_range locked" : "final_range mismatch");
  $("range-lock").className = s.lost ? "" : match ? "ok" : "error";
}
function stopAudio() {
  if (!session) return;
  session.stream?.getTracks().forEach(track => track.stop());
  session.node?.disconnect();
  session.codec.terminate();
  session.context.close();
  session = null;
  show("opus-status","Stopped");
  $("stop").disabled = true;
}

async function listen(mic) {
  stopAudio();
  $("opus-status").classList.remove("error");
  show("opus-status","Starting audio…");
  const context = new AudioContext({sampleRate:48000});
  const codec = worker("opus");
  const run = session = {context,codec,mic};
  $("stop").disabled = false;
  function failed(error) {
    if (session !== run) return;
    stopAudio();
    fail("opus",error);
  }
  codec.onerror = failed;
  try {
    const channel = new MessageChannel();
    const ready = new Promise((resolve, reject) => {
      codec.onmessage = resolve;
      codec.onerror = reject;
    });
    codec.postMessage(channel.port1,[channel.port1]);
    await Promise.all([context.resume(),context.audioWorklet.addModule("./opus-worklet.js"),ready]);
    if (run !== session) return;
    if (mic) {
      run.stream = await navigator.mediaDevices.getUserMedia({audio:true});
      if (run !== session) return run.stream.getTracks().forEach(t => t.stop());
    }
    codec.onerror = failed;
    const node = run.node = new AudioWorkletNode(context,"playground",{
      channelCount:1,channelCountMode:"explicit",outputChannelCount:[1],
      processorOptions:{settings:audioSettings(),mic}
    });
    node.port.postMessage(channel.port2,[channel.port2]);
    node.port.onmessage = event => { if (event.data.overload) failed("Audio worker fell behind");
      else if (session === run) plot(event); };
    node.onprocessorerror = () => failed("Audio processing failed");
    if (mic) context.createMediaStreamSource(run.stream).connect(node);
    node.connect(context.destination);
  } catch (error) { failed(error); }
}
$("opus-run").onclick = () => listen(false).catch(e=>fail("opus",e));
$("mic").onclick = () => listen(true).catch(e=>fail("opus",e));
$("stop").onclick = stopAudio;
window.addEventListener("pagehide",stopAudio);

let video, mode = "QP", key = false, busy = false, last = -Infinity;
for (const b of document.querySelectorAll("[data-rate]")) b.onclick = () => {
  buttons("[data-rate]",b);
  mode = b.dataset.rate;
  $("qp-control").hidden = mode !== "QP";
  $("kbps-control").hidden = mode === "QP";
};
for (const id of ["qp","kbps"]) $(id).oninput = () => show(id+"-output",number(id));
$("keyframe").onclick = () => { key = true; };
function startVideo() {
  if (video) return;
  try {
    const draw = drawYuv($("pattern"));
    video = worker("worker");
    video.onerror = e => fail("roundtrip",e);
    video.onmessage = ({data}) => {
      if (data.error) return fail("roundtrip",data.error);
      draw(data.frame);
      show("roundtrip-status",data.mode+" "+data.value+" · frame "+(data.frame.tag+1));
      show("psnr",db(data.psnr));
      show("actual-kbps",data.kbps.toFixed(1)+" kbps");
      show("nal-breakdown",data.units.join("  /  "));
      show("au-size",data.bytes+" B");
      if (data.units.some(s=>s.startsWith("IDR"))) show("last-idr","Frame "+(data.frame.tag+1));
      busy = false;
    };
    function pump(now) {
      if (panel === "roundtrip" && !busy && now-last >= 1000/30) {
        last = now;
        busy = true;
        video.postMessage({mode,value:mode==="QP" ? number("qp") : number("kbps")*1000,key});
        key = false;
      }
      requestAnimationFrame(pump);
    }
    requestAnimationFrame(pump);
  } catch (error) { fail("roundtrip",error); }
}
