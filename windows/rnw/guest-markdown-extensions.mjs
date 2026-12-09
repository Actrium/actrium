import { canRenderGuestDiagram } from '../../packages/actrium/src/runtime-host/guest-diagram-policy.mjs';

function lineText(state, line) {
  return state.src.slice(state.bMarks[line] + state.tShift[line], state.eMarks[line]);
}

function diagramFence(fence, state, start, end, silent) {
  const matched = fence(state, start, end, silent);
  if (!matched || silent) return matched;

  const token = state.tokens.at(-1);
  const engine = token.info.trim().split(/[\s{]/u, 1)[0].toLowerCase();
  if (!canRenderGuestDiagram({ engine, code: token.content })) return true;

  const closingLine = state.line - 1;
  const closing = lineText(state, closingLine).trimEnd();
  const fenceClosed = closingLine > start && state.sCount[closingLine] - state.blkIndent < 4
    && closing.length >= token.markup.length && [...closing].every((char) => char === token.markup[0]);
  token.meta = { engine, fence_closed: fenceClosed };
  return true;
}

function weatherBlock(state, start, end, silent) {
  if (state.sCount[start] - state.blkIndent >= 4) return false;
  const header = /^(:{3,})weather(?:[ \t]+(.*))?$/u.exec(lineText(state, start).trimEnd());
  if (!header) return false;

  for (let line = start + 1; line < end; line++) {
    const text = lineText(state, line).trimEnd();
    const indent = state.sCount[line] - state.blkIndent;
    if (text && indent < 0) return false;
    if (indent < 4 && text.length >= header[1].length && /^:+$/u.test(text)) {
      if (silent) return true;
      const token = state.push('guest_weather', '', 0);
      token.meta = {
        data: { format: header[2]?.trim() || 'yaml' },
        value: state.getLines(start + 1, line, state.blkIndent, false),
      };
      state.line = line + 1;
      return true;
    }
  }
  return false;
}

function mathBlock(state, start, end, silent) {
  if (state.sCount[start] - state.blkIndent >= 4 || lineText(state, start).trimEnd() !== '$$') return false;

  for (let line = start + 1; line < end; line++) {
    const text = lineText(state, line).trimEnd();
    const indent = state.sCount[line] - state.blkIndent;
    if (text && indent < 0) return false;
    if (indent < 4 && text === '$$') {
      if (silent) return true;
      const token = state.push('math_block', '', 0);
      token.content = state.getLines(start + 1, line, state.blkIndent, false);
      state.line = line + 1;
      return true;
    }
  }
  return false;
}

function mathInline(state, silent) {
  const { pos, posMax, src } = state;
  const start = pos + 1;
  if (src[pos] !== '$' || start === posMax || src[start] === '$' || /\s/u.test(src[start])) return false;

  for (let end = start; end < posMax && src[end] !== '\n'; end++) {
    if (src[end] === '\\' && (src[end + 1] === '$' || src[end + 1] === '\\')) {
      end++;
      continue;
    }
    if (src[end] !== '$') continue;
    // A closing dollar must touch the formula and cannot introduce another price.
    const next = end + 1 < posMax ? src[end + 1] : '';
    if (/\s/u.test(src[end - 1]) || /[0-9]/u.test(next)) return false;
    if (!silent) state.push('math_inline', '', 0).content = src.slice(start, end);
    state.pos = end + 1;
    return true;
  }
  return false;
}

export function registerGuestMarkdownExtensions(parser, fence) {
  const alt = ['paragraph', 'reference', 'blockquote', 'list'];
  parser.block.ruler.at('fence', diagramFence.bind(null, fence), { alt });
  parser.block.ruler.before('paragraph', 'guest_weather', weatherBlock, { alt });
  parser.block.ruler.before('paragraph', 'math_block', mathBlock, { alt });
  parser.inline.ruler.after('escape', 'math_inline', mathInline);
}
