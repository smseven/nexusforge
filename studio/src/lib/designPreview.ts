// 정적 시안만 허용한다. inert template 안에서 정리하고, iframe sandbox와 CSP도 함께 적용한다.
const TAGS = new Set(('style div span p main header footer nav section article aside h1 h2 h3 h4 h5 h6 ' +
  'ul ol li dl dt dd a form button input textarea select option label fieldset legend table thead tbody tfoot tr th td ' +
  'strong em b i small code pre blockquote br hr img figure figcaption details summary ' +
  'svg g path rect circle ellipse line polyline polygon text tspan defs lineargradient radialgradient stop clippath title').split(' '));
const ATTRS = new Set(('id class style title role dir lang width height alt type value placeholder disabled checked selected ' +
  'readonly multiple rows cols for colspan rowspan open min max step ' +
  'viewbox fill stroke stroke-width stroke-linecap stroke-linejoin stroke-dasharray fill-rule clip-rule ' +
  'd x y x1 x2 y1 y2 cx cy r rx ry points transform opacity fill-opacity stroke-opacity ' +
  'offset stop-color stop-opacity gradientunits gradienttransform clip-path text-anchor font-size font-weight xmlns').split(' '));

export function designDocument(html: string): string {
  const template = document.createElement('template');
  template.innerHTML = html;
  for (const el of Array.from(template.content.querySelectorAll('*'))) {
    if (!TAGS.has(el.localName.toLowerCase())) {
      el.remove();
      continue;
    }
    for (const attr of Array.from(el.attributes)) {
      const name = attr.name.toLowerCase();
      const inlineImage = el.localName === 'img' && name === 'src' && /^data:image\/(png|jpeg|gif|webp);base64,/i.test(attr.value);
      if (!ATTRS.has(name) && !name.startsWith('aria-') && !inlineImage) el.removeAttribute(attr.name);
    }
  }
  const policy = "default-src 'none'; script-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'";
  return `<!doctype html><html><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="${policy}"><meta name="viewport" content="width=device-width, initial-scale=1"></head><body>${template.innerHTML}</body></html>`;
}
