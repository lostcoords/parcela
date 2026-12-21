import { readFileSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';

const require = createRequire(new URL('../docs/package.json', import.meta.url));
const { Resvg } = require('@resvg/resvg-js');
const source = readFileSync(new URL('../assets/brand/fence-buddy-reference.png', import.meta.url));
const width = source.readUInt32BE(16);
const height = source.readUInt32BE(20);
const frame = { x: width * 0.1, y: height * 0.1, width: width * 0.8, height: height * 0.8 };
const render = (area, outputWidth, outputHeight) => new Resvg(`<svg xmlns="http://www.w3.org/2000/svg" width="${outputWidth}" height="${outputHeight}" viewBox="${area.x} ${area.y} ${area.width} ${area.height}"><image width="${width}" height="${height}" href="data:image/png;base64,${source.toString('base64')}"/></svg>`).render();
const logo = render(frame, 512, 512);
writeFileSync(new URL('../assets/brand/logo.png', import.meta.url), logo.asPng());
