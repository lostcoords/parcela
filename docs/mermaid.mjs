// Render only the diagrams in this page. The site needs no client-side renderer or font service.
import { readFileSync } from 'node:fs';
import { renderMermaidSVG } from 'beautiful-mermaid';

const diagrams = JSON.parse(readFileSync(0, 'utf8'));
const theme = {
  bg: '#101923', fg: '#edf5fa', accent: '#64e7c1', line: '#6bbcae',
  border: '#406071', surface: '#192933', muted: '#bdcfd9',
  font: 'system-ui', padding: 20, layerSpacing: 40,
};

const images = diagrams.map(source => {
  const svg = renderMermaidSVG(source, theme).replace(/^\s*@import .*$/gm, '');
  return 'data:image/svg+xml;base64,' + Buffer.from(svg).toString('base64');
});
process.stdout.write(JSON.stringify(images));
