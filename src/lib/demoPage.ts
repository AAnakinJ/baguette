// The animated demo for the terminal version: the same drawing code, run by the computer's
// browser (hidden) on a page made by Baguette. `npm run build:cli-demo` puts it in one file.
import { buildDemo, type DemoInput } from "./demo";

const at = (id: string) => document.getElementById(id) as HTMLElement;
const input = JSON.parse(at("in").textContent ?? "") as DemoInput;

// The browser hands the page over as soon as it is loaded, whatever is still being drawn. So the
// pictures are part of the page (it is not "loaded" without them) and the drawing waits for nothing.
const pictures = new Map(
  input.shots.map((s) => {
    const img = new Image();
    img.src = s.url;
    document.body.append(img);
    return [s.url, img];
  }),
);

addEventListener("load", () => {
  void buildDemo(input, async (url) => pictures.get(url)!).then((gif) => {
    let text = "";
    // In pieces: too many arguments at once would fail on a large picture.
    for (let i = 0; i < gif.length; i += 8192) text += String.fromCharCode(...gif.subarray(i, i + 8192));
    at("out").textContent = btoa(text);
  });
});
