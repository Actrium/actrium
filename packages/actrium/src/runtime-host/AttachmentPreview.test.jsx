import { expect, test, mock, afterEach } from 'bun:test';
import React from 'react';
import { act, create } from 'react-test-renderer';

mock.module('react-native', () => ({
  ActivityIndicator: 'spinner', View: 'view', Pressable: 'pressable', Text: 'text', ScrollView: 'scroll', Image: 'image',
  Platform: { OS: 'macos' }, useColorScheme: () => 'light',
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
  expect(renderer.root.findByType('scroll').props.nativeID).toBeUndefined();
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
  expect(renderer.root.findByType('scroll').props.nativeID).toBe('actrium-markdown-preview');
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

test('image previews share the document header and expose zoom without copying', async () => {
  const { press, close } = await render({ uri: 'file:///photo.jpg', name: 'photo.jpg' });
  expect(renderer.root.findByProps({ testID: 'preview-title' }).props.children).toBe('photo.jpg');
  expect(renderer.root.findAllByProps({ testID: 'preview-copy' })).toHaveLength(0);
  await press('preview-zoom-in');
  expect(renderer.root.findByProps({ testID: 'preview-fit' }).findByType('text').props.children).toBe('125%');
  await press('preview-close');
  expect(close).toHaveBeenCalledTimes(1);
});

test('PDF uses the same title, zoom, navigation and close controls', async () => {
  const page = mock(async () => ({ count: 2, width: 600, height: 800, base64: '/9j/AAAA' }));
  const { press, close } = await render({ kind: 'pdf', name: 'file.pdf', page });
  expect(renderer.root.findByProps({ testID: 'preview-title' }).props.children).toBe('file.pdf');
  await press('preview-next');
  expect(renderer.root.findByProps({ testID: 'preview-page' }).props.children).toBe('2 / 2');
  await press('preview-zoom-in');
  await press('preview-close');
  expect(close).toHaveBeenCalledTimes(1);
});

test('broken PDF stays in the preview until the user opts to open externally', async () => {
  const { press, preview } = await render({ kind: 'pdf', name: 'bad.pdf', page: async () => { throw Error('locked'); } });
  expect(renderer.root.findByProps({ testID: 'preview-error' })).toBeDefined();
  expect(preview.openExternal).not.toHaveBeenCalled();
  await press('preview-open-external');
  expect(preview.openExternal).toHaveBeenCalledTimes(1);
});

test('closing a PDF stops page requests and releases the native reader', async () => {
  let resolve;
  const page = mock(() => new Promise(complete => { resolve = complete; }));
  const dispose = mock(() => {});
  await render({ name: 'report.pdf', kind: 'pdf', page, dispose });
  expect(page).toHaveBeenCalledTimes(1);
  await act(async () => renderer.unmount());
  renderer = null;
  await act(async () => resolve({ count: 12, width: 600, height: 800, base64: '/9j/AAAA' }));
  expect(page).toHaveBeenCalledTimes(1);
  expect(dispose).toHaveBeenCalledTimes(1);
});

test('image load failure leaves the same close action available', async () => {
  const { press, close } = await render({ uri: 'file:///bad.png', name: 'bad.png' });
  await act(async () => renderer.root.findByType('image').props.onError());
  expect(renderer.root.findByProps({ testID: 'preview-error' }).props.children).toContain('image');
  await press('preview-close');
  expect(close).toHaveBeenCalledTimes(1);
});

test('Office uses the RN header and only attaches Quick Look below the measured header', async () => {
  const place = mock(async () => {});
  const { preview, press, close } = await render({ kind: 'office', name: 'slides.pptx', place });
  expect(renderer.root.findByProps({ testID: 'preview-title' }).props.children).toBe('slides.pptx');
  expect(place).not.toHaveBeenCalled();
  const layout = renderer.root.findByProps({ testID: 'preview-office' }).props.onLayout;
  await act(async () => layout({ nativeEvent: { layout: { y: 53, width: 600, height: 400 } } }));
  const [first, top] = place.mock.calls[0];
  expect(top).toBe(53);
  await act(async () => layout({ nativeEvent: { layout: { y: 53, width: 800, height: 500 } } }));
  expect(place).toHaveBeenCalledTimes(1);
  await act(async () => layout({ nativeEvent: { layout: { y: 80, width: 800, height: 473 } } }));
  expect(place.mock.calls[1]).toEqual([first, null]);
  const [last, nextTop] = place.mock.calls[2];
  expect(last).not.toBe(first);
  expect(nextTop).toBe(80);
  await press('preview-close');
  expect(close).toHaveBeenCalledTimes(1);
  await act(async () => renderer.unmount());
  renderer = null;
  expect(place.mock.calls.at(-1)).toEqual([last, null]);
  expect(preview.openExternal).not.toHaveBeenCalled();
});

test('failed Office presentation keeps manual Open In and Close available', async () => {
  const place = mock(async (_, top) => { if (top !== null) throw Error('unavailable'); });
  const { press, preview } = await render({ kind: 'office', name: 'notes.doc', place });
  await act(async () => renderer.root.findByProps({ testID: 'preview-office' }).props.onLayout({
    nativeEvent: { layout: { y: 52, width: 600, height: 400 } },
  }));
  expect(renderer.root.findByProps({ testID: 'preview-error' }).props.children).toContain('Office');
  expect(preview.openExternal).not.toHaveBeenCalled();
  await press('preview-open-external');
  expect(preview.openExternal).toHaveBeenCalledTimes(1);
});

test('video shares the header and releases the same session after dismissal', async () => {
  const place = mock(async () => {});
  const { preview } = await render({ kind: 'video', name: 'clip.mp4', place });
  expect(renderer.root.findByProps({ testID: 'preview-title' }).props.children).toBe('clip.mp4');
  expect(renderer.root.findAllByProps({ testID: 'preview-copy' })).toHaveLength(0);
  const layout = renderer.root.findByProps({ testID: 'preview-video' }).props.onLayout;
  await act(async () => layout({ nativeEvent: { layout: { y: 52, width: 640, height: 360 } } }));
  const session = place.mock.calls[0][0];
  await act(async () => layout({ nativeEvent: { layout: { y: 52, width: 800, height: 450 } } }));
  expect(place).toHaveBeenCalledTimes(1);
  await act(async () => renderer.unmount());
  renderer = null;
  expect(place.mock.calls[1]).toEqual([session, null]);
  expect(preview.openExternal).not.toHaveBeenCalled();
});

test('a video error never launches another application without a press', async () => {
  const place = mock(async (_, top) => { if (top !== null) throw Error('unsupported'); });
  const { press, preview } = await render({ kind: 'video', name: 'broken.mov', place });
  await act(async () => renderer.root.findByProps({ testID: 'preview-video' }).props.onLayout({
    nativeEvent: { layout: { y: 52, width: 320, height: 200 } },
  }));
  expect(renderer.root.findByProps({ testID: 'preview-error' }).props.children).toContain('video');
  expect(preview.openExternal).not.toHaveBeenCalled();
  await press('preview-open-external');
  expect(preview.openExternal).toHaveBeenCalledTimes(1);
});

test('exports the reference even when the text exceeds the preview limit', async () => {
  const exportFile = mock(async () => ({ saved: false }));
  const { press, close } = await render({ text: null, exportFile });
  await press('preview-export');
  expect(exportFile).toHaveBeenCalledTimes(1);
  expect(close).not.toHaveBeenCalled();
});

test('a failed export keeps the preview usable and allows retry', async () => {
  const exportFile = mock(async () => { throw Error('disk full'); });
  const { press, close } = await render({ text: 'example', exportFile });
  await press('preview-export');
  expect(renderer.root.findByProps({ accessibilityLiveRegion: 'polite' }).props.children).toContain('Could not export');
  await press('preview-export');
  expect(exportFile).toHaveBeenCalledTimes(2);
  expect(close).not.toHaveBeenCalled();
});

test('a Markdown preview pauses its own scroll view during a handle drag', async () => {
  const { SelectionScrollContext } = await import('./selection-scroll');
  let report;
  function Markdown() {
    report = React.useContext(SelectionScrollContext);
    return null;
  }
  await render({ text: 'hello', kind: 'markdown' }, Markdown);
  const source = Symbol();
  await act(async () => report(source, true));
  expect(renderer.root.findByType('scroll').props.scrollEnabled).toBe(false);
  await act(async () => report(source, false));
  expect(renderer.root.findByType('scroll').props.scrollEnabled).not.toBe(false);
});

test('large text pages load on demand and copy only the visible page', async () => {
  const load = mock(async index => 'page ' + index);
  const { press, copy } = await render({ text: 'page 0', pages: { count: 16, load } });
  expect(load).not.toHaveBeenCalled();
  expect(renderer.root.findByProps({ testID: 'preview-page' }).props.children).toBe('1 / 16');
  await press('preview-next');
  expect(load).toHaveBeenCalledWith(1);
  expect(renderer.root.findByProps({ selectable: true }).props.children).toBe('page 1');
  await press('preview-copy');
  expect(copy).toHaveBeenCalledWith('page 1');
  await press('preview-previous');
  expect(renderer.root.findByProps({ testID: 'preview-page' }).props.children).toBe('1 / 16');
});

test('a failed page read keeps the current text and lets the user retry', async () => {
  const load = mock(async () => { throw Error('unavailable'); });
  const { press } = await render({ text: 'first', pages: { count: 2, load } });
  await press('preview-next');
  expect(renderer.root.findByProps({ selectable: true }).props.children).toBe('first');
  expect(renderer.root.findByProps({ accessibilityLiveRegion: 'polite' }).props.children).toContain('page');
  await press('preview-next');
  expect(load).toHaveBeenCalledTimes(2);
});
