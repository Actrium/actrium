function tokenTree(tokens) {
  const root = [];
  const stack = [root];
  for (const token of tokens) {
    if (token.nesting === -1) {
      stack.pop();
      continue;
    }
    const node = { token, children: token.children ? tokenTree(token.children) : [] };
    stack.at(-1).push(node);
    if (token.nesting === 1) stack.push(node.children);
  }
  return root;
}

export function inlineText(token) {
  if (token.type === 'hardbreak') return '\n';
  if (token.type === 'softbreak') return ' ';
  return token.content;
}

function textUnit(unitId, nodeId, text) {
  return { kind: 'text', unitId, nodeId, text, node: { type: 'text', value: text } };
}

function indexInline(nodes, nodeId, path, units) {
  return nodes.map(({ token, children }, index) => {
    const unitId = `${path}.${index}`;
    if (token.type === 'math_inline') {
      units.push({ kind: 'atom', unitId, nodeId, label: 'Formula',
        node: { type: 'math_inline', value: token.content }, payload: {} });
      return { token, children, unitId };
    }
    if (children.length && token.type !== 'image') {
      return { token, children: indexInline(children, nodeId, unitId, units) };
    }
    const text = inlineText(token);
    if (text) units.push(textUnit(unitId, nodeId, text));
    return { token, children };
  });
}

function indexBlocks(nodes, path, units) {
  return nodes.map(({ token, children }, index) => {
    const nodeId = `${path}.${index}`;
    const blockUnits = [];
    if (token.type === 'inline') {
      children = indexInline(children, nodeId, nodeId, blockUnits);
    } else if (token.type === 'code_block' || (token.type === 'fence' && !token.meta)) {
      const text = token.content.trimEnd();
      if (text) blockUnits.push(textUnit(`${nodeId}.code`, nodeId, text));
    } else {
      return { token, children: indexBlocks(children, nodeId, units) };
    }

    if (blockUnits.length && units.length) {
      units.push({ kind: 'break', unitId: `${nodeId}.break`, nodeId, text: '\n', reason: 'block' });
    }
    units.push(...blockUnits);
    return { token, children, nodeId, unitIds: blockUnits.map(({ unitId }) => unitId) };
  });
}

export function prepareGuestMarkdown(tokens) {
  const units = [];
  const blocks = indexBlocks(tokenTree(tokens), 'markdown', units);
  return { blocks, units };
}
