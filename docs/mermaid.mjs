// Render at build time. Serve the graph as an image so each instance has
// its own marker IDs and no executable access to the surrounding page.
import { readFileSync } from 'node:fs';
import { renderMermaidSVG } from 'beautiful-mermaid';

const theme = {
  bg: '#101b25', fg: '#f1f7fc', muted: '#bdd1e0', surface: '#1c3140',
  accent: '#76e3c3', line: '#71b9b3', border: '#526f81', font: 'system-ui',
  padding: 16, nodeSpacing: 18, layerSpacing: 26, transparent: true
};

const styles = `
  .node text { font-weight: 600 }
  .node tspan + tspan { font-weight: 400; fill: #bfd2df }
  .node rect { stroke-width: 1.15 }
  .node[data-shape="rectangle"] rect { rx: 8px; ry: 8px }
  .node[data-shape="rounded"] rect { fill: #143f3b; stroke: #54c5a8; rx: 9px; ry: 9px }
  .node[data-shape="rounded"] text, .node[data-shape="rounded"] tspan { fill: #a8f7db }
  .node[data-shape="stadium"] rect { fill: #abf4dc; stroke: #abf4dc }
  .node[data-shape="stadium"] text, .node[data-shape="stadium"] tspan { fill: #0f3733 }
  .node[data-shape="diamond"] polygon { fill: #392f25; stroke: #dfb680 }
  .node[data-shape="diamond"] text { fill: #ffdaae }
  .subgraph > rect { fill: #13242f; stroke: #385166; rx: 10px; ry: 10px }
  .subgraph > text { fill: #c3d7e6; font-weight: 600 }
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
