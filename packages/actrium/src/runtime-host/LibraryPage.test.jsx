import { afterEach, expect, mock, test } from 'bun:test';
import React from 'react';
import { act, create } from 'react-test-renderer';

mock.module('react-native', () => ({
  Image: 'Image', Pressable: 'Pressable', Text: 'Text', View: 'View',
  Platform: { OS: 'android' }, useColorScheme: () => 'light',
  StyleSheet: { create: styles => styles, hairlineWidth: 1 },
  SectionList: props => (
    <list {...props}>
      {props.ListHeaderComponent}
      {props.sections.map(section => (
        <React.Fragment key={section.key}>
          {props.renderSectionHeader({ section })}
          {section.data.map((item, index) => (
            <React.Fragment key={item.id}>{props.renderItem({ item, index, section })}</React.Fragment>
          ))}
          {props.renderSectionFooter({ section })}
        </React.Fragment>
      ))}
    </list>
  ),
}));
const { LibraryPage } = await import('./LibraryPage');
const visit = { id: 'a', title: 'Long'.repeat(80), appURL: 'https://example.org/' + 'x'.repeat(300), visitTime: 1000 };
let tree;
const previous = globalThis.IS_REACT_ACT_ENVIRONMENT;
afterEach(() => {
  act(() => tree?.unmount());
  globalThis.IS_REACT_ACT_ENVIRONMENT = previous;
});

function render(props = {}) {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  act(() => { tree = create(<LibraryPage kind="history" items={[visit]} actions={{}} {...props} />); });
  return tree.root.findByType('list').props;
}

function textNode(value) {
  return tree.root.findAllByType('Text').find(node => node.props.children === value);
}

const style = node => Object.assign({}, ...[node.props.style].flat());

test('history limits rendering work and keeps actions bound to the visit', () => {
  const open = mock();
  const remove = mock();
  const list = render({ actions: { open, remove } });
  expect(list.windowSize).toBeLessThan(21);
  expect(list.maxToRenderPerBatch).toBeLessThan(10);
  const [link, trash] = tree.root.findAllByType('Pressable');
  link.props.onPress();
  trash.props.onPress();
  expect(open).toHaveBeenCalledWith('a');
  expect(remove).toHaveBeenCalledWith('a');
});

test('long history labels share a wide row and stack when the pane shrinks', () => {
  const list = render();
  for (const width of [900, 360, 900]) {
    act(() => list.onLayout({ nativeEvent: { layout: { width } } }));
    const title = textNode(visit.title);
    const url = textNode(visit.appURL);
    expect(style(title.parent).flexDirection).toBe(width === 360 ? 'column' : 'row');
    expect(style(title).flexShrink).toBe(1);
    expect(style(title).maxWidth).toBe(width === 360 ? '100%' : '50%');
    expect(title.props.numberOfLines).toBe(1);
    expect(url.props.numberOfLines).toBe(1);
    expect(title.props.ellipsizeMode).toBe('tail');
    expect(url.props.ellipsizeMode).toBe('middle');
  }
});

test('bookmarks keep their existing list and title sizing', () => {
  const list = render({ kind: 'bookmarks', items: [{ id: 'b', title: 'Bookmark', createdAt: 0 }] });
  expect(list.windowSize).toBeUndefined();
  expect(style(textNode('Bookmark')).flexShrink).toBe(0);
});

test('a full page reuses unchanged rows and respects host time labels', () => {
  const items = Array.from({ length: 200 }, (_, i) => ({
    ...visit, id: String(i), visitTimeLabel: '09:00', visitTime: i * 86400000,
  }));
  const actions = { open: mock(), remove: mock() };
  render({ items, actions });
  const links = () => tree.root.findAllByType('Pressable').filter(node => node.props.accessibilityRole === 'link');
  const before = links().map(node => node.props.onPress);
  expect(before).toHaveLength(200);
  expect(textNode('09:00')).toBeDefined();
  act(() => tree.update(<LibraryPage kind="history" items={items} actions={actions} />));
  const after = links().map(node => node.props.onPress);
  expect(after.every((handler, i) => handler === before[i])).toBe(true);
  after[199]();
  expect(actions.open).toHaveBeenCalledWith('199');
});

test('history paging still works on a narrow pane', () => {
  const setPage = mock();
  const list = render({ page: { index: 1, count: 3 }, actions: { setPage } });
  act(() => list.onLayout({ nativeEvent: { layout: { width: 360 } } }));
  const [newer, older] = tree.root.findAllByType('Pressable');
  newer.props.onPress();
  older.props.onPress();
  expect(setPage.mock.calls).toEqual([[0], [2]]);
});
