import { expect, test } from 'bun:test';
import type { ReactElement } from 'react';
import { Receiver } from '../../receiver';
import { ComponentRegistry } from '../../registry';
import type { Operation } from '../../types';

function history() {
  const registry = new ComponentRegistry();
  registry.register('View', () => null);
  registry.register('Text', () => null);
  const receiver = new Receiver(
    registry,
    () => {},
    () => {}
  );
  let batchId = 0;
  const apply = (...operations: Operation[]) => {
    const stats = receiver.applyBatch({ version: 1, batchId: ++batchId, operations });
    expect(stats.failed).toBe(0);
    return receiver.render() as ReactElement<{ children: ReactElement<{ children: string }>[] }>;
  };
  const root = apply(
    { op: 'CREATE', type: 'View', id: 1, props: {} },
    { op: 'CREATE', type: 'View', id: 2, props: {} },
    { op: 'CREATE', type: '__TEXT__', id: 3, props: { text: 'live' } },
    { op: 'CREATE', type: '__TEXT__', id: 4, props: { text: 'saved' } },
    { op: 'APPEND', id: 0, parentId: 0, childId: 1 },
    { op: 'APPEND', id: 0, parentId: 1, childId: 2 },
    { op: 'APPEND', id: 0, parentId: 1, childId: 3 },
    { op: 'APPEND', id: 0, parentId: 2, childId: 4 }
  );
  return { registry, receiver, apply, root };
}

test('a streamed change only rebuilds the path to the changed message', () => {
  const { root, apply } = history();
  const next = apply({ op: 'TEXT', id: 3, text: 'live reply' });
  expect(next.props.children[0]).toBe(root.props.children[0]);
  expect(next.props.children[1]?.props.children).toBe('live reply');
  const changed = apply({ op: 'UPDATE', id: 4, props: { text: 'edited' } });
  expect(changed.props.children[0]).not.toBe(next.props.children[0]);
  expect(changed.props.children[1]).toBe(next.props.children[1]);
});

test('order, removal, node reuse and registration changes reach the next render', () => {
  const { root, apply, registry, receiver } = history();
  const reordered = apply({ op: 'REORDER', id: 1, parentId: 1, childIds: [3, 2] });
  expect(reordered.props.children[1]).toBe(root.props.children[0]);
  const replacement = () => null;
  registry.unregister('Text');
  registry.register('Text', replacement);
  const changed = apply();
  expect(changed.props.children[0]?.type).toBe(replacement);
  expect(changed.props.children[1]).not.toBe(reordered.props.children[1]);
  const reused = apply(
    { op: 'DELETE', id: 3 },
    { op: 'CREATE', id: 3, type: '__TEXT__', props: { text: 'new' } },
    { op: 'APPEND', id: 0, childId: 3, parentId: 1 }
  );
  expect(reused.props.children[1]?.props.children).toBe('new');
  receiver.clear();
  expect(receiver.render()).toBeNull();
});
