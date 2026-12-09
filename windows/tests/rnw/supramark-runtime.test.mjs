import assert from 'node:assert/strict';
import test from 'node:test';
import { canRenderGuestDiagram } from '../../../packages/actrium/src/runtime-host/guest-diagram-policy.mjs';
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

test('keeps requests alive when a tab closes before React unmounts it', async () => {
  const { createSupramarkRequests } = await import('../../rnw/supramark-requests.mjs');
  const pending = new Map();
  const requests = createSupramarkRequests(async (json) => {
    const request = JSON.parse(json);
    assert.equal(request.method, 'supramark.process');
    return new Promise((resolve, reject) => pending.set(request.view, { resolve, reject }));
  });

  const secondTab = requests.parse('Second tab');
  await Promise.resolve();
  // Transport::CloseView rejects work for the closing view before React cleanup.
  pending.get('first-tab')?.reject(new Error('The ACTR view has closed.'));
  assert.deepEqual([...pending.keys()], ['']);
  pending.get('').resolve(JSON.stringify('second tab AST'));
  assert.equal(await secondTab, 'second tab AST');
});

test('coalesces streaming revisions and parses the final message during a slow chart', async (context) => {
  context.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const { createMarkdownUpdates, createSupramarkRequests } = await import('../../rnw/supramark-requests.mjs');
  const chart = Promise.withResolvers();
  const sent = [];
  const requests = createSupramarkRequests(async (json) => {
    const { payload } = JSON.parse(json);
    sent.push([payload.operation, payload.source]);
    return JSON.stringify(payload.operation === 'parse' ? payload.source : await chart.promise);
  });
  let reading;
  const updates = createMarkdownUpdates((source) => { reading = requests.parse(source); });

  const rendering = requests.render('mermaid', 'slow chart');
  await Promise.resolve();
  for (let index = 0; index < 256; index++) updates.update(`Partial ${index}`, 'streaming');
  context.mock.timers.tick(50);
  assert.equal(await reading, 'Partial 255');
  updates.update('Obsolete', 'streaming');
  updates.update('Final text', 'complete');
  assert.equal(await reading, 'Final text');
  context.mock.timers.tick(50);
  assert.deepEqual(sent, [['render', 'slow chart'], ['parse', 'Partial 255'], ['parse', 'Final text']]);
  chart.resolve('<svg/>');
  assert.equal(await rendering, '<svg/>');
});

test('expires a request that times out in the transport queue', async (context) => {
  context.mock.timers.enable({ apis: ['setTimeout', 'Date'] });
  const { createSupramarkRequests } = await import('../../rnw/supramark-requests.mjs');
  const active = Promise.withResolvers();
  const sent = [];
  const requests = createSupramarkRequests(async (json) => {
    const { payload } = JSON.parse(json);
    sent.push(payload.source);
    return JSON.stringify(await active.promise);
  });
  const first = assert.rejects(requests.render('mermaid', 'in transit'), /timed out/);
  const queued = assert.rejects(requests.render('mermaid', 'queued'), /timed out/);
  await Promise.resolve();
  context.mock.timers.tick(20_000);
  await Promise.all([first, queued]);
  assert.deepEqual(sent, ['in transit']);
  active.resolve('<svg/>');
  await requests.render('mermaid', 'new chart');
  assert.deepEqual(sent, ['in transit', 'new chart']);
});

test('accepts a PlantUML actor and retains the restriction on directives', () => {
  const code = '@startuml\nactor Alice\nparticipant Bob\nAlice -> Bob: Hello\n@enduml';
  assert.equal(canRenderGuestDiagram({ engine: 'plantuml', code }), true);
  assert.equal(canRenderGuestDiagram({ engine: 'plantuml', code: code.replace('actor Alice', 'actr Alice') }), false);
  assert.equal(canRenderGuestDiagram({ engine: 'plantuml', code: code.replace('actor Alice', '!include extra.puml') }), false);
});
