import assert from 'node:assert/strict';
import test from 'node:test';
import { processSupramarkRequest } from '../../../packages/actrium/src/runtime-host/guest-supramark-web/requests.mjs';

test('passes a full document and its flags to the SupraMark parser', async () => {
  const markdown = '# Heading\n\nInline $x$.\n\n```mermaid\ngraph TD\n```';
  const options = { wikilink: true };
  const ast = JSON.stringify({ type: 'root', children: [], ast_version: 2 });
  const result = await processSupramarkRequest({ operation: 'parse', source: markdown, options }, {
    parseJson(source, flags) {
      assert.equal(source, markdown);
      assert.deepEqual(flags, options);
      return ast;
    },
  });
  assert.equal(result, ast);
});

test('passes engine code and options through and returns the original SVG', async () => {
  const source = 'graph TD\nA --> B';
  const options = { theme: 'dark' };
  const svg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"></svg>';
  const result = await processSupramarkRequest({ operation: 'render', engine: 'mermaid', source, options }, {
    render(request) {
      assert.deepEqual(request, { engine: 'mermaid', code: source, options });
      return { success: true, format: 'svg', payload: svg };
    },
  });
  assert.equal(result, svg);
});

test('propagates engine failures to the component', async () => {
  await assert.rejects(processSupramarkRequest({ operation: 'render', engine: 'mermaid', source: 'bad syntax' }, {
    render() {
      return { success: false, error: { message: 'Invalid Mermaid source.' } };
    },
  }), /Invalid Mermaid source/);
});
