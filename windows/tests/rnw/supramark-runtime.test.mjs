import assert from 'node:assert/strict';
import test from 'node:test';
import { canRenderGuestDiagram } from '../../../packages/actrium/src/runtime-host/guest-diagram-policy.mjs';
import { createMarkdownParseScheduler } from '../../rnw/markdown-parse-scheduler.mjs';

test('replaces waiting revisions without blocking other messages or parsing closed tabs', async () => {
  const active = Promise.withResolvers();
  const sent = [];
  const parse = async (source) => {
    sent.push(source);
    return source === 'Initial' ? await active.promise : source;
  };
  const newMessage = createMarkdownParseScheduler();
  const signal = new AbortController().signal;
  const schedule = newMessage();
  const first = assert.rejects(schedule(() => parse('Initial'), signal), /initial parse failed/);
  const old1 = schedule(() => parse('Old one'), signal);
  const other = newMessage()(() => parse('Other message'), signal);
  const old2 = schedule(() => parse('Old two'), signal);
  const final = schedule(() => parse('Final text'), signal);
  const closed = new AbortController();
  const cancelled = newMessage()(() => parse('Closed tab'), closed.signal);
  closed.abort();
  assert.equal(await old1, undefined);
  assert.equal(await old2, undefined);
  assert.equal(await cancelled, undefined);
  assert.deepEqual(sent, ['Initial']);

  active.reject(new Error('initial parse failed'));
  await first;
  assert.equal(await final, 'Final text');
  assert.equal(await other, 'Other message');
  assert.deepEqual(sent, ['Initial', 'Final text', 'Other message']);
});

test('accepts a PlantUML actor and retains the restriction on directives', () => {
  const code = '@startuml\nactor Alice\nparticipant Bob\nAlice -> Bob: Hello\n@enduml';
  assert.equal(canRenderGuestDiagram({ engine: 'plantuml', code }), true);
  assert.equal(canRenderGuestDiagram({ engine: 'plantuml', code: code.replace('actor Alice', 'actr Alice') }), false);
  assert.equal(canRenderGuestDiagram({ engine: 'plantuml', code: code.replace('actor Alice', '!include extra.puml') }), false);
});

test('Graphviz permits ordinary labels and inline tables in Guest charts', async () => {
  const { assertOfflineGraphviz } = await import('../../../packages/actrium/src/runtime-host/guest-graphviz-policy.mjs');
  assert.doesNotThrow(() => assertOfflineGraphviz('digraph { a [label="image = a word"]; a -> b }'));
  assert.doesNotThrow(() => assertOfflineGraphviz('digraph { a [label="First " + "node"]; a -> b }'));
  assert.doesNotThrow(() => assertOfflineGraphviz('digraph { a [image="", shapefile=""]; a -> b }'));
  assert.doesNotThrow(() => assertOfflineGraphviz(
    'digraph { a [label=<<TABLE><TR><TD>Inline content</TD></TR></TABLE>>] }',
  ));
});

test('Graphviz rejects attributes and HTML labels that read image files', async () => {
  const { assertOfflineGraphviz } = await import('../../../packages/actrium/src/runtime-host/guest-graphviz-policy.mjs');
  for (const code of [
    'digraph { a [image="sample.png"] }',
    'digraph { a ["im" /* comment */ + "age"="sample.png"] }',
    'digraph { subgraph { node ["shapefile"="sample"]; a } }',
    'digraph { a ["im\\\nage"="sample.png"] }',
    'digraph { a [label=<<TABLE><TR><TD><IMG SRC="sample.png"/></TD></TR></TABLE>>] }',
  ]) {
    assert.throws(() => assertOfflineGraphviz(code), /cannot load external files/);
  }
});
