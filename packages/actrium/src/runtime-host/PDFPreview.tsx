import React from 'react';
import { ActivityIndicator, Image, ScrollView, View } from 'react-native';
import { pageLayout, pdfPage, type PdfPage, type PdfSource } from './pdf-preview';
import { ZoomBar, type PreviewControls } from './PreviewControls';

function usePages(source: PdfSource, fail: () => void) {
  const [count, setCount] = React.useState(1);
  const ratios = React.useRef(new Map<number, number>()).current;
  const [pages, setPages] = React.useState(new Map<number, PdfPage>());
  const wanted = React.useRef([0]);
  const pending = React.useRef<object | null>(null);
  React.useEffect(() => {
    return () => {
      pending.current = null;
      source.dispose?.();
    };
  }, [source]);

  // Serialize native requests. Scroll changes replace the pending range, never queue a whole document.
  async function load(indices: number[]) {
    wanted.current = indices;
    if (pending.current) return;
    const index = indices.find(i => !pages.has(i));
    if (index === undefined) return;
    const request = {};
    pending.current = request;
    try {
      const value = await source.page(index);
      if (pending.current !== request) return;
      const page = pdfPage(value, index);
      if (ratios.size && page.count !== count) throw new Error('The PDF changed.');
      ratios.set(index, page.ratio);
      setCount(page.count);
      const retained = new Map([...pages].filter(([i]) => wanted.current.includes(i)));
      if (wanted.current.includes(index)) retained.set(index, page);
      pending.current = null;
      setPages(retained);
    } catch {
      if (pending.current === request) fail();
    }
  }
  return { count, ratios, pages, load };
}

export function PDFPreview({ source, controls }: { source: PdfSource; controls: PreviewControls }) {
  const [zoom, setZoom] = React.useState(100);
  const [viewport, setViewport] = React.useState({ width: 320, height: 0 });
  const [y, setY] = React.useState(0);
  const vertical = React.useRef<ScrollView>(null);
  const { count, ratios, pages, load } = usePages(source, controls.fail);
  const width = Math.max(1, Math.floor(viewport.width * zoom / 100) - 24);
  const layout = React.useMemo(() => pageLayout(count, width, ratios, viewport.height),
    [count, width, ratios, ratios.size, viewport.height]);
  const index = layout.indexAt(y);
  const visible = layout.range(y, viewport.height);
  React.useEffect(() => { void load([index, ...visible.filter(i => i !== index)]); });

  function jump(target: number) {
    const offset = layout.top(target);
    setY(offset);
    vertical.current?.scrollTo({ y: offset, animated: false });
  }

  const previous = React.useRef(layout);
  React.useLayoutEffect(() => {
    const old = previous.current;
    previous.current = layout;
    if (old === layout) return;
    const anchor = old.indexAt(y);
    const fraction = (y - old.top(anchor)) / (old.top(anchor + 1) - old.top(anchor));
    const next = layout.top(anchor) + fraction * (layout.top(anchor + 1) - layout.top(anchor));
    if (Math.abs(next - y) < 1) return;
    setY(next);
    vertical.current?.scrollTo({ y: next, animated: false });
  }, [layout, y]);

  return <>
    <View style={{ flex: 1 }} onLayout={event => setViewport(event.nativeEvent.layout)}>
      <ScrollView horizontal contentContainerStyle={{ width: width + 24 }}>
        <ScrollView ref={vertical} style={{ width: width + 24, height: viewport.height }} scrollEventThrottle={32}
          onScroll={event => setY(Math.max(0, event.nativeEvent.contentOffset.y))}
          contentContainerStyle={{ height: Math.max(layout.height + 12, layout.top(count - 1) + viewport.height) }}>
          {visible.map(i => <View key={i} style={{ position: 'absolute', left: 12, top: layout.top(i) + 12,
            width, height: layout.top(i + 1) - layout.top(i) - 12, backgroundColor: '#fff', justifyContent: 'center' }}>
            {pages.has(i) ? <Image accessibilityLabel={`Page ${i + 1}`} source={{ uri: pages.get(i)!.uri }}
              resizeMode="contain" style={{ width: '100%', height: '100%' }} onError={controls.fail} />
              : <ActivityIndicator color={controls.accent} />}
          </View>)}
        </ScrollView>
      </ScrollView>
    </View>
    <ZoomBar zoom={zoom} setZoom={setZoom} controls={controls} navigation={{ index, count, jump }} />
  </>;
}
