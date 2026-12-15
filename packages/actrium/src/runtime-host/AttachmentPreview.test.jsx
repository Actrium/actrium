import { expect, test, mock, afterEach } from 'bun:test';
import React from 'react';
import { act, create } from 'react-test-renderer';

mock.module('react-native', () => ({
  View: 'view', Pressable: 'pressable', Text: 'text', ScrollView: 'scroll', Image: 'image',
  useColorScheme: () => 'light',
}));
const { AttachmentPreview } = await import('./AttachmentPreview');
let renderer;
const previous = globalThis.IS_REACT_ACT_ENVIRONMENT;
afterEach(async () => {
  if (renderer) await act(async () => renderer.unmount());
  globalThis.IS_REACT_ACT_ENVIRONMENT = previous;
});

async function render(fields, Markdown) {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  const copy = mock(() => {});
  const close = mock(() => {});
  const preview = { fileId: 'id', kind: 'text', name: 'notes.txt', openExternal: mock(async () => {}), ...fields };
  await act(async () => {
    renderer = create(<AttachmentPreview preview={preview} close={close} copy={copy} Markdown={Markdown} />);
  });
  const press = (id) => act(async () => { await renderer.root.findByProps({ testID: id }).props.onPress(); });
  return { press, copy, close, preview };
}

test('plain text is selectable, copied intact, and closable', async () => {
  const { press, copy, close } = await render({ text: 'first\nsecond' });
  expect(renderer.root.findByProps({ selectable: true }).props.children).toBe('first\nsecond');
  await press('preview-copy');
  expect(copy).toHaveBeenCalledWith('first\nsecond');
  await press('preview-close');
  expect(close).toHaveBeenCalledTimes(1);
});

test('valid JSON is highlighted but copy retains the input', async () => {
  const text = '{"name":true}';
  const { press, copy } = await render({ text, kind: 'json' });
  expect(renderer.root.findByProps({ selectable: true }).findAllByType('text').length).toBeGreaterThan(3);
  await press('preview-copy');
  expect(copy).toHaveBeenCalledWith(text);
});

test('invalid JSON shows the original text', async () => {
  await render({ text: '{broken', kind: 'json' });
  expect(renderer.root.findByProps({ selectable: true }).props.children).toBe('{broken');
});

test('a Markdown failure reveals the source', async () => {
  await render({ text: '# title', kind: 'markdown' }, props => <markdown {...props} />);
  const markdown = renderer.root.findByType('markdown');
  expect(markdown.props.sourceState).toBe('complete');
  await act(async () => markdown.props.onPreviewError());
  expect(renderer.root.findByProps({ selectable: true }).props.children).toBe('# title');
});

test('oversized files only open externally on demand', async () => {
  const { preview, press, close } = await render({ text: null });
  expect(preview.openExternal).not.toHaveBeenCalled();
  await press('preview-open-external');
  expect(preview.openExternal).toHaveBeenCalledTimes(1);
  expect(close).toHaveBeenCalledTimes(1);
});

test('the size warning remains dismissible when no application can open the file', async () => {
  const { press, close } = await render({ text: null, openExternal: async () => { throw Error('No viewer'); } });
  await press('preview-open-external');
  expect(close).not.toHaveBeenCalled();
  expect(renderer.root.findByProps({ accessibilityLiveRegion: 'polite' }).props.children).toContain('Could not open');
  await press('preview-close');
  expect(close).toHaveBeenCalledTimes(1);
});

test('image previews continue to use the native image URI', async () => {
  await render({ uri: 'file:///sample.png' });
  expect(renderer.root.findByType('image').props.source.uri).toBe('file:///sample.png');
});
