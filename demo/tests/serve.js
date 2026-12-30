import assert from "node:assert/strict";
import {chromium} from "playwright-core";

// Serve a built directory with the deployed headers, whose CSP Workers and the AudioWorklet take from
// their own responses, and open it in Chromium. The caller stops both.
export async function open(root, ...args) {
  const [route, ...lines] = (await Bun.file("site/public/_headers").text()).trimEnd().split("\n");
  assert.equal(route,"/*");
  const headers = Object.fromEntries(lines.map(line => line.trim().split(/: (.*)/,2)));
  assert.match(headers["Content-Security-Policy"],/^default-src 'none'/);
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const path = new URL(request.url).pathname;
      const file = Bun.file(root + (path.endsWith("/") ? path+"index.html" : path));
      return await file.exists() ? new Response(file,{headers}) : new Response(null,{status:404});
    }
  });
  const browser = await chromium.launch({executablePath:Bun.which("chromium"),args}).catch(error => {
    server.stop();
    throw error;
  });
  return {server,browser};
}

// Collect everything the page reports as wrong.
export function watch(page) {
  const errors = [];
  page.on("console",m => { if (m.type() === "error") errors.push(m.text()); });
  page.on("pageerror",e => errors.push(e.message));
  page.on("requestfailed",r => errors.push(r.url()+" "+r.failure().errorText));
  page.on("response",r => { if (!r.ok()) errors.push(r.url()+" "+r.status()); });
  return errors;
}
