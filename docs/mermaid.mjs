// Render at build time. Serve the graph as an image so each instance has
// its own marker IDs and no executable access to the surrounding page.
import { readFileSync } from 'node:fs';
import { renderMermaidSVG } from 'beautiful-mermaid';

const theme = {
  bg: '#fcfaf9', fg: '#21211f', muted: '#625d58', surface: '#fff',
  accent: '#ab3414', line: '#9f6b59', border: '#b9a89e', font: 'system-ui',
  padding: 16, nodeSpacing: 18, layerSpacing: 26, transparent: true
};

const styles = `
  .node text { font-weight: 600 }
  .node tspan + tspan { font-weight: 400; fill: #625d58 }
  .node rect { stroke-width: 1.15 }
  .node[data-shape="rectangle"] rect { rx: 8px; ry: 8px }
  .node[data-shape="rounded"] rect { fill: #fff1ea; stroke: #db8d73; rx: 9px; ry: 9px }
  .node[data-shape="rounded"] text, .node[data-shape="rounded"] tspan { fill: #892c15 }
  .node[data-shape="stadium"] rect { fill: #f8d0bf; stroke: #f8d0bf }
  .node[data-shape="stadium"] text, .node[data-shape="stadium"] tspan { fill: #702711 }
  .node[data-shape="diamond"] polygon { fill: #fff1ea; stroke: #d68064 }
  .node[data-shape="diamond"] text { fill: #892c15 }
  .subgraph > rect { fill: #f8f5f3; stroke: #b9a89e; rx: 10px; ry: 10px }
  .subgraph > text { fill: #554b45; font-weight: 600 }
  .edge { stroke-width: 1.4; stroke-linejoin: round }
`;

function image(source) {
  const svg = renderMermaidSVG(source, theme)
    .replace(/^\s*@import .*$/gm, '')
    .replace('</style>', styles + '</style>');
  return 'data:image/svg+xml;base64,' + Buffer.from(svg).toString('base64');
}

const diagrams = JSON.parse(readFileSync(0, 'utf8'));
const images = diagrams.map(source => {
  // A horizontal request path reads top to bottom on smaller screens.
  const narrow = source.replace(/^flowchart LR\b/, 'flowchart TD');
  return { src: image(source), narrow: narrow === source ? null : image(narrow) };
});
process.stdout.write(JSON.stringify(images));
