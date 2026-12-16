// Draws Gill Audio's icon (a sharp four-point star with a rounded eighth note cut into it) as
// icon.svg and a 1024x1024 icon.png in the folder given. Needs Node and Playwright:
//   node draw-icon.js crates/gill-app/assets/icon
// AppIcon.icns (for the Mac app) is made from icon.png.
const { chromium } = require('playwright');
const out = process.argv[2];
const defs = `
<defs>
  <linearGradient id="bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#0d1526"/><stop offset="1" stop-color="#04060a"/></linearGradient>
  <linearGradient id="blue" x1="0.2" y1="0" x2="0.8" y2="1"><stop offset="0" stop-color="#b9d3ff"/><stop offset="0.5" stop-color="#5b93ff"/><stop offset="1" stop-color="#2a5ae6"/></linearGradient>
  <linearGradient id="white" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#ffffff"/><stop offset="1" stop-color="#d6e4ff"/></linearGradient>
  <radialGradient id="halo" cx="0.5" cy="0.5" r="0.55"><stop offset="0" stop-color="#3d7bff" stop-opacity="0.30"/><stop offset="1" stop-color="#3d7bff" stop-opacity="0"/></radialGradient>
  <filter id="shadow" x="-20%" y="-20%" width="140%" height="140%"><feDropShadow dx="0" dy="14" stdDeviation="16" flood-color="#000" flood-opacity="0.45"/></filter>
  <filter id="glow" x="-30%" y="-30%" width="160%" height="160%"><feGaussianBlur stdDeviation="12" result="b"/><feMerge><feMergeNode in="b"/><feMergeNode in="SourceGraphic"/></feMerge></filter>
  <filter id="soft" x="-30%" y="-30%" width="160%" height="160%"><feDropShadow dx="0" dy="6" stdDeviation="8" flood-color="#061026" flood-opacity="0.55"/></filter>
  <clipPath id="tile"><rect x="100" y="100" width="824" height="824" rx="185"/></clipPath>
</defs>`;
const tile = (inner) => `<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">${defs}
  <rect x="100" y="100" width="824" height="824" rx="185" fill="url(#bg)" filter="url(#shadow)"/>
  <g clip-path="url(#tile)"><rect x="100" y="100" width="824" height="824" fill="url(#halo)"/>${inner}</g>
  <rect x="101.5" y="101.5" width="821" height="821" rx="184" fill="none" stroke="#8fb4ff" stroke-opacity="0.16" stroke-width="3"/></svg>`;

const star = (() => {
  const pts = [];
  for (let i = 0; i < 8; i++) { const r = i % 2 ? 150 : 370, a = (-90 + i * 45) * Math.PI / 180; pts.push([512 + r * Math.cos(a), 512 + r * Math.sin(a)].map(v => v.toFixed(1)).join(',')); }
  return `<polygon points="${pts.join(' ')}" fill="url(#blue)" filter="url(#glow)"/>`;
})();

// An eighth note drawn in a 200x200 box (head bottom-left, stem, curling flag), all smooth curves.
const notePath = `
  <ellipse cx="74" cy="160" rx="38" ry="27" transform="rotate(-18 74 160)"/>
  <rect x="98" y="12" width="14" height="150" rx="7"/>
  <path d="M 98 20 C 98 11 111 9 112 17 C 115 37 138 49 150 66 C 162 83 160 101 151 113
           C 149 116 145 115 146 111 C 152 96 145 82 112 74 L 98 74 Z"/>`;
const note = (fill, s = 1.6, dx = 0, dy = 0, extra = '') =>
  `<g fill="${fill}" ${extra} transform="translate(${512 - 98 * s + dx} ${512 - 100 * s + dy}) scale(${s})">${notePath}</g>`;

const icon = star + note('#07101f', 1.8, 14, -34);

(async () => {
  require('fs').writeFileSync(`${out}/icon.svg`, tile(icon));
  const browser = await chromium.launch();
  const page = await browser.newPage({ viewport: { width: 1024, height: 1024 } });
  await page.setContent(`<html><body style="margin:0;background:transparent">${tile(icon)}</body></html>`);
  await page.screenshot({ path: `${out}/icon.png`, omitBackground: true, clip: { x: 0, y: 0, width: 1024, height: 1024 } });
  await browser.close();
})();
