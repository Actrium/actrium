import React from 'react';
import { ActivityIndicator, Platform, Pressable, ScrollView, Text, View, useColorScheme } from 'react-native';
import type { NativePreview } from './native-preview';
import { SelectionScrollContext, useSelectionScroll } from './selection-scroll';
import { Action, PageNavigation, type PreviewControls } from './PreviewControls';
import { PDFPreview } from './PDFPreview';
import { CachedImagePreview } from './CachedImagePreview';
import { formatJson, type AttachmentPreview as Preview } from './text-preview';

type Props = {
  preview: Preview;
  close: () => void;
  copy: (text: string) => void;
  Markdown?: React.ComponentType<Record<string, unknown>>;
};

const light = {
  background: '#ffffff', line: '#dce1e8', punctuation: '#222936', key: '#2158a5',
  string: '#146345', number: '#9c4505', literal: '#7838a4',
};
const night = {
  background: '#171a21', line: '#363d4a', punctuation: '#edf1fa', key: '#91bdff',
  string: '#8ddcb3', number: '#ffb571', literal: '#d9a3ff',
};

class MarkdownBoundary extends React.Component<React.PropsWithChildren<{ fallback: React.ReactNode }>> {
  state = { failed: false };
  static getDerivedStateFromError() { return { failed: true }; }
  render() { return this.state.failed ? this.props.fallback : this.props.children; }
}

type DocumentProps = Omit<Props, 'preview'> & { preview: Extract<Preview, { text: string | null }> };

function DocumentBody({ preview, Markdown, dark }: Pick<DocumentProps, 'preview' | 'Markdown'> & {
  dark: boolean;
}) {
  const { text, kind } = preview;
  const colors = dark ? night : light;
  const [literal, setLiteral] = React.useState(false);
  const onPreviewError = React.useCallback(() => setLiteral(true), []);
  const parts = React.useMemo(() => kind === 'json' && text ? formatJson(text) : null, [kind, text]);
  const original = <Text selectable style={{ fontSize: 15, lineHeight: 23, color: colors.punctuation }}>
    {parts ? parts.map(({ kind, text }, index) => <Text key={index} style={{ color: colors[kind] }}>{text}</Text>) : text}
  </Text>;

  if (text === null) return <View style={{ alignItems: 'center' }}>
    <Text style={{ color: colors.punctuation }}>This file is too large to preview here. Choose “Open in…” to view it in another app.</Text>
  </View>;
  if (!text) return <Text style={{ color: colors.punctuation }}>Empty file</Text>;
  if (kind !== 'markdown' || !Markdown || literal) return original;
  return <MarkdownBoundary fallback={original}>
    <Markdown markdown={text} sourceState="complete" theme={dark ? 'dark' : 'light'} onPreviewError={onPreviewError} />
  </MarkdownBoundary>;
}

function ExportAction({ save, color, message }: {
  save: () => Promise<{ saved: boolean }>; color: string; message: (text: string) => void;
}) {
  const [saving, setSaving] = React.useState(false);
  async function onPress() {
    if (saving) return;
    setSaving(true);
    message('');
    try {
      await save();
    } catch {
      message('Could not export this file.');
    } finally {
      setSaving(false);
    }
  }
  return <Action id="preview-export" label="Export" color={color} disabled={saving} onPress={onPress} />;
}

function useTextPages(preview: Preview, report: (message: string) => void) {
  const pages = 'text' in preview ? preview.pages : undefined;
  const [page, setPage] = React.useState<{ index: number; text: string }>();
  const [loading, setLoading] = React.useState(false);
  const pending = React.useRef<object | null>(null);
  React.useEffect(() => {
    setPage(undefined);
    setLoading(false);
    return () => { pending.current = null; };
  }, [pages]);

  async function jump(index: number) {
    if (!pages || pending.current) return;
    const request = {};
    pending.current = request;
    setLoading(true);
    report('');
    try {
      const text = await pages.load(index);
      if (pending.current === request) setPage({ index, text });
    } catch {
      if (pending.current === request) report('Could not load this page. Try again or reopen the file.');
    } finally {
      if (pending.current === request) {
        pending.current = null;
        setLoading(false);
      }
    }
  }

  return {
    visible: page && 'text' in preview ? { ...preview, text: page.text } : preview,
    navigation: pages && { index: page?.index ?? 0, count: pages.count, jump },
    loading,
  };
}

function copySource(text: string, copy: Props['copy'], report: (message: string) => void) {
  try {
    copy(text);
    report('Copied');
  } catch {
    report('Could not copy the text.');
  }
}

