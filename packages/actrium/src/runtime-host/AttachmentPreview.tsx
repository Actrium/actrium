import React from 'react';
import { Pressable, ScrollView, Text, View, useColorScheme } from 'react-native';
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

function Action({ id, label, onPress, color }: {
  id: string; label: string; onPress: () => void; color: string;
}) {
  return <Pressable accessibilityRole="button" testID={id} onPress={onPress}
    style={{ paddingHorizontal: 10, paddingVertical: 12 }}>
    <Text style={{ color, fontSize: 15, fontWeight: '600' }}>{label}</Text>
  </Pressable>;
}

class MarkdownBoundary extends React.Component<React.PropsWithChildren<{ fallback: React.ReactNode }>> {
  state = { failed: false };
  static getDerivedStateFromError() { return { failed: true }; }
  render() { return this.state.failed ? this.props.fallback : this.props.children; }
}

type DocumentProps = Omit<Props, 'preview'> & { preview: Extract<Preview, { name: string }> };

function DocumentBody({ preview, Markdown, dark, openExternal }: Pick<DocumentProps, 'preview' | 'Markdown'> & {
  dark: boolean; openExternal: () => void;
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
    <Action id="preview-open-external" label="Open in another app" onPress={openExternal} color={colors.key} />
  </View>;
  if (!text) return <Text style={{ color: colors.punctuation }}>Empty file</Text>;
  if (kind !== 'markdown' || !Markdown || literal) return original;
  return <MarkdownBoundary fallback={original}>
    <Markdown markdown={text} sourceState="complete" theme={dark ? 'dark' : 'light'} onPreviewError={onPreviewError} />
  </MarkdownBoundary>;
}

function TextDocument({ preview, Markdown, copy, close }: DocumentProps) {
  const { text, name } = preview;
  const dark = useColorScheme() === 'dark';
  const colors = dark ? night : light;
  const [message, setMessage] = React.useState('');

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
    try {
      await preview.openExternal();
      close();
    } catch {
      setMessage('Could not open this file in another app.');
    }
  }

  return <View accessibilityViewIsModal style={{
    position: 'absolute', top: 0, left: 0, right: 0, bottom: 0, zIndex: 100, backgroundColor: colors.background,
  }}>
    <View style={{ flexDirection: 'row', alignItems: 'center', paddingHorizontal: 12, paddingVertical: 4,
      borderBottomColor: colors.line, borderBottomWidth: 1 }}>
      <Text numberOfLines={1} style={{ flex: 1, color: colors.punctuation, fontWeight: '600', fontSize: 16 }}>{name}</Text>
      {text ? <Action id="preview-copy" label="Copy source" color={colors.key} onPress={copySource} /> : null}
      <Action id="preview-close" label="Close" color={colors.key} onPress={close} />
    </View>
    {message ? <Text accessibilityLiveRegion="polite" style={{ color: colors.punctuation, margin: 12 }}>{message}</Text> : null}
    <ScrollView style={{ flex: 1 }} contentContainerStyle={{ padding: 18 }}>
      <DocumentBody preview={preview} Markdown={Markdown} dark={dark} openExternal={openExternal} />
    </ScrollView>
  </View>;
}

export function AttachmentPreview({ preview, ...props }: Props) {
  return 'uri' in preview ? <CachedImagePreview uri={preview.uri} close={props.close} />
    : <TextDocument {...props} preview={preview} />;
}
