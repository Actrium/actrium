import assert from 'node:assert/strict';
import test from 'node:test';
import { createGuestPlantumlAdapter } from '../../../packages/actrium/src/runtime-host/guest-diagram-policy.mjs';
import { createMarkdownParseScheduler } from '../../../packages/actrium/src/runtime-host/markdown-parse-scheduler.mjs';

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
  const submit = (enqueue, text, abort = signal) => enqueue(() => parse(text), abort, text);
  const first = assert.rejects(submit(schedule, 'Initial'), /initial parse failed/);
  const old1 = submit(schedule, 'Old one');
  const other = submit(newMessage(), 'Other message');
  const old2 = submit(schedule, 'Old two');
  const final = submit(schedule, 'Final text');
  const closed = new AbortController();
  const cancelled = submit(newMessage(), 'Closed tab', closed.signal);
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

test('Guest PlantUML fails closed when restricted rendering is unavailable', async () => {
  const code = '@startuml\nactor Alice\nAlice -> Bob: Hello\n@enduml';
  await assert.rejects(createGuestPlantumlAdapter(undefined).render(code), /Restricted PlantUML rendering unavailable/);
  const missingNativeMethod = new Error('Rebuild the native app.');
  await assert.rejects(createGuestPlantumlAdapter(async () => { throw missingNativeMethod; }).render(code), missingNativeMethod);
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
