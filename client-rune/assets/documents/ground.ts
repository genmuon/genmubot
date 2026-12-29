/** What a see-through drawing lies on: dark under light lines, light under anything else. */
export function groundFor(image: HTMLImageElement) {
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = 48;
  const context = canvas.getContext("2d")!;
  context.drawImage(image, 0, 0, 48, 48);
  try {
    const { data } = context.getImageData(0, 0, 48, 48);
    let [light, seen] = [0, 0];
    for (let at = 0; at < data.length; at += 4) {
      seen += data[at + 3];
      light += ((data[at] * 3 + data[at + 1] * 6 + data[at + 2]) / 10) * data[at + 3];
    }
    return seen && light / seen > 200 ? "dark" : "light";
  } catch {
    return "light";
  }
}
