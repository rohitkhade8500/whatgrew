// Minimal strict JSON (RFC 8259) reader written for QA.
// JSON.parse hides number spellings (1.0, 1e0) and duplicate keys.
// This reader keeps both so the QA model can apply the v1 rules.

export class JsonError extends Error {}

// QA-side guard so the oracle itself cannot overflow its stack.
// The v1 spec sets no nesting limit. Documents this deep are invalid v1 anyway.
export const MAX_DEPTH = 1000;

const NUMBER = /-?(0|[1-9][0-9]*)(\.[0-9]+)?([eE][+-]?[0-9]+)?/y;
const SIMPLE_ESCAPES = { '"': '"', '\\': '\\', '/': '/', b: '\b', f: '\f', n: '\n', r: '\r', t: '\t' };

export function parseStrictJson(text) {
  let i = 0;
  const fail = (why) => {
    throw new JsonError(`${why} at offset ${i}`);
  };
  const skipWs = () => {
    while (i < text.length && ' \t\n\r'.includes(text[i])) i++;
  };
  const literal = (word, value) => {
    if (!text.startsWith(word, i)) fail('bad literal');
    i += word.length;
    return { type: 'literal', value };
  };
  const string = () => {
    i++;
    let out = '';
    for (;;) {
      if (i >= text.length) fail('unterminated string');
      const c = text[i++];
      if (c === '"') return { type: 'string', value: out };
      if (c.charCodeAt(0) < 0x20) fail('control character in string');
      if (c !== '\\') {
        out += c;
        continue;
      }
      const e = text[i++];
      const hex = text.slice(i, i + 4);
      if (e !== undefined && Object.hasOwn(SIMPLE_ESCAPES, e)) out += SIMPLE_ESCAPES[e];
      else if (e === 'u' && /^[0-9a-fA-F]{4}$/.test(hex)) {
        out += String.fromCharCode(parseInt(hex, 16));
        i += 4;
      } else fail('bad escape');
    }
  };
  const number = () => {
    NUMBER.lastIndex = i;
    const m = NUMBER.exec(text);
    if (!m) fail('bad number');
    i += m[0].length;
    return { type: 'number', lexeme: m[0] };
  };
  const array = () => {
    i++;
    const items = [];
    skipWs();
    if (text[i] === ']') {
      i++;
      return { type: 'array', items };
    }
    for (;;) {
      items.push(value());
      skipWs();
      if (text[i] === ',') i++;
      else if (text[i] === ']') {
        i++;
        return { type: 'array', items };
      } else fail('expected , or ]');
    }
  };
  const object = () => {
    i++;
    const members = []; // ordered [key, node]; duplicates are preserved
    skipWs();
    if (text[i] === '}') {
      i++;
      return { type: 'object', members };
    }
    for (;;) {
      skipWs();
      if (text[i] !== '"') fail('expected key');
      const key = string().value;
      skipWs();
      if (text[i++] !== ':') fail('expected :');
      members.push([key, value()]);
      skipWs();
      if (text[i] === ',') i++;
      else if (text[i] === '}') {
        i++;
        return { type: 'object', members };
      } else fail('expected , or }');
    }
  };
  let depth = 0;
  const value = () => {
    skipWs();
    const c = text[i];
    if (c === '{' || c === '[') {
      if (++depth > MAX_DEPTH) fail('nesting too deep');
      const node = c === '{' ? object() : array();
      depth--;
      return node;
    }
    if (c === '"') return string();
    if (c === 't') return literal('true', true);
    if (c === 'f') return literal('false', false);
    if (c === 'n') return literal('null', null);
    return number();
  };
  if (text.charCodeAt(0) === 0xfeff) fail('byte order mark');
  const root = value();
  skipWs();
  if (i !== text.length) fail('trailing content');
  return root;
}