export function AttachmentPreview({ preview, Markdown, copy, close }: Props) {
  const dark = useColorScheme() === 'dark';
  const colors = dark ? night : light;
  const [message, setMessage] = React.useState('');
  const [failed, setFailed] = React.useState(false);
  const [opening, setOpening] = React.useState(false);
  const fail = React.useCallback(() => setFailed(true), []);
  const controls = {
    accent: colors.key, foreground: colors.punctuation, border: colors.line,
    fail,
  };
  const { visible, navigation, loading } = useTextPages(preview, setMessage);
  const text = 'text' in visible ? visible.text : null;
  async function openExternal() {
    if (!('openExternal' in preview) || opening) return;
    setOpening(true);
    try {
      await preview.openExternal();
      close();
    } catch {
      setOpening(false);
      setMessage('Could not open this file in another app.');
    }
  }

  return <View accessibilityViewIsModal style={{
    position: 'absolute', top: 0, left: 0, right: 0, bottom: 0, zIndex: 100, backgroundColor: colors.background,
  }}>
    <View testID="preview-header" style={{ flexDirection: 'row', alignItems: 'center', paddingLeft: 16,
      paddingRight: 7, minHeight: 52, borderBottomColor: colors.line, borderBottomWidth: 1 }}>
      <Text testID="preview-title" numberOfLines={1} ellipsizeMode="middle"
        style={{ flex: 1, color: colors.punctuation, fontWeight: '600', fontSize: 16 }}>{preview.name}</Text>
      {text ? <Action id="preview-copy" label={navigation ? 'Copy page' : 'Copy'} title={navigation ? 'Copy current page' : 'Copy source'}
        color={colors.key} onPress={() => copySource(text, copy, setMessage)} /> : null}
      {'openExternal' in preview && <Action id="preview-open-external" label="Open in…" disabled={opening}
        onPress={openExternal} color={colors.key} />}
      {preview.exportFile && <ExportAction save={preview.exportFile} color={colors.key} message={setMessage} />}
      <Action id="preview-close" label="Close" color={colors.key} onPress={close} />
    </View>
    {message ? <Text accessibilityLiveRegion="polite" style={{ color: colors.punctuation, margin: 12 }}>{message}</Text> : null}
    <PreviewBody key={navigation?.index} preview={visible} Markdown={Markdown} controls={controls} failed={failed} dark={dark} />
    {navigation && <View style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'center', borderTopWidth: 1, borderColor: colors.line }}>
      <PageNavigation navigation={navigation} controls={controls} loading={loading} />
      {loading && <ActivityIndicator color={colors.key} />}
    </View>}
  </View>;
}

let nextPreviewSession = 0;

function NativeBody({ preview, fail }: {
  preview: NativePreview; fail: () => void;
}) {
  const [top, setTop] = React.useState<number>();
  const [ready, setReady] = React.useState(false);
  React.useLayoutEffect(() => {
    if (top == null) return;
    const session = ++nextPreviewSession;
    let active = true;
    setReady(false);
    preview.place(session, top).then(() => {
      if (active) setReady(true);
    }).catch(() => {
      if (active) fail();
    });
    return () => {
      active = false;
      preview.place(session, null).catch(() => {
        console.warn('[Actrium] Could not detach the native preview.');
      });
    };
  }, [preview, top, fail]);

  return <View testID={`preview-${preview.kind}`} style={{ flex: 1, justifyContent: 'center' }}
    onLayout={({ nativeEvent: { layout } }) => setTop(layout.height > 0 && layout.width > 0 ? layout.y : undefined)}>
    {!ready && <ActivityIndicator />}
  </View>;
}

function PreviewBody({ preview, Markdown, controls, failed, dark }: Pick<Props, 'preview' | 'Markdown'> & {
  controls: PreviewControls; failed: boolean; dark: boolean;
}) {
  const { locked, report } = useSelectionScroll();
  if (failed) return <View style={{ flex: 1, justifyContent: 'center', padding: 24 }}>
    <Text testID="preview-error" style={{ color: controls.foreground, textAlign: 'center' }}>
      {'uri' in preview ? 'Could not load this image.' : preview.kind === 'office'
        ? 'Could not preview this Office document.' : preview.kind === 'video'
        ? 'Could not play this video.' : 'This PDF is locked or could not be read.'}
    </Text>
  </View>;
  if ('place' in preview) return <NativeBody preview={preview} fail={controls.fail} />;
  if ('text' in preview) return <ScrollView
    scrollEnabled={!locked}
    nativeID={Platform.OS === 'macos' && preview.kind === 'markdown' ? 'actrium-markdown-preview' : undefined}
    style={{ flex: 1 }} contentContainerStyle={{ padding: 18 }}>
    <SelectionScrollContext.Provider value={report}>
      <DocumentBody preview={preview} Markdown={Markdown} dark={dark} />
    </SelectionScrollContext.Provider>
  </ScrollView>;
  return <View style={{ flex: 1, backgroundColor: dark ? '#101218' : '#eef1f5' }}>
    {'uri' in preview ? <CachedImagePreview uri={preview.uri} controls={controls} />
      : <PDFPreview source={preview} controls={controls} />}
  </View>;
}
