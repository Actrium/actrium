import React from 'react';
import { ActivityIndicator, Platform, Pressable, ScrollView, Text, View, useColorScheme } from 'react-native';
import type { NativePreview } from './native-preview';
import { SelectionScrollContext, useSelectionScroll } from './selection-scroll';
import { Action, type PreviewControls } from './PreviewControls';
import { PDFPreview } from './PDFPreview';
import { CachedImagePreview } from './CachedImagePreview';
import { formatJson, type AttachmentPreview as Preview, type TextEditor } from './text-preview';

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
    <Text style={{ color: colors.punctuation }}>This file exceeds the 64 KiB text preview limit.</Text>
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

export function AttachmentPreview({ preview: source, Markdown, copy, close }: Props) {
  const [saved, setSaved] = React.useState<{ source: Preview; text: string }>();
  const [editing, setEditing] = React.useState(false);
  const preview = React.useMemo(() => saved?.source === source && 'text' in source
    ? { ...source, text: saved.text } : source, [saved, source]);
  const dark = useColorScheme() === 'dark';
  const colors = dark ? night : light;
  const [message, setMessage] = React.useState('');
  const [failed, setFailed] = React.useState(false);
  const fail = React.useCallback(() => setFailed(true), []);
  const controls = {
    accent: colors.key, foreground: colors.punctuation, border: colors.line,
    fail,
  };
  const finish = React.useCallback((updated?: string, error?: string) => {
    if (updated !== undefined) setSaved({ source, text: updated });
    setMessage(error ?? '');
    setEditing(false);
  }, [source]);
  if (editing && 'editor' in preview && preview.editor) {
    return <EditorPane editor={preview.editor} name={preview.name} colors={colors} finish={finish} />;
  }

  return <View accessibilityViewIsModal style={{
    position: 'absolute', top: 0, left: 0, right: 0, bottom: 0, zIndex: 100, backgroundColor: colors.background,
  }}>
    <PreviewHeader preview={preview} copy={copy} close={close} colors={colors}
      message={setMessage} edit={() => setEditing(true)} />
    {message ? <Text accessibilityLiveRegion="polite" style={{ color: colors.punctuation, margin: 12 }}>{message}</Text> : null}
    <PreviewBody preview={preview} Markdown={Markdown} controls={controls} failed={failed} dark={dark} />
  </View>;
}

function PreviewHeader({ preview, copy, close, colors, message: setMessage, edit }: Props & {
  colors: typeof light; message: (value: string) => void; edit: () => void;
}) {
  const [opening, setOpening] = React.useState(false);
  const text = 'text' in preview ? preview.text : null;
  function copySource() {
    if (text === null) return;
    try {
      copy(text);
      setMessage('Copied');
    } catch {
      setMessage('Could not copy the text.');
    }
  }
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

  return <View testID="preview-header" style={{ flexDirection: 'row', alignItems: 'center', paddingLeft: 16,
    paddingRight: 7, minHeight: 52, borderBottomColor: colors.line, borderBottomWidth: 1 }}>
    <Text testID="preview-title" numberOfLines={1} ellipsizeMode="middle"
      style={{ flex: 1, color: colors.punctuation, fontWeight: '600', fontSize: 16 }}>{preview.name}</Text>
    {'editor' in preview && preview.editor && <Action id="preview-edit" label="Edit"
      color={colors.key} onPress={edit} />}
    {text ? <Action id="preview-copy" label="Copy" title="Copy source" color={colors.key} onPress={copySource} /> : null}
    {'openExternal' in preview && <Action id="preview-open-external" label="Open in…" disabled={opening}
      onPress={openExternal} color={colors.key} />}
    {preview.exportFile && <ExportAction save={preview.exportFile} color={colors.key} message={setMessage} />}
    <Action id="preview-close" label="Close" color={colors.key} onPress={close} />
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

function EditorPane({ editor, name, colors, finish }: {
  editor: TextEditor; name: string; colors: typeof light;
  finish: (updated?: string, error?: string) => void;
}) {
  const [session] = React.useState(() => ++nextPreviewSession);
  const [top, setTop] = React.useState<number>();
  const [ready, setReady] = React.useState(false);
  const [saving, setSaving] = React.useState(false);
  const [error, setError] = React.useState('');
  React.useLayoutEffect(() => {
    if (top === undefined) return;
    let active = true;
    editor.place(session, top).then(() => {
      if (active) setReady(true);
    }, reason => {
      if (active) finish(undefined, reason instanceof Error ? reason.message : 'Could not open the editor.');
    });
    return () => {
      active = false;
      editor.place(session, null).catch(() => console.warn('[Actrium] Could not detach the text editor.'));
    };
  }, [editor, session, top, finish]);

  async function save() {
    if (!ready || saving) return;
    setSaving(true);
    try {
      finish(await editor.save(session));
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : 'Could not save this file.');
      setSaving(false);
    }
  }

  return <View accessibilityViewIsModal style={{
    position: 'absolute', top: 0, left: 0, right: 0, bottom: 0, zIndex: 100, backgroundColor: colors.background,
  }}>
    <View style={{ flexDirection: 'row', alignItems: 'center', paddingHorizontal: 12, height: 52,
      borderBottomColor: colors.line, borderBottomWidth: 1 }}>
      <Text numberOfLines={error ? 2 : 1} accessibilityLiveRegion="polite"
        style={{ flex: 1, fontWeight: '600', color: error ? colors.literal : colors.punctuation }}>{error || name}</Text>
      <Action id="preview-cancel" label="Cancel" color={colors.key} disabled={saving} onPress={() => finish()} />
      <Action id="preview-save" label="Save" color={colors.key} disabled={!ready || saving} onPress={save} />
    </View>
    <View testID="preview-editor" style={{ flex: 1, justifyContent: 'center' }}
      onLayout={({ nativeEvent: { layout } }) => { if (layout.width && layout.height) setTop(layout.y); }}>
      {!ready && <ActivityIndicator />}
    </View>
  </View>;
}
