// kodecs.kixel.me as it deploys, in Chromium. site/check.py checks what it says.
import assert from "node:assert/strict";
import {STREAMS} from "../../site/public/streams.js";
import {open, watch} from "./serve.js";

const root = process.cwd() + "/site/dist";
const {server, browser} = await open(root);
let errors, page;
try {
  page = await browser.newPage({viewport:{width:1440,height:900}});
  page.setDefaultTimeout(15_000);
  errors = watch(page);
  await page.goto(server.url.href);

  // Each wall has a tile for every stream, and its misses are the ones its score leaves out.
  for (const [score,tiles,misses] of await page.locator(".wall").evaluateAll(walls => walls.map(wall => [
    wall.querySelector("b").textContent, wall.querySelectorAll("i").length, wall.querySelectorAll(".bad").length
  ]))) assert.equal(score,`${tiles-misses}/${STREAMS.length}`);
  // A tapped tile keeps its name on show after the finger lifts.
  await page.locator("#openh264 .bad").first().dispatchEvent("pointerover",{pointerType:"touch"});
  await page.locator("#walls").dispatchEvent("pointerleave",{pointerType:"touch"});
  assert.match(await page.locator("#says").textContent(),/^\S+ OpenH264 gets this one wrong\.$/);

  // Every link inside the site goes somewhere, and llms.txt has none left that are relative.
  for (const link of await page.locator('a[href^="/"]').evaluateAll(links => links.map(link => link.href))) {
    assert.equal((await fetch(link)).status,200,link);
  }
  const guide = [...(await Bun.file(root+"/llms.txt").text()).matchAll(/\]\(([^)]+)\)/g)].map(match => match[1]);
  assert.ok(guide.length > 20 && guide.every(link => link.startsWith("https://")));

  // The logo sharpens by itself, and what is on screen came through the codec.
  const stats = pattern => page.waitForFunction(source => new RegExp(source).test(document.getElementById("stats").textContent),pattern.source);
  const pixel = () => page.locator("#stage").evaluate(stage => [...stage.getContext("2d").getImageData(4,4,1,1).data].slice(0,3));
  const rate = async () => Number((await page.locator("#stats").textContent()).match(/([\d,]+) kbit/)[1].replace(",",""));
  await stats(/^Quantizer 24, [\d,]+ kbit\/s, [\d.]+ ms a frame$/);
  await page.waitForTimeout(1500);
  const sharp = await rate();
  await page.fill("#qp","51");
  await stats(/^Quantizer 51/);
  await page.waitForTimeout(1500);
  const crushed = await rate();
  assert.ok(crushed > 0 && crushed < sharp/2,`${crushed} kbit/s at 51, ${sharp} at 24`);

  // Pausing stops the pictures, and the slider still encodes one.
  await page.click("#pause");
  await page.fill("#qp","10");
  await stats(/^Quantizer 10/);
  const shot = () => page.locator("#stage").evaluate(stage => stage.toDataURL());
  const frozen = await shot();
  await page.waitForTimeout(400);
  assert.equal(await shot(),frozen);
  await page.click("#pause");
  await page.waitForTimeout(400);
  assert.notEqual(await shot(),frozen);

  // An I420 frame of one byte is the green or pink the footer shows, and the logo then comes back.
  const navy = await pixel();
  for (const [press,byte,label] of [[() => page.click("#stage"),0,"0x00"],[() => page.click("#ones"),255,"0xFF"]]) {
    const [y,u,v] = [byte,byte-128,byte-128];
    const rgb = [y+1.402*v,y-.344136*u-.714136*v,y+1.772*u].map(x => Math.round(Math.min(255,Math.max(0,x))));
    await press();
    await stats(new RegExp(`^Every byte is ${label}$`));
    const shown = await pixel();
    assert.ok(shown.every((x,i) => Math.abs(x-rgb[i]) <= 1),`${label}: ${shown} is not ${rgb}`);
    await stats(/^Quantizer/);
    await page.waitForTimeout(300);
    const back = await pixel();
    assert.ok(back.every((x,i) => Math.abs(x-navy[i]) < 12),`${back} is not navy`);
  }

  await browser.contexts()[0].grantPermissions(["clipboard-read","clipboard-write"]);
  await page.click(".actions button");
  await page.locator(".actions button").first().getByText("Copied").waitFor();
  assert.match(await page.evaluate(() => navigator.clipboard.readText()),/^Read https:\/\/kodecs\.kixel\.me\/llms\.txt/);

  for (const width of [320,360,390,768,1024,1440]) {
    await page.setViewportSize({width,height:800});
    const wide = await page.evaluate(() => document.documentElement.scrollWidth > innerWidth
      && [...document.querySelectorAll("body *")].filter(el => !el.closest("pre") && el.getBoundingClientRect().right > innerWidth).map(el => el.outerHTML.slice(0,80)));
    assert.equal(wide,false,`overflow at ${width}: ${wide}`);
  }

  // A phone that turns gets the logo's other layout, through a codec of the new size.
  await page.setViewportSize({width:390,height:844});
  const layout = () => page.locator("#stage").evaluate(stage => [stage.width,stage.height]);
  for (const [width,height,size] of [[844,390,[320,128]],[390,844,[160,192]]]) {
    await page.setViewportSize({width,height});
    await page.waitForTimeout(100);
    assert.deepEqual(await layout(),size);
    const before = await page.locator("#stage").evaluate(stage => stage.toDataURL());
    await page.waitForTimeout(700);
    assert.notEqual(await page.locator("#stage").evaluate(stage => stage.toDataURL()),before,`still at ${width}`);
  }

  // With reduced motion, one frame per move of the slider.
  const still = await browser.newPage({reducedMotion:"reduce"});
  const stillErrors = watch(still);
  await still.goto(server.url.href);
  await still.waitForFunction(() => /^Quantizer 24, [\d,]+ bytes/.test(document.getElementById("stats").textContent));
  assert.ok(await still.locator("#pause").isHidden());

  const lab = await browser.newPage();
  const labErrors = watch(lab);
  await lab.goto(new URL("/lab/",server.url).href);
  await lab.waitForFunction(() => /4 frames · fixture.h264/.test(document.getElementById("inspector-status").textContent));

  assert.deepEqual([...errors,...stillErrors,...labErrors],[]);
  console.log(`Chromium ${browser.version()}: logo ${sharp} kbit/s at 24 and ${crushed} at 51, lab, zero errors`);
} catch (error) {
  console.error(errors,await page?.locator("#stats").textContent());
  throw error;
} finally {
  await browser.close();
  server.stop();
}
